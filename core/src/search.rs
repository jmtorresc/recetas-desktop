//! El buscador, que mira en la copia local y por eso sirve igual sin conexión. Casa lo mismo que el de la
//! API (docs/modelo-datos.md#búsqueda): todas las palabras, sin mirar tildes ni mayúsculas, y también en
//! plural o en singular. El título y los ingredientes, además, casan mientras se escribe la palabra. Las otras
//! aplicaciones siguen estas reglas (Search.kt en Android y search.ts en la web): un cambio va a las tres.

use crate::form::fold;

/// Lo que cuenta encontrar una palabra en el título, en los ingredientes o en lo demás.
const WEIGHTS: [u32; 3] = [16, 4, 1];

/// Palabras que casi todas las recetas llevan: no se buscan, salvo que no se haya escrito otra cosa.
const COMMON: [&str; 22] = [
    "a", "al", "con", "de", "del", "e", "el", "en", "la", "las", "lo", "los", "o", "para", "por", "que", "se", "sin",
    "su", "un", "una", "y",
];

fn words(text: &str) -> Vec<String> {
    fold(text).split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).map(str::to_owned).collect()
}

/// Lo que queda de una palabra sin el plural ni la última vocal: «tomates» y «tomate» son «tomat»;
/// «arroces» y «arroz», «arroc».
fn root(word: &str) -> String {
    let long = |word: &str| word.len() > 3;
    let word = word.strip_suffix('s').filter(|word| long(word)).unwrap_or(word);
    let word = word.strip_suffix(['a', 'e', 'o']).filter(|word| word.len() > 2).unwrap_or(word);
    match word.strip_suffix('z') {
        Some(start) => format!("{start}c"),
        None => word.to_owned(),
    }
}

/// Lo que se guarda de una receta para buscarla: una línea por cada parte, con sus palabras y, en
/// mayúsculas, sus raíces.
pub fn index(title: &str, ingredients: &str, rest: &str) -> String {
    [title, ingredients, rest]
        .map(|part| {
            let mut line = String::from(" ");
            for word in words(part) {
                line.push_str(&word);
                line.push(' ');
                line.push_str(&root(&word).to_uppercase());
                line.push(' ');
            }
            line
        })
        .join("\n")
}

/// Lo que se busca, preparado para compararlo con muchas recetas.
pub struct Search(Vec<(String, String)>);

impl Search {
    /// `None` si no hay nada que buscar.
    pub fn new(text: &str) -> Option<Search> {
        let mut words = words(text);
        if words.iter().any(|word| !COMMON.contains(&word.as_str())) {
            words.retain(|word| !COMMON.contains(&word.as_str()));
        }
        let terms: Vec<_> =
            words.iter().map(|word| (format!(" {word}"), format!(" {} ", root(word).to_uppercase()))).collect();
        (!terms.is_empty()).then_some(Search(terms))
    }

    /// Cuánto se parece una receta a lo que se busca; `None` si le falta alguna palabra.
    pub fn score(&self, index: &str) -> Option<u32> {
        let parts: Vec<&str> = index.split('\n').collect();
        self.0.iter().try_fold(0, |total, (start, root)| {
            let found = parts.iter().zip(WEIGHTS).map(|(part, weight)| {
                if part.contains(root) {
                    weight * 2
                } else if weight > 1 && part.contains(start) {
                    // Entera vale más que a medias, para que «sal» no dé antes la salsa que la sal
                    weight
                } else {
                    0
                }
            });
            let found: u32 = found.sum();
            (found > 0).then_some(total + found)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(text: &str, title: &str, ingredients: &str, rest: &str) -> Option<u32> {
        Search::new(text).unwrap().score(&index(title, ingredients, rest))
    }

    #[test]
    fn finds_every_word_without_minding_accents_or_plurals() {
        let matches = |text: &str, title: &str| score(text, title, "", "").is_some();
        assert!(matches("LIMON", "Bizcocho de limón") && matches("limones", "Bizcocho de limón"));
        assert!(matches("limón bizcocho", "Bizcocho de limón") && !matches("limón tarta", "Bizcocho de limón"));
        for (one, other) in
            [("tomate", "tomates"), ("huevo", "huevos"), ("arroz", "arroces"), ("pan", "panes"), ("asado", "asada")]
        {
            assert!(matches(one, other) && matches(other, one), "{one}, {other}");
        }
        // «con» no filtra, pero mientras es lo único escrito puede ser el principio de «conejo»
        assert!(matches("arroz con leche", "Arroz de leche") && matches("con", "Conejo al ajillo"));
        assert!(!matches("sal", "Ensalada") && !matches("pan", "Empanada"));
        assert!(Search::new("  ¿?  ").is_none());
    }

    #[test]
    fn the_title_weighs_more_and_the_steps_need_the_whole_word() {
        let title = score("ajo", "Ajo blanco", "", "").unwrap();
        let ingredient = score("ajo", "Pan", "2 dientes de ajo", "").unwrap();
        let step = score("ajo", "Pan", "", "Pica el ajo.").unwrap();
        assert!(title > ingredient && ingredient > step);
        assert!(score("sal", "Pan", "1 pizca de sal", "") > score("sal", "Pan", "Salsa de tomate", ""));
        assert!(score("hor", "Bollos al horno", "", "").is_some());
        assert_eq!(score("hor", "Pan", "", "Calienta el horno."), None);
    }
}
