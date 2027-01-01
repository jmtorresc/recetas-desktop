//! Lo que se edita de una receta, con las mismas reglas que la web (features/recipes/editor/form.ts) y
//! Android (core/RecipeForm.kt), y sus mismos casos en las pruebas.

use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use fancy_regex::Regex;
use rand::RngExt as _;
use serde::{Deserialize, Serialize};

use crate::changes::Draft;
use crate::model::{IngredientList, Photo, ReadLine, Recipe};

/// Lo que cabe en cada campo (docs/modelo-datos.md).
pub const MAX_TITLE: usize = 150;
pub const MAX_DESCRIPTION: usize = 2000;
pub const MAX_LINE: usize = 300;
pub const MAX_GROUP: usize = 80;
pub const MAX_STEP: usize = 4000;
pub const MAX_TAG: usize = 40;
pub const MAX_SOURCE: usize = 120;
pub const MAX_SERVINGS: u32 = 999;
/// Una semana, en minutos.
pub const MAX_MINUTES: u32 = 10_080;
/// Las fotos que caben en una receta, lo que ocupa cada una como mucho y lo que cabe en su descripción.
pub const MAX_PHOTOS: usize = 20;
pub const MAX_PHOTO_BYTES: usize = 25 * 1024 * 1024;
pub const MAX_ALT: usize = 200;
/// Los formatos de foto que admite la API (docs/api.md).
pub const PHOTO_TYPES: [&str; 3] = ["image/jpeg", "image/png", "image/webp"];

/// Una fila de cualquiera de las listas. Su clave la distingue mientras se edita.
pub trait Row {
    fn key(&self) -> &str;
}

/// Los grupos de ingredientes («Para la masa») son una fila más de la lista: cada línea es del último que
/// tiene encima, y moverla la cambia de grupo.
#[derive(Debug, Clone, PartialEq)]
pub enum IngredientRow {
    Group(GroupRow),
    Line(LineRow),
}

#[derive(Debug, Clone, PartialEq)]
pub struct GroupRow {
    pub key: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LineRow {
    pub key: String,
    pub text: String,
    /// El que tiene en la API; una fila nueva no lo tiene.
    pub id: Option<String>,
    /// El texto del que han salido la cantidad, la unidad y el ingrediente.
    pub read: String,
    pub quantity: Option<f64>,
    pub unit_id: Option<String>,
    pub ingredient_id: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepRow {
    pub key: String,
    pub text: String,
    pub id: Option<String>,
    pub timer_seconds: Option<u32>,
}

/// Una foto de la receta: la primera es la portada. Su clave es su identificador en la API, que elige la
/// aplicación al añadirla.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhotoRow {
    pub key: String,
    /// Lo que se ve en ella, para quien no la ve.
    pub alt: String,
    /// Falta mientras se está subiendo.
    pub image: Option<Photo>,
}

impl PhotoRow {
    /// Una foto que se va a subir.
    pub fn new() -> PhotoRow {
        PhotoRow { key: new_id(), alt: String::new(), image: None }
    }

    pub fn of(photo: &Photo) -> PhotoRow {
        PhotoRow { key: photo.id.clone(), alt: photo.alt.clone().unwrap_or_default(), image: Some(photo.clone()) }
    }
}

impl Default for PhotoRow {
    fn default() -> Self {
        PhotoRow::new()
    }
}

impl Row for PhotoRow {
    fn key(&self) -> &str {
        &self.key
    }
}

impl IngredientRow {
    pub fn group(name: &str) -> IngredientRow {
        IngredientRow::Group(GroupRow { key: new_id(), name: name.to_owned() })
    }

    pub fn line(text: &str) -> IngredientRow {
        IngredientRow::Line(LineRow::new(text))
    }

    /// Lo que se escribe en ella.
    pub fn content(&self) -> &str {
        match self {
            IngredientRow::Group(group) => &group.name,
            IngredientRow::Line(line) => &line.text,
        }
    }

    pub fn set_content(&mut self, content: &str) {
        match self {
            IngredientRow::Group(group) => content.clone_into(&mut group.name),
            IngredientRow::Line(line) => content.clone_into(&mut line.text),
        }
    }

    pub fn is_group(&self) -> bool {
        matches!(self, IngredientRow::Group(_))
    }

    fn is_blank_line(&self) -> bool {
        matches!(self, IngredientRow::Line(line) if line.text.trim().is_empty())
    }
}

impl LineRow {
    /// Una línea nueva: aún no se ha leído nada de ella.
    pub fn new(text: &str) -> LineRow {
        LineRow {
            key: new_id(),
            text: text.to_owned(),
            id: None,
            read: String::new(),
            quantity: None,
            unit_id: None,
            ingredient_id: None,
            note: None,
        }
    }

