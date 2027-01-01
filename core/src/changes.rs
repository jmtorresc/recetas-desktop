//! Lo que se cambia aquí y el servidor todavía no tiene, y cómo deja una receta: así se ve hecho antes de
//! mandarlo (docs/sincronizacion.md).

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::form::{LineBody, RecipeBody, fold, new_id};
use crate::model::{PersonalChange, Photo};

/// Un cambio en una receta. De cada cosa solo cuenta el último: dos valoraciones seguidas son una.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    /// Lo que apunta la cuenta.
    Personal(PersonalChange),
    Create(Draft),
    Update(Draft),
    Delete(Deleted),
}

/// Una receta como se ha escrito.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Draft {
    /// Al cambiar una receta, con la `version` que se empezó a editar.
    pub body: RecipeBody,
    /// Las líneas de ingredientes que la API aún no ha entendido, por su sitio.
    #[serde(default)]
    pub unread: Vec<usize>,
    /// Sus fotos, para enseñarlas.
    #[serde(default)]
    pub photos: Vec<Photo>,
    /// Las que ya eran de la receta: si dejan de estar, las ha quitado otra persona.
    #[serde(default)]
    pub known_photos: Vec<String>,
}

/// Lo que hace falta para deshacer un borrado que aún no se ha mandado.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Deleted {
    pub recipe: Value,
    /// Lo que estaba por mandar de ella.
    pub replaced: Vec<Change>,
}

/// Los catálogos: lo que se envía de una receta solo lleva sus identificadores.
#[derive(Debug, Clone, Default)]
pub struct Catalogs {
    pub categories: Vec<Value>,
    pub sources: Vec<Value>,
    pub tags: Vec<Value>,
    pub units: Vec<Value>,
}

impl Change {
    /// Lo que cambia: uno nuevo de lo mismo sustituye al anterior.
    pub fn slot(&self) -> String {
        match self {
            Change::Personal(PersonalChange::Favorite(_)) => "favorite".to_owned(),
            Change::Personal(PersonalChange::Rating(_)) => "rating".to_owned(),
            Change::Personal(PersonalChange::Notes(_)) => "notes".to_owned(),
            Change::Personal(PersonalChange::Cooked { day, .. }) => format!("cooked/{day}"),
            Change::Create(_) | Change::Update(_) => CONTENT.to_owned(),
            Change::Delete(_) => DELETE.to_owned(),
        }
    }

    /// Cómo queda la receta con este cambio; `None` si deja de estar.
    pub fn apply(&self, recipe: Option<Value>, id: &str, catalogs: &Catalogs) -> Option<Value> {
        match self {
            Change::Personal(change) => recipe.map(|mut recipe| {
                change.apply(&mut recipe);
                recipe
            }),
            Change::Create(draft) | Change::Update(draft) => Some(draft.write(recipe, id, catalogs)),
            Change::Delete(_) => None,
        }
    }
}

/// El sitio de lo que se escribe de la receta, sea nueva o no, y el de su borrado.
pub const CONTENT: &str = "content";
pub const DELETE: &str = "delete";

impl Draft {
    /// Las líneas y los pasos nuevos, con su identificador puesto: la receta ya tiene los definitivos, y
    /// repetir el envío no los duplica.
    #[must_use]
    pub fn with_ids(mut self) -> Draft {
        let body = &mut self.body;
        let ids = body.ingredients.iter_mut().map(|line| &mut line.id).chain(body.steps.iter_mut().map(|s| &mut s.id));
        for id in ids {
            id.get_or_insert_with(new_id);
        }
        self
    }

    /// Lo mismo, escrito encima de otro que aún no se ha mandado: parte de la misma versión que él.
    #[must_use]
    pub fn following(mut self, had: &Draft) -> Draft {
        self.body.version = had.body.version;
        self.known_photos.clone_from(&had.known_photos);
        // Las líneas que siguen igual siguen también sin leer
        for line in had.unread.iter().filter_map(|index| had.body.ingredients.get(*index)) {
            let same = |other: &LineBody| other.id == line.id && other.text == line.text && other.quantity.is_none();
            if let Some(index) = self.body.ingredients.iter().position(same) {
                self.unread.push(index);
            }
        }
        self.unread.sort_unstable();
        self.unread.dedup();
        self
    }

