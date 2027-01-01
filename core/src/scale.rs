//! Recalcula los ingredientes para otras raciones, con las reglas de docs/modelo-datos.md, las mismas que
//! la web (`scale.ts`) y Android (`Scale.kt`).
//!
//! El texto lo ha escrito una persona y solo se cambia si el resultado es seguro. Si no, se deja como está
//! y se dice por cuánto hay que multiplicarlo: nunca una cantidad falsa.

use std::sync::LazyLock;

use fancy_regex::{Captures, Regex};

use crate::model::{IngredientLine, Unit};

/// Una línea para otra cantidad.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScaledLine {
    pub text: String,
    /// No se ha podido reescribir: hay que multiplicarla entera.
    pub multiply: bool,
}

/// `decimal` es el separador de los decimales: «,» o «.».
pub fn scale_line(line: &IngredientLine, factor: f64, decimal: char) -> ScaledLine {
    if is_one(factor) {
        return ScaledLine { text: line.text.clone(), multiply: false };
    }
    match rewrite(line, factor, decimal) {
        Some(text) => ScaledLine { text, multiply: false },
        None => ScaledLine { text: line.text.clone(), multiply: matches(&ANY_NUMBER, &line.text) },
    }
}

/// La línea con la cantidad nueva; `None` si no es seguro.
fn rewrite(line: &IngredientLine, factor: f64, decimal: char) -> Option<String> {
    let found = captures(&LEADING, line.text.trim())?;
    let (written, rest) = (group(&found, 1), group(&found, 2));
    // La API ya ha entendido la línea: si aquí se lee otra cantidad, no se toca
    let quantity = line.quantity.filter(|quantity| (value_of(written) - quantity).abs() <= 0.005)?;
    // «125 gr. (5 cucharadas)»: habría que cambiar también la segunda cantidad
    if matches(&ANY_NUMBER, &SIZE.replace(rest, "$1")) {
        return None;
    }
    let scaled = quantity * factor;
    let noun = agree(rest, quantity, line.unit.as_ref(), scaled)?;
    Some(format!("{} {noun}", format_quantity(scaled, line.unit.as_ref(), decimal)).trim().to_owned())
}

/// «½», «1¼», «2,5» o «350»: fracciones para lo que se cuenta y decimales para lo que se pesa o se mide.
pub fn format_quantity(value: f64, unit: Option<&Unit>, decimal: char) -> String {
    if let Some(base) = unit.filter(|unit| unit.symbol.is_some()).and_then(|unit| unit.base_factor) {
        return round(value, if is_one(base) && value >= 10.0 { 0 } else { 2 }, decimal);
    }
    let whole = (value + CLOSE).floor();
    let part = value - whole;
    if part.abs() <= CLOSE && whole > 0.0 {
        return format!("{whole}");
    }
    if let Some((glyph, _)) = GLYPHS.iter().find(|(_, size)| (size - part).abs() <= CLOSE) {
        return if whole > 0.0 { format!("{whole}{glyph}") } else { glyph.to_string() };
    }
    let digits = if value >= 10.0 {
        0
    } else if value < 0.1 {
        2
    } else {
        1
    };
    round(value, digits, decimal)
}

/// Con `digits` decimales como mucho y las mitades hacia arriba.
fn round(value: f64, digits: usize, decimal: char) -> String {
    // Lo justo para que 0,375, que en binario puede quedarse corto, suba como lo haría una persona
    let text = format!("{:.digits$}", value * (1.0 + 1e-12));
    let text = if digits > 0 { text.trim_end_matches('0').trim_end_matches('.') } else { &text };
    text.replace('.', decimal.encode_utf8(&mut [0; 4]))
}

/// Los ingredientes como texto, para pegarlos en cualquier sitio: cada apartado con su nombre y cada línea
/// con las cantidades por `factor`. Tras las que no se han podido recalcular va `times` («× 2»).
pub fn list_text(lines: &[IngredientLine], factor: f64, decimal: char, times: &str) -> String {
    let mut text = String::new();
    for group in lines.chunk_by(|a, b| a.section == b.section) {
        if !text.is_empty() {
            text.push('\n');
        }
        if let Some(section) = group.first().and_then(|line| line.section.as_deref()) {
            text.push_str(section);
            text.push('\n');
        }
        for line in group {
            let scaled = scale_line(line, factor, decimal);
            text.push_str("- ");
            text.push_str(&scaled.text);
            if scaled.multiply {
                text.push_str(&format!(" ({times})"));
            }
            text.push('\n');
        }
    }
    text.truncate(text.trim_end().len());
    text
}