    /// Si su texto ha cambiado desde que se entendió: la cantidad que tiene ya no es la suya.
    pub fn needs_reading(&self) -> bool {
        self.text.trim() != self.read.trim()
    }

    /// Apunta lo que la API ha entendido de `text`, si la línea sigue diciendo eso.
    pub fn set_reading(&mut self, text: &str, reading: Option<&ReadLine>) {
        if self.text.trim() != text.trim() {
            return;
        }
        text.trim().clone_into(&mut self.read);
        self.quantity = reading.and_then(|reading| reading.quantity);
        self.unit_id = reading.and_then(|reading| reading.unit_id.clone());
        self.ingredient_id = reading.and_then(|reading| reading.ingredient_id.clone());
    }
}

impl StepRow {
    pub fn new(text: &str) -> StepRow {
        StepRow { key: new_id(), text: text.to_owned(), id: None, timer_seconds: None }
    }
}

impl Row for IngredientRow {
    fn key(&self) -> &str {
        match self {
            IngredientRow::Group(group) => &group.key,
            IngredientRow::Line(line) => &line.key,
        }
    }
}

impl Row for StepRow {
    fn key(&self) -> &str {
        &self.key
    }
}

/// Lleva una fila a otro sitio de su lista. Dice si la ha movido.
pub fn move_row<T: Row>(rows: &mut Vec<T>, key: &str, to: usize) -> bool {
    let Some(from) = rows.iter().position(|row| row.key() == key) else { return false };
    if to >= rows.len() || to == from {
        return false;
    }
    let row = rows.remove(from);
    rows.insert(to, row);
    true
}

/// Sube o baja una fila. Dice si la ha movido.
pub fn move_row_by<T: Row>(rows: &mut Vec<T>, key: &str, by: isize) -> bool {
    let from = rows.iter().position(|row| row.key() == key);
    let to = from.and_then(|from| from.checked_add_signed(by));
    to.is_some_and(|to| move_row(rows, key, to))
}

/// Añade filas detrás de una o, sin ella, al final. Si esa está en blanco ocupan su sitio: se ha pegado
/// en ella.
pub fn add_rows<T: Row>(rows: &mut Vec<T>, new: Vec<T>, after: Option<&str>, is_blank: impl Fn(&T) -> bool) {
    let found = after.and_then(|key| rows.iter().position(|row| row.key() == key));
    let Some(at) = found.or(rows.len().checked_sub(1)) else { return rows.extend(new) };
    let from = if is_blank(&rows[at]) { at } else { at + 1 };
    rows.splice(from..=at, new);
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecipeForm {
    pub title: String,
    pub description: String,
    pub servings: Option<u32>,
    pub prep_minutes: Option<u32>,
    pub cook_minutes: Option<u32>,
    pub difficulty: Option<String>,
    pub category_id: Option<String>,
    pub source_id: Option<String>,
    pub tags: Vec<String>,
    pub ingredients: Vec<IngredientRow>,
    pub steps: Vec<StepRow>,
    pub photos: Vec<PhotoRow>,
}

impl Default for RecipeForm {
    /// Una receta por escribir, con una fila en blanco en cada lista.
    fn default() -> Self {
        RecipeForm {
            title: String::new(),
            description: String::new(),
            servings: None,
            prep_minutes: None,
            cook_minutes: None,
            difficulty: None,
            category_id: None,
            source_id: None,
            tags: Vec::new(),
            ingredients: vec![IngredientRow::line("")],
            steps: vec![StepRow::new("")],
            photos: Vec::new(),
        }
    }
}

impl RecipeForm {
    /// Lo que se edita de una receta; `None` si aún no se tiene su detalle.
    pub fn of(recipe: &Recipe) -> Option<RecipeForm> {
        let (summary, detail) = (&recipe.summary, recipe.detail.as_ref()?);
        let lines = detail.ingredients.iter().map(|line| {
            let row = LineRow {
                id: Some(line.id.clone()),
                read: line.text.clone(),
                quantity: line.quantity,
                unit_id: line.unit_id.clone(),
                ingredient_id: line.ingredient_id.clone(),
                note: line.note.clone(),
                ..LineRow::new(&line.text)
            };
            (line.section.as_deref(), row)
        });
        let mut form = RecipeForm {
            title: summary.title.clone(),
            description: summary.description.clone().unwrap_or_default(),
            servings: summary.servings,
            prep_minutes: summary.prep_minutes,
            cook_minutes: summary.cook_minutes,
            difficulty: summary.difficulty.clone(),
            category_id: summary.category.as_ref().map(|category| category.id.clone()),
            source_id: summary.source.as_ref().map(|source| source.id.clone()).filter(|id| !id.is_empty()),
            tags: detail.tags.iter().map(|tag| tag.name.clone()).collect(),
            photos: detail.images.iter().map(PhotoRow::of).collect(),
            ingredients: with_groups(lines),
            steps: detail
                .steps
                .iter()
                .map(|step| StepRow {
                    id: Some(step.id.clone()),
                    timer_seconds: step.timer_seconds,
                    ..StepRow::new(&step.text)
                })
                .collect(),
        };
        if form.ingredients.is_empty() {
            form.ingredients.push(IngredientRow::line(""));
        }
        if form.steps.is_empty() {
            form.steps.push(StepRow::new(""));
        }
        Some(form)
    }

    /// Otra receta con lo mismo: sus líneas y sus pasos serán nuevos, y las fotos no se copian (una foto
    /// no puede estar en dos recetas).
    #[must_use]
    pub fn as_copy(mut self, title: &str) -> RecipeForm {
        self.title = title.chars().take(MAX_TITLE).collect();
        self.photos.clear();
        for row in &mut self.ingredients {
            if let IngredientRow::Line(line) = row {
                line.id = None;
            }
        }
        self.steps.iter_mut().for_each(|step| step.id = None);
        self
    }

    /// Las etiquetas, sin repetir: una con otras mayúsculas o sin tildes es la misma.
    pub fn all_tags(&self) -> Vec<String> {
        let mut seen = Vec::new();
        let tags = self.tags.iter().map(|tag| tag.trim()).filter(|tag| !tag.is_empty());
        tags.filter(|tag| {
            let folded = fold(tag);
            let new = !seen.contains(&folded);
            seen.push(folded);
            new
        })
        .map(str::to_owned)
        .collect()
    }

    /// Añade filas de ingredientes detrás de una o, sin ella, al final.
    pub fn add_ingredients(&mut self, rows: Vec<IngredientRow>, after: Option<&str>) {
        add_rows(&mut self.ingredients, rows, after, IngredientRow::is_blank_line);
    }

    pub fn add_steps(&mut self, rows: Vec<StepRow>, after: Option<&str>) {
        add_rows(&mut self.steps, rows, after, |step| step.text.trim().is_empty());
    }

    /// Lo que se envía. Las filas sin texto no cuentan.
    pub fn to_request(&self) -> Outgoing {
        let mut section = None;
        let (mut lines, mut line_keys, mut unread) = (Vec::new(), Vec::new(), Vec::new());
        for row in &self.ingredients {
            match row {
                IngredientRow::Group(group) => section = Some(group.name.trim()).filter(|name| !name.is_empty()),
                IngredientRow::Line(line) => {
                    // Una línea es una sola, aunque se haya pegado con saltos
                    let text = line.text.split_whitespace().collect::<Vec<_>>().join(" ");
                    if !text.is_empty() {
                        if line.needs_reading() {
                            unread.push(lines.len());
                        }
                        line_keys.push(line.key.clone());
                        lines.push(LineBody {
                            section: section.map(str::to_owned),
                            text,
                            quantity: line.quantity,
                            unit_id: line.unit_id.clone(),
                            ingredient_id: line.ingredient_id.clone(),
                            note: line.note.clone(),
                            id: line.id.clone(),
                        });
                    }
                }
            }
        }
        let steps: Vec<&StepRow> = self.steps.iter().filter(|step| !step.text.trim().is_empty()).collect();
        // Las que aún se están subiendo no van: todavía no existen
        let uploaded: Vec<&PhotoRow> = self.photos.iter().filter(|photo| photo.image.is_some()).collect();
        let body = RecipeBody {
            title: self.title.trim().to_owned(),
            description: Some(self.description.trim().to_owned()).filter(|text| !text.is_empty()),
            servings: self.servings,
            prep_minutes: self.prep_minutes,
            cook_minutes: self.cook_minutes,
            difficulty: self.difficulty.clone(),
            category_id: self.category_id.clone(),
            source_id: self.source_id.clone(),
            tags: self.all_tags(),
            ingredients: lines,
            steps: steps
                .iter()
                .map(|step| StepBody {
                    text: step.text.trim().to_owned(),
                    timer_seconds: step.timer_seconds,
                    id: step.id.clone(),
                })
                .collect(),
            images: uploaded
                .iter()
                .map(|photo| ImageBody {
                    id: photo.key.clone(),
                    alt: Some(photo.alt.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|alt| !alt.is_empty()),
                })
                .collect(),
            id: None,
            version: None,
        };
        Outgoing {
            body,
            lines: line_keys,
            steps: steps.iter().map(|step| step.key.clone()).collect(),
            images: uploaded.iter().map(|photo| photo.key.clone()).collect(),
            unread,
            photos: uploaded.iter().filter_map(|photo| photo.image.clone()).collect(),
        }
    }
}

/// Las filas de unas líneas con su grupo: una cabecera cada vez que cambia.
fn with_groups<'a>(lines: impl Iterator<Item = (Option<&'a str>, LineRow)>) -> Vec<IngredientRow> {
    let (mut rows, mut current) = (Vec::new(), None);
    for (section, line) in lines {
        if section != current {
            rows.push(IngredientRow::group(section.unwrap_or_default()));
            current = section;
        }
        rows.push(IngredientRow::Line(line));
    }
    rows
}