    /// La receta como quedará al guardarla.
    fn write(&self, recipe: Option<Value>, id: &str, catalogs: &Catalogs) -> Value {
        let mut recipe = recipe.unwrap_or_else(|| {
            json!({
                "id": id, "average_rating": null, "ratings_count": 0, "version": 0, "can_edit": true,
                "personal": { "is_favorite": false, "rating": null, "notes": null, "last_cooked_on": null, "times_cooked": 0 },
                "created_at": jiff::Timestamp::now().strftime("%Y-%m-%dT%H:%M:%S.000000Z").to_string(),
                "category": null, "source": null, "tags": [], "images": [],
            })
        });
        let body = &self.body;
        recipe["title"] = json!(body.title);
        recipe["description"] = json!(body.description);
        recipe["servings"] = json!(body.servings);
        recipe["prep_minutes"] = json!(body.prep_minutes);
        recipe["cook_minutes"] = json!(body.cook_minutes);
        recipe["difficulty"] = json!(body.difficulty);
        recipe["category"] = entry(&catalogs.categories, body.category_id.as_deref(), &recipe["category"]);
        recipe["source"] = entry(&catalogs.sources, body.source_id.as_deref(), &recipe["source"]);
        recipe["tags"] = body.tags.iter().map(|name| tag(name, &catalogs.tags)).collect();
        let lines = body.ingredients.iter().map(|line| {
            let mut value = json!(line);
            value["unit"] = entry(&catalogs.units, line.unit_id.as_deref(), &Value::Null);
            value
        });
        recipe["ingredients"] = lines.collect();
        recipe["steps"] = json!(body.steps);
        let had: Vec<Value> = recipe["images"].as_array().cloned().unwrap_or_default();
        let images = body.images.iter().filter_map(|image| {
            let known = had.iter().find(|photo| photo["id"] == json!(image.id)).cloned();
            let mut photo =
                known.or_else(|| self.photos.iter().find(|photo| photo.id == image.id).map(|photo| json!(photo)))?;
            photo["alt"] = json!(image.alt);
            Some(photo)
        });
        recipe["images"] = images.collect();
        recipe["cover"] = recipe["images"].get(0).cloned().unwrap_or(Value::Null);
        recipe
    }

    /// Lo mismo, para guardarlo encima de lo que tenga ahora el servidor (`latest`). Las líneas, los pasos
    /// y las fotos que otra persona haya quitado ya no existen: los dos primeros se crean de nuevo y las
    /// fotos se quedan fuera.
    #[must_use]
    pub fn over(mut self, latest: &Value) -> Draft {
        let ids = |list: &str| -> HashSet<String> {
            let rows = latest[list].as_array().into_iter().flatten();
            rows.filter_map(|row| row["id"].as_str().map(str::to_owned)).collect()
        };
        let (lines, steps, photos) = (ids("ingredients"), ids("steps"), ids("images"));
        let body = &mut self.body;
        body.ingredients.iter_mut().for_each(|line| line.id = line.id.take().filter(|id| lines.contains(id)));
        body.steps.iter_mut().for_each(|step| step.id = step.id.take().filter(|id| steps.contains(id)));
        let known = &self.known_photos;
        body.images.retain(|image| photos.contains(&image.id) || !known.contains(&image.id));
        body.version = latest["version"].as_u64().and_then(|version| u32::try_from(version).ok());
        self.with_ids()
    }

    /// Lo mismo, para guardarlo como otra receta. Las fotos de la primera siguen siendo suyas: una foto no
    /// puede estar en dos.
    #[must_use]
    pub fn as_new(mut self, title: &str) -> Draft {
        let body = &mut self.body;
        title.clone_into(&mut body.title);
        body.version = None;
        body.ingredients.iter_mut().for_each(|line| line.id = None);
        body.steps.iter_mut().for_each(|step| step.id = None);
        let known = std::mem::take(&mut self.known_photos);
        body.images.retain(|image| !known.contains(&image.id));
        self.with_ids()
    }

