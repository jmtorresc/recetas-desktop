//! Lo que la aplicación usa de cada respuesta de la API (Api/openapi/v1.json). Los campos que no conoce
//! se pasan por alto, y los que pueden faltar son opcionales: la API puede crecer (docs/api.md).

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RecipeSummary {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub servings: Option<u32>,
    pub prep_minutes: Option<u32>,
    pub cook_minutes: Option<u32>,
    /// `easy`, `medium`, `hard` o algo nuevo.
    pub difficulty: Option<String>,
    pub category: Option<Category>,
    pub source: Option<Source>,
    pub cover: Option<Photo>,
    /// La media de las valoraciones de todas las cuentas, y cuántas son.
    pub average_rating: Option<f64>,
    #[serde(default)]
    pub ratings_count: u32,
    pub personal: Personal,
    /// Cambia cada vez que se edita la receta. Lo de la cuenta no la cambia.
    #[serde(default)]
    pub version: u32,
}

impl RecipeSummary {
    /// Lo que se tarda en total, si se sabe.
    pub fn total_minutes(&self) -> Option<u32> {
        Some(self.prep_minutes.unwrap_or(0) + self.cook_minutes.unwrap_or(0)).filter(|minutes| *minutes > 0)
    }

    /// La clave del icono de su categoría.
    pub fn icon(&self) -> Option<&str> {
        self.category.as_ref()?.icon.as_deref()
    }
}

/// Lo que `GET /recipes/{id}` añade al resumen.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RecipeDetail {
    pub ingredients: Vec<IngredientLine>,
    pub steps: Vec<Step>,
    #[serde(default)]
    pub tags: Vec<Tag>,
    /// La primera es la portada.
    #[serde(default)]
    pub images: Vec<Photo>,
    /// Si la cuenta puede cambiarla o borrarla. La de otra persona solo se puede duplicar.
    #[serde(default)]
    pub can_edit: bool,
}

/// Una receta. El detalle solo falta si lo que se guardó de él no se entiende.
#[derive(Debug, Clone, PartialEq)]
pub struct Recipe {
    pub summary: RecipeSummary,
    pub detail: Option<RecipeDetail>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Category {
    pub id: String,
    pub name: String,
    pub slug: String,
    /// Clave que cada aplicación traduce a un icono y un color (docs/modelo-datos.md).
    pub icon: Option<String>,
    pub recipes_count: Option<u32>,
    /// Su sitio en la lista: las de número más bajo, primero.
    #[serde(default)]
    pub position: u32,
}

/// Las claves de icono que conocen todas las aplicaciones (docs/modelo-datos.md).
pub const CATEGORY_ICONS: [&str; 8] =
    ["appetizer", "first-course", "meat", "fish", "dessert", "drink", "sauce", "side-dish"];

/// Lo que se cambia de una categoría: lo que falta se queda como está.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CategoryChange {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// `Some(None)` la deja sin icono propio.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TagChange {
    pub name: String,
}