/// Las filas de una lista que ha entendido la API, ya leídas.
pub fn rows_of(list: &IngredientList) -> Vec<IngredientRow> {
    with_groups(list.ingredients.iter().map(|line| {
        let mut row = LineRow::new(&line.text);
        row.set_reading(&line.text, Some(line));
        (line.section.as_deref(), row)
    }))
}

/// Las filas de una lista pegada, si no se le puede preguntar a la API: una por línea.
pub fn split_lines(text: &str) -> Vec<IngredientRow> {
    let lines = text.lines().map(|line| strip(&BULLET, line)).filter(|line| !line.is_empty());
    lines
        .map(|line| group_name(&line).map_or_else(|| IngredientRow::line(&line), |name| IngredientRow::group(&name)))
        .collect()
}

/// Lo que se envía de una receta. Lo que se ha dejado en blanco va siempre, como `null`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecipeBody {
    pub title: String,
    pub description: Option<String>,
    pub servings: Option<u32>,
    pub prep_minutes: Option<u32>,
    pub cook_minutes: Option<u32>,
    pub difficulty: Option<String>,
    pub category_id: Option<String>,
    pub source_id: Option<String>,
    pub tags: Vec<String>,
    pub ingredients: Vec<LineBody>,
    pub steps: Vec<StepBody>,
    /// Las fotos, en su orden: la API borra las que no vengan.
    pub images: Vec<ImageBody>,
    /// Al crearla. Lo elige la aplicación: si se corta al guardar, repetirlo no la duplica.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Al cambiarla: la API no guarda si alguien la ha cambiado después de esa.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LineBody {
    pub section: Option<String>,
    pub text: String,
    pub quantity: Option<f64>,
    pub unit_id: Option<String>,
    pub ingredient_id: Option<String>,
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepBody {
    pub text: String,
    pub timer_seconds: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageBody {
    pub id: String,
    pub alt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceBody {
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub url: Option<String>,
}

/// Lo que se envía y las filas de las que ha salido cada cosa, para llevar allí sus errores.
#[derive(Debug, Clone, PartialEq)]
pub struct Outgoing {
    pub body: RecipeBody,
    pub lines: Vec<String>,
    pub steps: Vec<String>,
    pub images: Vec<String>,
    /// Las líneas que aún no se han entendido, por su sitio en lo que se envía.
    pub unread: Vec<usize>,
    /// Las fotos que lleva.
    pub photos: Vec<Photo>,
}

impl Outgoing {
    /// Para guardarlo. `known_photos`: las que ya eran de la receta al empezar a editarla.
    pub fn into_draft(self, known_photos: Vec<String>) -> Draft {
        Draft { body: self.body, unread: self.unread, photos: self.photos, known_photos }.with_ids()
    }

    /// La fila o el campo del formulario al que se refiere un error: de `ingredients.0.text`, su fila.
    pub fn field_of(&self, path: &str) -> String {
        let mut parts = path.split('.');
        let field = parts.next().unwrap_or_default();
        let rows = match field {
            "ingredients" => &self.lines,
            "steps" => &self.steps,
            "images" => &self.images,
            _ => return field.to_owned(),
        };
        let row = parts.next().and_then(|index| index.parse::<usize>().ok()).and_then(|index| rows.get(index));
        row.map_or_else(|| field.to_owned(), Clone::clone)
    }
}

/// De lo que se escribe para una fuente nueva: una dirección pegada es una web, y lo demás, una persona.
pub fn new_source(text: &str) -> SourceBody {
    let text = text.trim();
    if !matches(&URL, text) {
        return SourceBody { kind: "person".to_owned(), name: text.to_owned(), url: None };
    }
    let host = url::Url::parse(text).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default();
    let name = host.strip_prefix("www.").unwrap_or(&host).to_owned();
    SourceBody { kind: "web".to_owned(), name, url: Some(text.to_owned()) }
}

/// «Para la masa:» no es un ingrediente, sino el nombre de un grupo.
pub fn group_name(line: &str) -> Option<String> {
    let found = GROUP.captures(line).ok().flatten()?;
    Some(found.get(1)?.as_str().to_owned())
}

/// Una preparación copiada de otro sitio: un paso por línea, sin viñetas ni números.
pub fn split_steps(text: &str) -> Vec<String> {
    text.lines().map(|line| strip(&BULLET, line)).filter(|line| !line.is_empty()).collect()
}

/// Un texto para comparar: en minúsculas y sin tildes.
pub fn fold(text: &str) -> String {
    let plain = |c: char| match c {
        'á' | 'à' | 'â' | 'ä' | 'ã' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ñ' => 'n',
        'ç' => 'c',
        other => other,
    };
    text.trim().to_lowercase().chars().map(plain).collect()
}

fn strip(pattern: &Regex, line: &str) -> String {
    pattern.replace(line, "").trim().to_owned()
}

fn matches(pattern: &Regex, text: &str) -> bool {
    pattern.is_match(text).unwrap_or(false)
}

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("the patterns of the form are valid")
}

static URL: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)^\s*https?://"));
static GROUP: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s*(\S.*?)\s*:\s*$"));
static BULLET: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)^\s*(?:[-*•·–—▢□☐✓]|(?:paso\s+)?\d{1,2}\s*[.):-](?!\d))\s*"));