    /// Si la receta del servidor ya dice lo que se quería guardar. Pasa cuando llegó a guardarla y se
    /// perdió su respuesta: al repetirlo contesta con un conflicto que no lo es.
    pub fn is_in(&self, recipe: &Value) -> bool {
        let body = &self.body;
        let text = |value: &Value| value.as_str().map(str::to_owned);
        let list = |name: &str| recipe[name].as_array().cloned().unwrap_or_default();
        let names = |names: Vec<String>| names.iter().map(|name| fold(name)).collect::<HashSet<_>>();
        let lines: Vec<_> =
            list("ingredients").iter().map(|line| [&line["section"], &line["text"], &line["note"]].map(text)).collect();
        let steps: Vec<_> =
            list("steps").iter().map(|step| (text(&step["text"]), step["timer_seconds"].as_u64())).collect();
        let images: Vec<_> = list("images").iter().map(|image| [&image["id"], &image["alt"]].map(text)).collect();
        [("title", json!(body.title)), ("description", json!(body.description)), ("servings", json!(body.servings))]
            .into_iter()
            .chain([("prep_minutes", json!(body.prep_minutes)), ("cook_minutes", json!(body.cook_minutes))])
            .chain([("difficulty", json!(body.difficulty))])
            .all(|(field, value)| recipe[field] == value)
            && text(&recipe["category"]["id"]) == body.category_id
            && text(&recipe["source"]["id"]) == body.source_id
            && names(list("tags").iter().filter_map(|tag| text(&tag["name"])).collect()) == names(body.tags.clone())
            && lines
                == body
                    .ingredients
                    .iter()
                    .map(|line| [line.section.clone(), Some(line.text.clone()), line.note.clone()])
                    .collect::<Vec<_>>()
            && steps
                == body
                    .steps
                    .iter()
                    .map(|step| (Some(step.text.clone()), step.timer_seconds.map(u64::from)))
                    .collect::<Vec<_>>()
            && images == body.images.iter().map(|image| [Some(image.id.clone()), image.alt.clone()]).collect::<Vec<_>>()
    }
}

/// La entrada de un catálogo, o la que ya tenía la receta si el catálogo aún no la trae.
fn entry(catalog: &[Value], id: Option<&str>, had: &Value) -> Value {
    let Some(id) = id else { return Value::Null };
    let found = catalog.iter().find(|entry| entry["id"] == id);
    found.or(Some(had).filter(|had| had["id"] == id)).cloned().unwrap_or(Value::Null)
}