/// De dónde viene una receta: una persona, un libro, una web…
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Source {
    #[serde(default)]
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Tag {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub recipes_count: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Photo {
    pub id: String,
    pub alt: Option<String>,
    pub width: u32,
    pub height: u32,
    pub urls: PhotoUrls,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoUrls {
    pub small: String,
    pub medium: String,
    pub large: String,
}

/// Lo que mide como mucho el lado más largo de cada tamaño (docs/api.md).
const SMALL_SIDE: u32 = 640;
const MEDIUM_SIDE: u32 = 1280;

impl Photo {
    /// La dirección del tamaño más pequeño que llena `pixels` de ancho.
    pub fn url_for(&self, pixels: u32) -> &str {
        let longest = self.width.max(self.height).max(1);
        let width_at = |side: u32| if longest <= side { self.width } else { self.width * side / longest };
        if width_at(SMALL_SIDE) >= pixels {
            &self.urls.small
        } else if width_at(MEDIUM_SIDE) >= pixels {
            &self.urls.medium
        } else {
            &self.urls.large
        }
    }
}

/// Lo de la cuenta en una receta: solo lo ve ella.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Personal {
    pub is_favorite: bool,
    /// Su valoración, de 1 a 5.
    #[serde(default)]
    pub rating: Option<u8>,
    #[serde(default)]
    pub notes: Option<String>,
    /// El último día que la ha cocinado, como `AAAA-MM-DD`.
    #[serde(default)]
    pub last_cooked_on: Option<String>,
    /// Cuántos días la ha cocinado.
    #[serde(default)]
    pub times_cooked: u32,
}

/// Lo más alto que se puede valorar una receta, y lo que caben en las notas (docs/modelo-datos.md).
pub const MAX_RATING: u8 = 5;
pub const MAX_NOTES: usize = 2000;

/// Algo que la cuenta apunta de una receta. No cambia su `version`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersonalChange {
    Favorite(bool),
    /// `None` quita la valoración.
    Rating(Option<u8>),
    /// `None` quita las notas.
    Notes(Option<String>),
    /// Que un día (`AAAA-MM-DD`, en la hora local de quien cocina) se cocinó, o que no.
    Cooked {
        day: String,
        cooked: bool,
    },
}

impl PersonalChange {
    /// Lo deja apuntado en una receta, como lo dejará la API.
    pub fn apply(&self, recipe: &mut Value) {
        match self {
            PersonalChange::Favorite(favorite) => recipe["personal"]["is_favorite"] = (*favorite).into(),
            PersonalChange::Rating(rating) => rate(recipe, *rating),
            PersonalChange::Notes(notes) => recipe["personal"]["notes"] = notes.clone().into(),
            PersonalChange::Cooked { day, cooked } => cook(&mut recipe["personal"], day, *cooked),
        }
    }
}

/// Cambia la valoración de la cuenta, y con ella la media, que es de todas y lleva un decimal.
fn rate(recipe: &mut Value, rating: Option<u8>) {
    let had = recipe["personal"]["rating"].as_u64().and_then(|had| u8::try_from(had).ok());
    if had == rating {
        return;
    }
    let before = recipe["ratings_count"].as_u64().and_then(|count| u32::try_from(count).ok()).unwrap_or(0);
    let count = (before + u32::from(rating.is_some())).saturating_sub(u32::from(had.is_some()));
    let average = (count > 0).then(|| {
        let stars = |rating: Option<u8>| f64::from(rating.unwrap_or(0));
        let sum = recipe["average_rating"].as_f64().unwrap_or(0.0) * f64::from(before) + stars(rating) - stars(had);
        ((sum / f64::from(count) * 10.0).round() / 10.0).clamp(1.0, f64::from(MAX_RATING))
    });
    recipe["personal"]["rating"] = rating.into();
    recipe["average_rating"] = average.into();
    recipe["ratings_count"] = count.into();
}

/// Repetirlo no cuenta dos veces: puede que el servidor ya lo tuviera.
fn cook(personal: &mut Value, day: &str, cooked: bool) {
    let last = personal["last_cooked_on"].as_str();
    if cooked == (last == Some(day)) {
        return;
    }
    let times = personal["times_cooked"].as_u64().unwrap_or(0);
    // Al quitar el último no se sabe aquí cuál era el anterior: lo dirá la API
    let last = cooked.then(|| last.map_or(day, |last| last.max(day)).to_owned());
    personal["times_cooked"] = if cooked { times + 1 } else { times.saturating_sub(1) }.into();
    personal["last_cooked_on"] = last.into();
}

/// Una línea, tal como se escribió.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct IngredientLine {
    pub id: String,
    pub section: Option<String>,
    pub text: String,
    pub note: Option<String>,
    /// La cantidad que ha entendido la API, para recalcular las raciones.
    pub quantity: Option<f64>,
    pub unit: Option<Unit>,
    /// La unidad y el ingrediente del catálogo: al guardar se envían como estaban.
    #[serde(default)]
    pub unit_id: Option<String>,
    #[serde(default)]
    pub ingredient_id: Option<String>,
}

/// `POST /ingredients/parse`: lo que la API entiende de una lista escrita a mano.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct IngredientList {
    /// Para cuántos es, si la lista lo decía.
    pub servings: Option<u32>,
    /// Lo que no era un ingrediente.
    #[serde(default)]
    pub notes: Vec<String>,
    pub ingredients: Vec<ReadLine>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ReadLine {
    pub section: Option<String>,
    pub text: String,
    pub quantity: Option<f64>,
    pub unit_id: Option<String>,
    pub ingredient_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Unit {
    pub name: String,
    pub plural: Option<String>,
    pub symbol: Option<String>,
    /// A cuántos gramos o mililitros equivale, si se pesa o se mide.
    pub base_factor: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Step {
    pub id: String,
    pub text: String,
    /// El tiempo que tiene apuntado. Casi ninguno lo tiene: se lee del texto con [`Step::times`].
    pub timer_seconds: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub email: String,
    /// Si puede gestionar los catálogos y cambiar las recetas de cualquiera.
    #[serde(default)]
    pub is_admin: bool,
}

/// `GET /sync`: las recetas que han cambiado desde la última vez (docs/sincronizacion.md). Van sin leer:
/// se guardan como han llegado.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RecipeChanges {
    pub recipes: Vec<Value>,
    pub deleted: Vec<String>,
    /// Lo que hay que enviar la próxima vez.
    pub cursor: String,
    /// Si queda más por recibir.
    pub has_more: bool,
}

/// `GET /config`: cómo se entra en este servidor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    pub oauth: OAuthConfig,
    pub account_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthConfig {
    pub authorize_url: String,
    pub token_url: String,
    pub scopes: Vec<String>,
    pub clients: OAuthClients,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthClients {
    pub desktop: String,
}

/// Cualquier respuesta con el contenido en `data`.
#[derive(Debug, Clone, Deserialize)]
pub struct Envelope<T> {
    pub data: T,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_for_the_smallest_photo_that_fills_the_space() {
        let photo = |width, height| Photo {
            id: "p".into(),
            alt: None,
            width,
            height,
            urls: PhotoUrls { small: "small".into(), medium: "medium".into(), large: "large".into() },
        };
        // En vertical, el lado de 640 es el alto: de ancho mide 320
        let portrait = photo(1500, 3000);
        assert_eq!(portrait.url_for(320), "small");
        assert_eq!(portrait.url_for(321), "medium");
        assert_eq!(portrait.url_for(641), "large");
        assert_eq!(photo(400, 300).url_for(400), "small");
    }
}