/// Un UUIDv7, como los que eligen la web y Android al crear algo (docs/modelo-datos.md). Salen en orden.
pub fn new_id() -> String {
    /// El último instante usado y por dónde va la cuenta dentro de él.
    static LAST: Mutex<(u64, u16)> = Mutex::new((0, 0));
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
    let now = u64::try_from(now).unwrap_or(u64::MAX) & 0xffff_ffff_ffff;
    let (millis, count) = {
        let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
        *last = match *last {
            // El reloj puede ir hacia atrás, y la cuenta puede acabarse: se sigue en el instante siguiente
            (millis, count) if now <= millis && count < 0xfff => (millis, count + 1),
            (millis, _) if now <= millis => (millis + 1, 0),
            _ => (now, rand::rng().random_range(0..0x400)),
        };
        *last
    };
    let random: u64 = rand::rng().random();
    format!(
        "{:08x}-{:04x}-7{:03x}-{:04x}-{:012x}",
        millis >> 16,
        millis & 0xffff,
        count,
        0x8000 | (random >> 48 & 0x3fff),
        random & 0xffff_ffff_ffff
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::model::{RecipeDetail, RecipeSummary};

    // Los casos son los de la web (editor.spec.ts) y los de Android (RecipeFormTest.kt)
    fn recipe() -> Recipe {
        let summary: RecipeSummary = serde_json::from_value(json!({
            "id": "r", "title": "Receta 1", "description": null, "servings": 4, "prep_minutes": null, "cook_minutes": 20,
            "difficulty": "easy", "category": { "id": "c1", "name": "Pan", "slug": "pan", "icon": null },
            "source": { "id": "s1", "name": "Marina" }, "cover": null, "average_rating": null,
            "personal": { "is_favorite": false }, "version": 3
        }))
        .unwrap();
        let detail: RecipeDetail = serde_json::from_value(json!({
            "can_edit": true,
            "ingredients": [
                { "id": "1", "section": null, "text": "1 huevo", "note": "de corral", "quantity": 1.0, "unit_id": "u", "ingredient_id": "i", "unit": null },
                { "id": "2", "section": "Masa", "text": "1 taza de harina", "note": null, "quantity": null, "unit": null },
                { "id": "3", "section": null, "text": "1 pizca de sal", "note": null, "quantity": null, "unit": null }
            ],
            "steps": [{ "id": "p", "text": "Hornear.", "timer_seconds": 60 }],
            "tags": [{ "id": "t", "name": "Horno", "slug": "horno" }],
            "images": [
                { "id": "f1", "alt": "Recién hecho", "width": 4, "height": 3, "urls": { "small": "s", "medium": "m", "large": "l" } },
                { "id": "f2", "alt": null, "width": 4, "height": 3, "urls": { "small": "s", "medium": "m", "large": "l" } }
            ]
        }))
        .unwrap();
        Recipe { summary, detail: Some(detail) }
    }

    fn form() -> RecipeForm {
        RecipeForm::of(&recipe()).unwrap()
    }

    fn rows(form: &RecipeForm) -> Vec<String> {
        let show = |row: &IngredientRow| {
            if row.is_group() { format!("[{}]", row.content()) } else { row.content().to_owned() }
        };
        form.ingredients.iter().map(show).collect()
    }

    fn lines(texts: &[&str]) -> Vec<IngredientRow> {
        texts.iter().map(|text| IngredientRow::line(text)).collect()
    }

    #[test]
    fn groups_are_one_more_row() {
        // También al volver a las líneas sin grupo
        assert_eq!(rows(&form()), ["1 huevo", "[Masa]", "1 taza de harina", "[]", "1 pizca de sal"]);
        let empty = Recipe {
            detail: Some(RecipeDetail { ingredients: vec![], steps: vec![], ..recipe().detail.unwrap() }),
            ..recipe()
        };
        let empty = RecipeForm::of(&empty).unwrap();
        assert_eq!((rows(&empty), empty.steps.len()), (vec![String::new()], 1));
        assert!(RecipeForm::of(&Recipe { detail: None, ..recipe() }).is_none());
    }

    #[test]
    fn without_changes_it_sends_what_there_was() {
        let Outgoing { body, .. } = form().to_request();
        assert_eq!(
            (body.title.as_str(), body.category_id.as_deref(), body.source_id.as_deref()),
            ("Receta 1", Some("c1"), Some("s1"))
        );
        assert_eq!(
            (body.servings, body.prep_minutes, body.cook_minutes, body.difficulty.as_deref()),
            (Some(4), None, Some(20), Some("easy"))
        );
        assert_eq!(body.tags, ["Horno"]);
        let sections: Vec<_> =
            body.ingredients.iter().map(|line| (line.id.as_deref(), line.section.as_deref())).collect();
        assert_eq!(sections, [(Some("1"), None), (Some("2"), Some("Masa")), (Some("3"), None)]);
        let first = &body.ingredients[0];
        assert_eq!(
            (first.unit_id.as_deref(), first.ingredient_id.as_deref(), first.note.as_deref()),
            (Some("u"), Some("i"), Some("de corral"))
        );
        assert_eq!(
            (body.steps.len(), body.steps[0].timer_seconds, body.steps[0].id.as_deref()),
            (1, Some(60), Some("p"))
        );
        // Lo que no se ha tocado tampoco necesita que se vuelva a leer
        assert!(form().ingredients.iter().all(|row| !matches!(row, IngredientRow::Line(line) if line.needs_reading())));
    }

    #[test]
    fn what_is_left_blank_goes_as_null() {
        let form = RecipeForm { title: "Pan".into(), ingredients: lines(&["agua"]), ..RecipeForm::default() };
        let sent = serde_json::to_string(&form.to_request().body).unwrap();
        assert!(
            sent.contains(r#""description":null"#)
                && sent.contains(r#""category_id":null"#)
                && sent.contains(r#""quantity":null"#),
            "{sent}"
        );
        assert!(
            !sent.contains(r#""id""#) && !sent.contains(r#""version""#) && sent.contains(r#""images":[]"#),
            "{sent}"
        );
    }

    #[test]
    fn photos_go_in_their_order_and_the_ones_not_uploaded_do_not_go() {
        let images = |form: &RecipeForm| -> Vec<(String, Option<String>)> {
            form.to_request().body.images.into_iter().map(|image| (image.id, image.alt)).collect()
        };
        let pair = |id: &str, alt: Option<&str>| (id.to_owned(), alt.map(str::to_owned));
        let mut form = form();
        assert_eq!(images(&form), [pair("f1", Some("Recién hecho")), pair("f2", None)]);
        // Una que se está subiendo espera; cuando llega, va en el sitio donde se haya dejado
        let new = PhotoRow::new();
        form.photos.insert(0, new.clone());
        form.photos[2].alt = " La miga,\n de cerca ".into();
        assert_eq!(images(&form), [pair("f1", Some("Recién hecho")), pair("f2", Some("La miga, de cerca"))]);
        let photo = form.photos[1].image.clone().map(|photo| Photo { id: new.key.clone(), ..photo });
        form.photos[0].image = photo;
        let sent = form.to_request();
        assert_eq!(
            sent.body.images.iter().map(|image| image.id.as_str()).collect::<Vec<_>>(),
            [new.key.as_str(), "f1", "f2"]
        );
        assert_eq!(sent.field_of("images.2.alt"), "f2");
        assert!(move_row(&mut form.photos, "f2", 0) && images(&form)[0].0 == "f2");
        assert_eq!(
            sent.photos.iter().map(|photo| photo.id.as_str()).collect::<Vec<_>>(),
            [new.key.as_str(), "f1", "f2"]
        );
        assert!(form.as_copy("Otra").photos.is_empty());
    }

    #[test]
    fn a_copy_has_the_same_but_its_rows_are_new() {
        let Outgoing { body, .. } = form().as_copy(&"x".repeat(200)).to_request();
        assert_eq!((body.title.chars().count(), body.ingredients.len()), (150, 3));
        assert!(
            body.ingredients.iter().all(|line| line.id.is_none()) && body.steps.iter().all(|step| step.id.is_none())
        );
    }

    #[test]
    fn empty_rows_are_not_sent_and_each_error_goes_to_its_row() {
        let (salt, step) = (LineRow::new(" sal\ngorda "), StepRow::new("Mezclar."));
        let form = RecipeForm {
            title: " Pan ".into(),
            tags: vec![" ".into(), "Horno ".into(), "horno".into(), "Clásicos".into(), "clasicos".into()],
            ingredients: vec![IngredientRow::group(" "), IngredientRow::line(" "), IngredientRow::Line(salt.clone())],
            steps: vec![StepRow::new("  "), step.clone()],
            ..RecipeForm::default()
        };
        let sent = form.to_request();
        assert_eq!(
            (sent.body.title.as_str(), &sent.body.tags),
            ("Pan", &vec!["Horno".to_owned(), "Clásicos".to_owned()])
        );
        let texts: Vec<_> =
            sent.body.ingredients.iter().map(|line| (line.section.as_deref(), line.text.as_str())).collect();
        assert_eq!(texts, [(None, "sal gorda")]);
        assert_eq!(sent.field_of("ingredients.0.text"), salt.key);
        assert_eq!(sent.field_of("steps.0.text"), step.key);
        assert_eq!(
            ["servings", "ingredients", "tags.3", "ingredients.9.text"].map(|path| sent.field_of(path)),
            ["servings", "ingredients", "tags", "ingredients"]
        );
    }

    #[test]
    fn a_list_read_by_the_api_opens_a_group_each_time_it_changes() {
        let list: IngredientList = serde_json::from_value(json!({ "servings": null, "notes": [], "ingredients": [
            { "section": "Masa", "text": "200 g de harina", "quantity": 200.0, "unit_id": "g", "ingredient_id": "h" },
            { "section": "Masa", "text": "agua", "quantity": null, "unit_id": null, "ingredient_id": null },
            { "section": "Relleno", "text": "nata", "quantity": null, "unit_id": null, "ingredient_id": null }
        ] }))
        .unwrap();
        let form = RecipeForm { ingredients: rows_of(&list), ..RecipeForm::default() };
        assert_eq!(rows(&form), ["[Masa]", "200 g de harina", "agua", "[Relleno]", "nata"]);
        let IngredientRow::Line(flour) = &form.ingredients[1] else { panic!("a line") };
        assert_eq!((flour.quantity, flour.unit_id.as_deref(), flour.needs_reading()), (Some(200.0), Some("g"), false));
        // Sin la API, una por línea
        let split =
            RecipeForm { ingredients: split_lines("- 2 huevos\n\nPara la masa:\n• harina"), ..RecipeForm::default() };
        assert_eq!(rows(&split), ["2 huevos", "[Para la masa]", "harina"]);
    }

    #[test]
    fn what_was_read_only_counts_while_the_text_is_the_same() {
        let mut line = LineRow::new("200 g de harina");
        assert!(line.needs_reading());
        let read = ReadLine {
            section: None,
            text: String::new(),
            quantity: Some(200.0),
            unit_id: Some("g".into()),
            ingredient_id: None,
        };
        line.text = "300 g de harina".into();
        line.set_reading("200 g de harina", Some(&read));
        assert!(line.quantity.is_none() && line.needs_reading());
        line.set_reading(" 300 g de harina ", Some(&read));
        assert!(line.quantity == Some(200.0) && !line.needs_reading());
        line.set_reading("300 g de harina", None);
        assert!(line.quantity.is_none() && line.unit_id.is_none() && !line.needs_reading());
    }

    #[test]
    fn rows_only_move_within_their_list() {
        let form = RecipeForm { ingredients: lines(&["a", "b", "c"]), ..RecipeForm::default() };
        let key = |index: usize| form.ingredients[index].key().to_owned();
        let after = |change: &dyn Fn(&mut Vec<IngredientRow>) -> bool| {
            let mut changed = form.clone();
            (change(&mut changed.ingredients), rows(&changed).concat())
        };
        assert_eq!(after(&|rows| move_row(rows, &key(0), 2)), (true, "bca".to_owned()));
        assert_eq!(after(&|rows| move_row(rows, &key(2), 0)), (true, "cab".to_owned()));
        assert_eq!(after(&|rows| move_row_by(rows, &key(0), 1)), (true, "bac".to_owned()));
        assert_eq!(after(&|rows| move_row_by(rows, &key(0), -1)), (false, "abc".to_owned()));
        assert_eq!(after(&|rows| move_row_by(rows, &key(2), 1)), (false, "abc".to_owned()));
        assert_eq!(after(&|rows| move_row(rows, &form.steps[0].key, 0)), (false, "abc".to_owned()));
    }

    #[test]
    fn what_is_added_goes_after_its_row_and_takes_the_place_of_a_blank_one() {
        let (a, blank) = (IngredientRow::line("a"), IngredientRow::line(""));
        let added = |before: &[&IngredientRow], after: Option<&str>| {
            let mut form =
                RecipeForm { ingredients: before.iter().map(|row| (*row).clone()).collect(), ..RecipeForm::default() };
            form.add_ingredients(lines(&["x", "y"]), after);
            rows(&form).join(",")
        };
        assert_eq!(added(&[&a, &blank], Some(a.key())), "a,x,y,");
        assert_eq!(added(&[&blank, &a], Some(blank.key())), "x,y,a");
        assert_eq!(added(&[&a, &blank], None), "a,x,y");
        assert_eq!(added(&[], None), "x,y");
        // La fila de la que se partía ya no está: al final, no al principio
        assert_eq!(added(&[&a], Some("otra")), "a,x,y");
        let mut form = RecipeForm::default();
        form.add_steps(vec![StepRow::new("Mezclar.")], None);
        assert_eq!(form.steps.iter().map(|step| step.text.as_str()).collect::<Vec<_>>(), ["Mezclar."]);
    }

    #[test]
    fn pasted_steps() {
        assert_eq!(split_steps("1. Mezclar.\n2) Hornear.\r\n\r\n3 - Servir."), ["Mezclar.", "Hornear.", "Servir."]);
        assert_eq!(split_steps("Paso 1: Mezclar.\nPaso 2: Hornear."), ["Mezclar.", "Hornear."]);
        assert_eq!(split_steps("• Mezclar\n- Hornear"), ["Mezclar", "Hornear"]);
        // Un número que es parte del texto se queda
        let text = ["200 g de harina se tamizan", "10-15 minutos de horno"];
        assert_eq!(split_steps(&text.join("\n")), text);
        assert_eq!(split_steps("1.5 litros de agua a hervir"), ["1.5 litros de agua a hervir"]);
        assert!(split_steps(" \n ").is_empty());
    }

    #[test]
    fn a_line_that_ends_with_a_colon_is_a_group() {
        assert_eq!(group_name(" Para la masa: ").as_deref(), Some("Para la masa"));
        assert_eq!((group_name("200 g de harina"), group_name(":")), (None, None));
    }

    #[test]
    fn a_pasted_address_is_a_website() {
        let source = |kind: &str, name: &str, url: Option<&str>| SourceBody {
            kind: kind.into(),
            name: name.into(),
            url: url.map(Into::into),
        };
        assert_eq!(
            new_source(" https://www.example.com/pan?a=1 "),
            source("web", "example.com", Some("https://www.example.com/pan?a=1"))
        );
        assert_eq!(new_source("Marina "), source("person", "Marina", None));
        assert_eq!(new_source("https://esto no vale"), source("web", "", Some("https://esto no vale")));
        assert_eq!(
            serde_json::to_value(new_source("Marina")).unwrap(),
            json!({ "type": "person", "name": "Marina", "url": null })
        );
    }

    #[test]
    fn identifiers_are_uuid_v7_and_come_in_order() {
        let ids: Vec<String> = (0..5000).map(|_| new_id()).collect();
        let shape = pattern("^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$");
        assert!(ids.iter().all(|id| matches(&shape, id)), "{}", ids[0]);
        assert!(ids.is_sorted() && ids.windows(2).all(|pair| pair[0] != pair[1]));
    }
}