/// La etiqueta con ese nombre. Una nueva la crea la API al guardar: hasta entonces no tiene identificador.
fn tag(name: &str, catalog: &[Value]) -> Value {
    let wanted = fold(name);
    let known = catalog.iter().find(|tag| tag["name"].as_str().is_some_and(|name| fold(name) == wanted));
    known.cloned().unwrap_or_else(|| {
        let slug: Vec<&str> = wanted.split(|c: char| !c.is_alphanumeric()).filter(|part| !part.is_empty()).collect();
        json!({ "id": "", "name": name.trim(), "slug": slug.join("-") })
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::form::{IngredientRow, RecipeForm, StepRow};
    use crate::model::{RecipeDetail, RecipeSummary};

    pub fn draft(title: &str, version: Option<u32>) -> Draft {
        let form = RecipeForm {
            title: title.into(),
            ingredients: vec![IngredientRow::group("Masa"), IngredientRow::line("2 tazas de harina")],
            steps: vec![StepRow::new("Hornear.")],
            tags: vec!["Horno".into(), "De la abuela".into()],
            category_id: Some("c".into()),
            ..Default::default()
        };
        let mut draft = form.to_request().into_draft(Vec::new());
        draft.body.version = version;
        draft
    }

    fn catalogs() -> Catalogs {
        Catalogs {
            categories: vec![json!({ "id": "c", "name": "Pan", "slug": "pan", "icon": null })],
            tags: vec![json!({ "id": "t", "name": "horno", "slug": "horno" })],
            units: vec![json!({ "id": "u", "name": "taza", "plural": "tazas", "symbol": null, "base_factor": 250.0 })],
            sources: Vec::new(),
        }
    }

    #[test]
    fn a_new_recipe_can_be_read_before_it_is_sent() {
        let mut draft = draft("Pan", None);
        draft.body.ingredients[0].unit_id = Some("u".into());
        draft.body.ingredients[0].quantity = Some(2.0);
        let recipe = Change::Create(draft).apply(None, "n", &catalogs()).unwrap();
        let summary = RecipeSummary::deserialize(&recipe).unwrap();
        let detail = RecipeDetail::deserialize(&recipe).unwrap();
        assert_eq!((summary.id.as_str(), summary.title.as_str(), summary.version), ("n", "Pan", 0));
        assert_eq!(summary.category.unwrap().name, "Pan");
        let tags: Vec<_> = detail.tags.iter().map(|tag| (tag.id.as_str(), tag.slug.as_str())).collect();
        assert_eq!(tags, [("t", "horno"), ("", "de-la-abuela")]);
        let line = &detail.ingredients[0];
        assert_eq!((line.section.as_deref(), line.text.as_str()), (Some("Masa"), "2 tazas de harina"));
        assert_eq!(line.unit.as_ref().unwrap().name, "taza");
        // Con sus identificadores definitivos
        assert!(line.id.len() == 36 && detail.steps[0].id.len() == 36);
        assert!(detail.can_edit);
    }

    #[test]
    fn a_change_keeps_what_it_does_not_touch() {
        let before = json!({ "id": "a", "title": "Antes", "average_rating": 4.5, "ratings_count": 2, "version": 3,
            "personal": { "is_favorite": true }, "can_edit": true, "category": null, "source": { "id": "s", "name": "Eva" },
            "images": [{ "id": "f1", "alt": null }, { "id": "f2", "alt": null }] });
        let mut draft = draft("Después", Some(3));
        draft.body.source_id = Some("s".into());
        draft.body.images = vec![crate::form::ImageBody { id: "f2".into(), alt: Some("Hecho".into()) }];
        let after = Change::Update(draft).apply(Some(before), "a", &catalogs()).unwrap();
        assert_eq!((&after["title"], &after["average_rating"]), (&json!("Después"), &json!(4.5)));
        assert_eq!((&after["personal"]["is_favorite"], &after["version"]), (&json!(true), &json!(3)));
        // La fuente ya no está en el catálogo que se tiene, pero la receta la llevaba
        assert_eq!(after["source"]["name"], "Eva");
        assert_eq!(after["images"], json!([{ "id": "f2", "alt": "Hecho" }]));
        assert_eq!(after["cover"]["id"], "f2");
    }

    #[test]
    fn rating_a_recipe_moves_its_average() {
        let rate = |recipe: &Value, stars| {
            Change::Personal(PersonalChange::Rating(stars))
                .apply(Some(recipe.clone()), "a", &Catalogs::default())
                .unwrap()
        };
        let shown = |recipe: &Value| {
            (recipe["average_rating"].as_f64(), recipe["ratings_count"].as_u64(), recipe["personal"]["rating"].as_u64())
        };
        let others = json!({ "average_rating": 4.5, "ratings_count": 2, "personal": { "rating": null } });
        let rated = rate(&others, Some(3));
        assert_eq!(shown(&rated), (Some(4.0), Some(3), Some(3)));
        // Repetirlo no la mueve otra vez
        assert_eq!(rate(&rated, Some(3)), rated);
        assert_eq!(shown(&rate(&rated, Some(5))), (Some(4.7), Some(3), Some(5)));
        assert_eq!(rate(&rated, None), others);
        // La primera valoración, y quitarla
        let nobody = json!({ "average_rating": null, "ratings_count": 0, "personal": { "rating": null } });
        let first = rate(&nobody, Some(2));
        assert_eq!(shown(&first), (Some(2.0), Some(1), Some(2)));
        assert_eq!(rate(&first, None), nobody);
    }

    #[test]
    fn a_day_is_only_counted_once() {
        let cook = |recipe: &Value, day: &str, cooked| {
            let change = Change::Personal(PersonalChange::Cooked { day: day.into(), cooked });
            change.apply(Some(recipe.clone()), "a", &Catalogs::default()).unwrap()
        };
        let personal =
            |last: Option<&str>, times| json!({ "personal": { "last_cooked_on": last, "times_cooked": times } });
        let before = personal(Some("2026-12-03"), 2);
        let today = cook(&before, "2026-12-25", true);
        assert_eq!(today, personal(Some("2026-12-25"), 3));
        assert_eq!(cook(&today, "2026-12-25", true), today);
        // Un día anterior que llega después no pasa a ser el último
        assert_eq!(cook(&today, "2026-12-24", true), personal(Some("2026-12-25"), 4));
        // Al quitarlo no se sabe aquí cuál era el anterior. Y si no estaba, no hay nada que quitar
        assert_eq!(cook(&today, "2026-12-25", false), personal(None, 2));
        assert_eq!(cook(&before, "2026-12-25", false), before);
    }

    #[test]
    fn goes_over_what_someone_else_has_changed() {
        let mut mine = draft("Mía", Some(3));
        let line = mine.body.ingredients[0].clone();
        mine.body.ingredients.push(line);
        mine.body.ingredients[0].id = Some("sigue".into());
        mine.body.ingredients[1].id = Some("quitada".into());
        mine.known_photos = vec!["f1".into(), "f2".into()];
        mine.body.images = ["f1", "f2", "nueva"].map(|id| crate::form::ImageBody { id: id.into(), alt: None }).to_vec();
        let latest =
            json!({ "version": 7, "ingredients": [{ "id": "sigue" }], "steps": [], "images": [{ "id": "f2" }] });
        let over = mine.clone().over(&latest);
        assert_eq!(over.body.version, Some(7));
        assert_eq!(over.body.ingredients[0].id.as_deref(), Some("sigue"));
        assert_ne!(over.body.ingredients[1].id.as_deref(), Some("quitada"));
        let photos = |draft: &Draft| draft.body.images.iter().map(|image| image.id.clone()).collect::<Vec<_>>();
        assert_eq!(photos(&over), ["f2", "nueva"]);
        // Como otra receta no comparte nada con la primera
        let new = mine.as_new("Mía (2)");
        assert_eq!((new.body.title.as_str(), new.body.version), ("Mía (2)", None));
        assert_eq!(photos(&new), ["nueva"]);
        assert!(new.body.ingredients.iter().all(|line| line.id.as_ref().is_some_and(|id| id.len() == 36)));
    }

    #[test]
    fn writing_again_keeps_where_it_started() {
        let mut first = draft("Uno", Some(3));
        first.known_photos = vec!["f1".into()];
        assert_eq!(first.unread, [0]);
        // Al volver a abrirla, la línea ya no parece nueva, y la foto añadida antes parece de la receta
        let mut second = Draft { unread: Vec::new(), known_photos: vec!["f1".into(), "f2".into()], ..first.clone() };
        second.body.version = Some(9);
        let other = draft("Dos", None).body.ingredients.remove(0);
        second.body.ingredients.insert(0, other);
        let second = second.following(&first);
        assert_eq!((second.body.version, second.unread.as_slice()), (Some(3), [1].as_slice()));
        assert_eq!(second.known_photos, ["f1"]);
        // Si se ha cambiado, ya dirá el editor si hay que leerla
        let mut third = Draft { unread: Vec::new(), ..first.clone() };
        third.body.ingredients[0].text = "otra cosa".into();
        assert!(third.following(&first).unread.is_empty());
    }

    #[test]
    fn knows_when_it_was_already_saved() {
        let draft = draft("Pan", Some(3));
        let mut saved = Change::Update(draft.clone()).apply(None, "a", &catalogs()).unwrap();
        // La API ordena las etiquetas a su manera
        saved["tags"].as_array_mut().unwrap().reverse();
        assert!(draft.is_in(&saved));
        for (field, value) in
            [("title", json!("Otra")), ("steps", json!([])), ("tags", json!([])), ("servings", json!(4))]
        {
            let mut other = saved.clone();
            other[field] = value;
            assert!(!draft.is_in(&other), "{field}");
        }
    }

    #[test]
    fn only_the_last_change_of_each_thing_counts() {
        let cooked = |day: &str, cooked| Change::Personal(PersonalChange::Cooked { day: day.into(), cooked });
        assert_eq!(cooked("2026-12-24", true).slot(), cooked("2026-12-24", false).slot());
        assert_ne!(cooked("2026-12-24", true).slot(), cooked("2026-12-25", true).slot());
        assert_eq!(Change::Create(draft("a", None)).slot(), Change::Update(draft("b", Some(1))).slot());
        // Y se pueden guardar y volver a leer
        for change in [cooked("2026-12-24", true), Change::Create(draft("a", None))] {
            let text = serde_json::to_string(&change).unwrap();
            assert_eq!(serde_json::from_str::<Change>(&text).unwrap(), change);
        }
    }
}