/// La cantidad escrita en un campo: «1,5», «1/2» o «1 ½». El punto es siempre decimal.
pub fn read_quantity(text: &str) -> Option<f64> {
    let text = text.trim();
    let written = if matches(&DECIMAL_POINT, text) { text.replace('.', ",") } else { text.to_owned() };
    matches(&ONLY_NUMBER, &written).then(|| value_of(&written)).filter(|value| *value > 0.0)
}

pub fn is_one(factor: f64) -> bool {
    (factor - 1.0).abs() < 1e-9
}

// ---- Para cuántos ------------------------------------------------------------------------------

/// Por cuánto se puede multiplicar una receta que no dice para cuántos es.
pub const FACTORS: [f64; 10] = [0.5, 1.0, 1.5, 2.0, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0];
const MAX_SERVINGS: u32 = 99;

/// Para cuántos se puede pedir como mucho una receta que es para `servings`.
pub fn max_people(servings: u32) -> u32 {
    servings.max(MAX_SERVINGS)
}

/// Para cuántos sale, si la receta dice para cuántos es.
pub fn people(servings: Option<u32>, factor: f64) -> Option<u32> {
    let servings = servings.filter(|servings| *servings > 0)?;
    let people = (f64::from(servings) * factor).round().clamp(1.0, f64::from(max_people(servings)));
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "entre 1 y max_people")]
    Some(people as u32)
}

/// El factor de una lista de [`FACTORS`] más cercano a `factor`.
pub fn nearest_factor(factor: f64) -> usize {
    let distance = |index: &usize| (FACTORS[*index] - factor).abs();
    (0..FACTORS.len()).min_by(|a, b| distance(a).total_cmp(&distance(b))).unwrap_or(1)
}

// ---- Cómo se escribe una cantidad --------------------------------------------------------------

const CLOSE: f64 = 0.02;
const WORDS: [(&str, f64); 13] = [
    ("un", 1.0),
    ("una", 1.0),
    ("uno", 1.0),
    ("medio", 0.5),
    ("media", 0.5),
    ("dos", 2.0),
    ("tres", 3.0),
    ("cuatro", 4.0),
    ("cinco", 5.0),
    ("seis", 6.0),
    ("ocho", 8.0),
    ("diez", 10.0),
    ("doce", 12.0),
];
const GLYPHS: [(char, f64); 5] = [('¼', 0.25), ('⅓', 1.0 / 3.0), ('½', 0.5), ('⅔', 2.0 / 3.0), ('¾', 0.75)];

/// Una cantidad escrita de cualquiera de las formas que hay en las recetas: «2», «1,5», «1 1/2», «½», «media»…
pub(crate) const NUMBER: &str = r"[0-9]+\s*[¼⅓½⅔¾]|[0-9]+\s+(?:y\s+)?[0-9]/[0-9]|[0-9]+\s+y\s+medi[oa](?!\p{L})|[0-9]/[0-9]|[¼⅓½⅔¾]|[0-9]{1,3}(?:\.[0-9]{3})+|[0-9]+(?:[.,][0-9]+)?|(?:un|una|uno|medio|media|dos|tres|cuatro|cinco|seis|ocho|diez|doce)(?!\p{L})";

pub(crate) fn pattern(source: &str) -> Regex {
    Regex::new(&source.replace("NUMBER", NUMBER)).expect("the pattern is constant and the tests compile it")
}

static LEADING: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?is)^(NUMBER)(?![0-9/])\s*(.*)$"));
static ONLY_NUMBER: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)^(?:NUMBER)$"));
static DECIMAL_POINT: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[0-9]+\.[0-9]+$"));
/// «Un poco de sal» no es una cantidad.
static ANY_NUMBER: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)(?<!\p{L})(?!un\s+p(?:oco|oquito|elín))(?:NUMBER)"));
/// El tamaño de cada pieza no cambia con las raciones: «2 latas de 200 gr», «1 redondo de 1,5 kg».
static SIZE: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)^(\p{L}+\.?\s+de\s+)(?:NUMBER)"));
/// Tras el nombre no hay un adjetivo que también tendría que concordar («1 vaso pequeño»).
static STANDS_ALONE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)^(?:\.?\s*$|\s*[,(]|\.?\s+(?:de|del|con|en|para|sin|al|a|por)\s)"));
static WORD: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?s)^(\p{L}+)(.*)$"));
static THOUSANDS: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[0-9]{1,3}(?:\.[0-9]{3})+$"));
static FRACTION: LazyLock<Regex> = LazyLock::new(|| pattern(r"([0-9])/([0-9])$"));
static AND_A_HALF: LazyLock<Regex> = LazyLock::new(|| pattern(r"y\s+medi[oa]$"));
static WHOLE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^([0-9]+(?:[.,][0-9]+)?)(?![/0-9])"));

fn matches(pattern: &Regex, text: &str) -> bool {
    pattern.is_match(text).unwrap_or(false)
}

fn captures<'t>(pattern: &Regex, text: &'t str) -> Option<Captures<'t, str>> {
    pattern.captures(text).ok().flatten()
}

/// El texto de un grupo, vacío si no ha aparecido.
pub(crate) fn group<'t>(captures: &Captures<'t, str>, index: usize) -> &'t str {
    captures.get(index).map_or("", |found| found.as_str())
}

/// Lo que vale una cantidad escrita como [`NUMBER`].
pub(crate) fn value_of(written: &str) -> f64 {
    let text = written.to_lowercase();
    if let Some((_, value)) = WORDS.iter().find(|(word, _)| *word == text) {
        return *value;
    }
    if matches(&THOUSANDS, &text) {
        return text.replace('.', "").parse().unwrap_or(0.0);
    }
    let digit = |captures: &Captures<'_, str>, index| group(captures, index).parse::<f64>().unwrap_or(0.0);
    let glyph = text.chars().last().and_then(|last| GLYPHS.iter().find(|(glyph, _)| *glyph == last));
    let fraction = if let Some(found) = captures(&FRACTION, &text) {
        // «1/0» no es nada
        let bottom = digit(&found, 2);
        if bottom > 0.0 { digit(&found, 1) / bottom } else { 0.0 }
    } else if let Some((_, size)) = glyph {
        *size
    } else if matches(&AND_A_HALF, &text) {
        0.5
    } else {
        0.0
    };
    let whole = captures(&WHOLE, &text).and_then(|found| group(&found, 1).replace(',', ".").parse::<f64>().ok());
    whole.unwrap_or(0.0) + fraction
}

// ---- Singular y plural -------------------------------------------------------------------------

/// Lo que sigue al número, en singular o plural según la cantidad nueva; `None` si no es seguro.
fn agree(rest: &str, quantity: f64, unit: Option<&Unit>, scaled: f64) -> Option<String> {
    let singular = scaled <= 1.0;
    if singular == (quantity <= 1.0) {
        return Some(rest.to_owned());
    }
    let found = captures(&WORD, rest)?;
    let (written, after) = (group(&found, 1).to_lowercase(), group(&found, 2));
    // «gr», «kg.» o «l» no tienen plural
    if unit.is_some() && written.chars().count() <= 3 && written != "de" {
        return Some(rest.to_owned());
    }
    if !matches(&STANDS_ALONE, after) {
        return None;
    }
    let of_unit = unit.and_then(|unit| unit.plural.as_ref().map(|plural| (&unit.name, plural)));
    let noun = match of_unit.filter(|(name, plural)| [*name, *plural].contains(&&written)) {
        Some((name, plural)) => (if singular { name } else { plural }).clone(),
        None if singular => to_singular(&written)?,
        None => to_plural(&written)?,
    };
    Some(noun + after)
}

fn to_plural(word: &str) -> Option<String> {
    let mut letters: Vec<char> = word.chars().collect();
    let last = *letters.last()?;
    if word == "de" {
        return None;
    }
    if "aeiouáéó".contains(last) {
        return Some(format!("{word}s"));
    }
    if last == 'z' {
        letters.pop();
        return Some(letters.into_iter().collect::<String>() + "ces");
    }
    if last == 'n'
        && let Some(plain) = letters.iter().nth_back(1).and_then(|vowel| without_accent(*vowel))
    {
        letters.truncate(letters.len() - 2);
        return Some(format!("{}{plain}nes", letters.into_iter().collect::<String>()));
    }
    "lrdn".contains(last).then(|| format!("{word}es"))
}

fn without_accent(vowel: char) -> Option<char> {
    Some(match vowel {
        'á' => 'a',
        'é' => 'e',
        'í' => 'i',
        'ó' => 'o',
        _ => return None,
    })
}

/// Solo lo que no admite duda: «limones» sería «limón», pero «tomates» es «tomate».
fn to_singular(word: &str) -> Option<String> {
    let singular = word.strip_suffix('s').filter(|singular| singular.ends_with(['a', 'o']))?;
    (singular.chars().count() >= 3).then(|| singular.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(name: &str, plural: &str, symbol: Option<&str>, base_factor: Option<f64>) -> Unit {
        Unit { name: name.into(), plural: Some(plural.into()), symbol: symbol.map(Into::into), base_factor }
    }

    fn gram() -> Option<Unit> {
        Some(unit("gramo", "gramos", Some("g"), Some(1.0)))
    }

    fn kilo() -> Option<Unit> {
        Some(unit("kilo", "kilos", Some("kg"), Some(1000.0)))
    }

    fn liter() -> Option<Unit> {
        Some(unit("litro", "litros", Some("l"), Some(1000.0)))
    }

    fn spoon() -> Option<Unit> {
        Some(unit("cucharada", "cucharadas", None, Some(15.0)))
    }

    fn count(name: &str) -> Option<Unit> {
        Some(unit(name, &format!("{name}s"), None, None))
    }

    fn line(section: Option<&str>, text: &str) -> IngredientLine {
        IngredientLine {
            id: "i".into(),
            section: section.map(Into::into),
            text: text.into(),
            note: None,
            quantity: None,
            unit: None,
            unit_id: None,
            ingredient_id: None,
        }
    }

    /// La línea recalculada, con «(×)» si se ha dejado para multiplicar.
    fn scale(text: &str, quantity: Option<f64>, factor: f64, unit: Option<Unit>) -> String {
        let line = IngredientLine { quantity, unit, ..line(None, text) };
        let ScaledLine { text, multiply } = scale_line(&line, factor, ',');
        if multiply { format!("{text} (×)") } else { text }
    }

    // Los casos son los de la web (Web/src/features/recipes/scale.spec.ts) y los de Android
    #[test]
    fn rewrites_a_line_when_the_result_is_safe() {
        let cases = [
            ("150 gr de margarina", 150.0, gram(), 2.0, "300 gr de margarina"),
            ("25 gr. de mantequilla", 25.0, gram(), 1.25, "31 gr. de mantequilla"),
            ("1 kg. de cerezas", 1.0, kilo(), 2.0, "2 kg. de cerezas"),
            ("1,500 kg. Azúcar glass", 1.5, kilo(), 0.5, "0,75 kg. Azúcar glass"),
            ("1/2 litro de leche", 0.5, liter(), 2.0, "1 litro de leche"),
            ("1/2 litro de leche", 0.5, liter(), 4.0, "2 litros de leche"),
            ("8 huevos", 8.0, None, 1.5, "12 huevos"),
            ("2 cucharadas de perejil picado", 2.0, spoon(), 0.5, "1 cucharada de perejil picado"),
            ("1 cucharada de queso rallado", 1.0, spoon(), 0.5, "½ cucharada de queso rallado"),
            ("1 ½ vasos de leche", 1.5, count("vaso"), 2.0, "3 vasos de leche"),
            ("1 1/2 vasos de leche", 1.5, count("vaso"), 2.0, "3 vasos de leche"),
            ("1 y medio vasos de leche", 1.5, count("vaso"), 2.0, "3 vasos de leche"),
            ("Media copa de vino blanco", 0.5, count("copa"), 3.0, "1½ copas de vino blanco"),
            ("10cucharadas de aceite", 10.0, spoon(), 2.0, "20 cucharadas de aceite"),
            ("1.000 gr de harina", 1000.0, gram(), 1.5, "1500 gr de harina"),
            ("un chorro de aceite de oliva", 1.0, None, 2.0, "2 chorros de aceite de oliva"),
            ("1 limón.", 1.0, None, 3.0, "3 limones."),
            ("1 calabacín", 1.0, None, 2.0, "2 calabacines"),
            ("1 nuez", 1.0, None, 2.0, "2 nueces"),
            ("2 huevos", 2.0, None, 0.5, "1 huevo"),
            ("3 huevos", 3.0, None, 0.5, "1½ huevos"),
            // El tamaño de cada pieza no cambia
            ("1 redondo de 1,5 Kg.", 1.0, None, 2.0, "2 redondos de 1,5 Kg."),
            ("Un brick de ½ litro de leche", 1.0, count("brick"), 2.0, "2 bricks de ½ litro de leche"),
            ("2 latas de atún", 2.0, count("lata"), 0.5, "1 lata de atún"),
        ];
        for (text, quantity, unit, factor, expected) in cases {
            assert_eq!(scale(text, Some(quantity), factor, unit), expected, "{text}");
        }
    }

    #[test]
    fn leaves_the_rest_as_written_and_says_so() {
        let cases = [
            ("125 gr. (5 cucharadas) de azúcar", Some(125.0), gram(), 2.0),
            ("2 brik de nata para montar o 2 vasos de nata montada", Some(2.0), count("brick"), 2.0),
            ("1 cebolla grande", Some(1.0), None, 2.0),
            ("1 brick pequeño de nata líquida", Some(1.0), count("brick"), 2.0),
            // Sin cantidad en la API: un intervalo o algo dudoso
            ("2 ó 3 dientes de ajo", None, None, 2.0),
            ("zumo de un limón", None, None, 2.0),
            ("Masa de hojaldre (2 planchas)", None, None, 2.0),
            // La API leyó otra cosa
            ("12 vaso de leche", Some(0.5), count("vaso"), 2.0),
            ("1/0 vasos de leche", Some(1.0), count("vaso"), 2.0),
            ("2 tomates", Some(2.0), None, 0.5),
        ];
        for (text, quantity, unit, factor) in cases {
            assert_eq!(scale(text, quantity, factor, unit), format!("{text} (×)"));
        }
    }

    #[test]
    fn does_not_change_what_has_no_amount_nor_the_original_servings() {
        for text in ["Sal y pimienta", "Aceite de girasol", "un poquito de coñac"] {
            assert_eq!(scale(text, None, 2.0, None), text);
        }
        let written = "1,500 kg. Azúcar glass (1000) (750)";
        assert_eq!(scale(written, Some(1.5), 1.0, kilo()), written);
    }

    #[test]
    fn writes_amounts_as_they_are_said_in_a_kitchen() {
        let shown =
            [0.25, 1.0 / 3.0, 0.5, 1.75, 5.0 / 6.0, 2.4, 16.7, 2.999].map(|value| format_quantity(value, None, ','));
        assert_eq!(shown, ["¼", "⅓", "½", "1¾", "0,8", "2,4", "17", "3"]);
        assert_eq!(format_quantity(0.375, kilo().as_ref(), '.'), "0.38");
        assert_eq!(format_quantity(7.5, gram().as_ref(), ','), "7,5");
        assert_eq!(format_quantity(100.0, liter().as_ref(), ','), "100");
    }

    #[test]
    fn writes_the_list_as_text() {
        let line = |section, text, quantity, unit| IngredientLine {
            note: Some("no va en el texto".into()),
            quantity,
            unit,
            ..line(section, text)
        };
        let lines = [
            line(None, "Sal", None, None),
            line(Some("Masa"), "150 g de harina", Some(150.0), gram()),
            line(Some("Masa"), "1 cebolla grande", Some(1.0), None),
            line(Some("Relleno"), "2 huevos", Some(2.0), count("huevo")),
        ];
        let text = list_text(&lines, 2.0, ',', "× 2");
        assert_eq!(text, "- Sal\n\nMasa\n- 300 g de harina\n- 1 cebolla grande (× 2)\n\nRelleno\n- 4 huevos");
        assert_eq!(list_text(&[], 2.0, ',', "× 2"), "");
    }

    #[test]
    fn reads_what_is_typed_in_a_field() {
        let read = ["2", "1,5", "1.5", " 1 ½ ", "1/2", "media", "1.500"].map(read_quantity);
        assert_eq!(read, [2.0, 1.5, 1.5, 1.5, 0.5, 0.5, 1.5].map(Some));
        assert_eq!(["", "0", "dos huevos", "-1", "1/0"].map(read_quantity), [None; 5]);
    }

    #[test]
    fn counts_people_only_when_the_recipe_does() {
        assert_eq!(people(Some(4), 1.25), Some(5));
        assert_eq!(
            [(60, 10.0), (120, 1.0), (120, 2.0)].map(|(n, factor)| people(Some(n), factor)),
            [Some(99), Some(120), Some(120)]
        );
        assert_eq!((people(None, 2.0), people(Some(0), 2.0)), (None, None));
        assert_eq!(
            [0.5, 1.0, 1.4, 7.5, 30.0].map(|factor| FACTORS[nearest_factor(factor)]),
            [0.5, 1.0, 1.5, 8.0, 10.0]
        );
    }
}
