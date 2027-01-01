//! La copia de todas las recetas, en SQLite: es de donde lee la interfaz, con conexión y sin ella. La
//! ponen al día los cambios que da la API (docs/sincronizacion.md).
//!
//! Todo se puede volver a pedir, así que al cambiar las tablas se empieza de cero en lugar de
//! migrarlas; lo que aún no tiene el servidor está en otro fichero ([`crate::outbox`]). Las respuestas se
//! guardan como JSON; lo que no se entienda (lo guardó otra versión) es como no tenerlo.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use rusqlite::{Connection, OptionalExtension, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Error, Result};
use crate::form::fold;
use crate::model::{Photo, Recipe, RecipeDetail, RecipeSummary};
use crate::query::{RecipeQuery, Sort};
use crate::search::{self, Search};

const VERSION: i32 = 3;

const SCHEMA: &str = "
    DROP TABLE IF EXISTS recipes; DROP TABLE IF EXISTS entries;
    DROP TABLE IF EXISTS pages; DROP TABLE IF EXISTS documents;
    -- Las recetas, enteras. Lo que no es JSON sale de él, para filtrar, ordenar y buscar
    CREATE TABLE recipes (
        id TEXT PRIMARY KEY, summary TEXT NOT NULL, detail TEXT NOT NULL,
        title TEXT NOT NULL, created_at TEXT NOT NULL, average REAL, ratings INTEGER NOT NULL,
        favorite INTEGER NOT NULL, category TEXT, tags TEXT NOT NULL, words TEXT NOT NULL,
        -- Al recibirlas todas de nuevo, las que aún no han llegado
        stale INTEGER NOT NULL DEFAULT 0
    ) WITHOUT ROWID;
    -- Lo demás, por nombre: los catálogos, la cuenta y lo que se está cocinando
    CREATE TABLE documents (name TEXT PRIMARY KEY, data TEXT NOT NULL, etag TEXT) WITHOUT ROWID;
";

/// Lo que solo hace falta en la ficha: el listado no lo lee.
const DETAIL_FIELDS: [&str; 5] = ["ingredients", "steps", "tags", "images", "can_edit"];

const PROGRESS: &str = "sync";

/// Un listado. Mientras no se hayan recibido todas las recetas la primera vez, `complete` es falso.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RecipeList {
    pub recipes: Vec<RecipeSummary>,
    pub complete: bool,
}

/// Hasta dónde se han recibido los cambios.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    /// Desde dónde seguir; `None` para pedirlas todas.
    pub cursor: Option<String>,
    /// Si alguna vez se han llegado a recibir todas.
    pub complete: bool,
}

/// Unos cambios recibidos, listos para guardar.
#[derive(Debug, Default)]
pub struct Batch<'a> {
    pub recipes: Vec<Value>,
    pub deleted: Vec<&'a str>,
    /// Las que solo están aquí: no vienen del servidor, y no hay que quitarlas por eso.
    pub local: Vec<&'a str>,
    pub cursor: &'a str,
    /// Si no queda más por recibir.
    pub last: bool,
}

pub struct Store(Mutex<Connection>);

impl Store {
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(directory) = path.parent() {
            std::fs::create_dir_all(directory).map_err(|e| Error::Data(e.to_string()))?;
        }
        Store::prepare(Connection::open(path)?)
    }

    /// Una copia que se pierde al cerrar: si el disco falla, se puede seguir sin él.
    pub fn in_memory() -> Result<Store> {
        Store::prepare(Connection::open_in_memory()?)
    }

    fn prepare(connection: Connection) -> Result<Store> {
        connection.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
        let version: i32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version != VERSION {
            connection.execute_batch(&format!("BEGIN; {SCHEMA} PRAGMA user_version = {VERSION}; COMMIT;"))?;
        }
        Ok(Store(Mutex::new(connection)))
    }

    fn connection(&self) -> MutexGuard<'_, Connection> {
        // Un fallo a medias deja la transacción sin confirmar, no la conexión inservible
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // ---- Leer ----------------------------------------------------------------------------------

    pub fn list(&self, query: &RecipeQuery) -> Result<RecipeList> {
        let complete = self.progress()?.complete;
        let search = match query.text.trim() {
            "" => None,
            // Solo signos: nada casa con eso
            text => Some(Search::new(text).ok_or(())),
        };
        let Ok(search) = search.transpose() else { return Ok(RecipeList { recipes: Vec::new(), complete }) };
        let order = match query.sort {
            Sort::Title => "title, id",
            Sort::Newest => "created_at DESC, id",
            Sort::BestRated => "average DESC NULLS LAST, ratings DESC, title, id",
        };
        let connection = self.connection();
        let mut statement = connection.prepare_cached(&format!(
            "SELECT summary, words FROM recipes
             WHERE (?1 IS NULL OR category = ?1) AND (?2 IS NULL OR instr(tags, ' ' || ?2 || ' ') > 0)
               AND (favorite OR NOT ?3) ORDER BY {order}"
        ))?;
        let rows = statement.query_map(params![query.category, query.tag, query.favorite], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut found = Vec::new();
        for row in rows {
            let (summary, words) = row?;
            let score = search.as_ref().map_or(Some(0), |search| search.score(&words));
            if let Some(recipe) = score.and_then(|_| decode(&summary)) {
                found.push((score, recipe));
            }
        }
        if query.sort == Sort::Title {
            // Lo que más se parece, primero; a igualdad, siguen por título
            found.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        }
        Ok(RecipeList { recipes: found.into_iter().map(|(_, recipe)| recipe).collect(), complete })
    }

    pub fn recipe(&self, id: &str) -> Result<Option<Recipe>> {
        let row = self.row(id)?;
        Ok(row.and_then(|(summary, detail)| Some(Recipe { summary: decode(&summary)?, detail: decode(&detail) })))
    }

    /// La receta como se guardó, entera.
    pub fn value(&self, id: &str) -> Result<Option<Value>> {
        let Some((summary, detail)) = self.row(id)? else { return Ok(None) };
        let (Some(Value::Object(mut whole)), Some(Value::Object(detail))) = (decode(&summary), decode(&detail)) else {
            return Ok(None);
        };
        whole.extend(detail);
        Ok(Some(Value::Object(whole)))
    }

    fn row(&self, id: &str) -> Result<Option<(String, String)>> {
        let connection = self.connection();
        let mut statement = connection.prepare_cached("SELECT summary, detail FROM recipes WHERE id = ?")?;
        Ok(statement.query_row([id], |row| Ok((row.get(0)?, row.get(1)?))).optional()?)
    }

    /// Las fotos de todas las recetas.
    pub fn photos(&self) -> Result<Vec<Photo>> {
        let connection = self.connection();
        let mut statement = connection.prepare_cached("SELECT detail FROM recipes")?;
        let details = statement.query_map([], |row| row.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let photos = details.iter().filter_map(|detail| decode::<RecipeDetail>(detail));
        Ok(photos.flat_map(|detail| detail.images).collect())
    }

    /// Cuántas recetas hay de cada categoría y de cada etiqueta, por su `slug`.
    pub fn counts(&self) -> Result<(HashMap<String, u32>, HashMap<String, u32>)> {
        let (mut categories, mut tags) = (HashMap::new(), HashMap::new());
        let connection = self.connection();
        let mut statement = connection.prepare_cached("SELECT category, tags FROM recipes")?;
        for row in statement.query_map([], |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, String>(1)?)))? {
            let (category, slugs) = row?;
            if let Some(category) = category {
                *categories.entry(category).or_default() += 1;
            }
            for slug in slugs.split_whitespace() {
                *tags.entry(slug.to_owned()).or_default() += 1;
            }
        }
        Ok((categories, tags))
    }

    // ---- Guardar -------------------------------------------------------------------------------

    /// Guarda una receta entera.
    pub fn save_recipe(&self, recipe: &Value) -> Result<()> {
        save_recipe(&self.connection(), recipe)
    }

    pub fn delete_recipe(&self, id: &str) -> Result<()> {
        self.connection().execute("DELETE FROM recipes WHERE id = ?", [id])?;
        Ok(())
    }

    pub fn progress(&self) -> Result<Progress> {
        Ok(self.document(PROGRESS)?.unwrap_or_default())
    }

    /// Guarda de una vez unos cambios y hasta dónde llegan. Dice si ha cambiado algo.
    pub fn save_changes(&self, batch: &Batch<'_>) -> Result<bool> {
        let before = self.progress()?;
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        let mut changed = !batch.recipes.is_empty() || !batch.deleted.is_empty();
        if before.cursor.is_none() {
            // Llegan todas: las que falten al terminar ya no existen
            transaction.execute("UPDATE recipes SET stale = 1", [])?;
        }
        for recipe in &batch.recipes {
            save_recipe(&transaction, recipe)?;
        }
        for id in &batch.deleted {
            transaction.prepare_cached("DELETE FROM recipes WHERE id = ?")?.execute([id])?;
        }
        if batch.last {
            for id in &batch.local {
                transaction.execute("UPDATE recipes SET stale = 0 WHERE id = ?", [id])?;
            }
            changed |= transaction.execute("DELETE FROM recipes WHERE stale", [])? > 0;
        }
        let now = Progress { cursor: Some(batch.cursor.to_owned()), complete: before.complete || batch.last };
        changed |= now.complete != before.complete;
        save_document(&transaction, PROGRESS, &serde_json::to_value(now)?, None)?;
        transaction.commit()?;
        Ok(changed)
    }

    /// Lo recibido ya no sirve para seguir desde ahí: se piden todas otra vez. Mientras llegan, se sigue
    /// viendo lo que había.
    pub fn start_over(&self) -> Result<()> {
        let progress = Progress { cursor: None, ..self.progress()? };
        self.save_document(PROGRESS, &serde_json::to_value(progress)?, None)
    }

    // ---- Documentos ----------------------------------------------------------------------------

    pub fn document<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>> {
        let connection = self.connection();
        let mut statement = connection.prepare_cached("SELECT data FROM documents WHERE name = ?")?;
        Ok(statement.query_row([name], |row| row.get::<_, String>(0)).optional()?.as_deref().and_then(decode))
    }

    pub fn document_etag(&self, name: &str) -> Result<Option<String>> {
        let connection = self.connection();
        let mut statement = connection.prepare_cached("SELECT etag FROM documents WHERE name = ?")?;
        Ok(statement.query_row([name], |row| row.get(0)).optional()?.flatten())
    }

    pub fn save_document(&self, name: &str, data: &Value, etag: Option<&str>) -> Result<()> {
        save_document(&self.connection(), name, data, etag)
    }

    pub fn clear(&self) -> Result<()> {
        Ok(self.connection().execute_batch("BEGIN; DELETE FROM recipes; DELETE FROM documents; COMMIT; VACUUM;")?)
    }
}

fn save_document(connection: &Connection, name: &str, data: &Value, etag: Option<&str>) -> Result<()> {
    connection
        .prepare_cached("INSERT OR REPLACE INTO documents (name, data, etag) VALUES (?, ?, ?)")?
        .execute(params![name, data.to_string(), etag])?;
    Ok(())
}

fn save_recipe(connection: &Connection, recipe: &Value) -> Result<()> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let all = |list: &str, field: &str| -> Vec<String> {
        recipe[list].as_array().into_iter().flatten().map(|row| text(&row[field])).collect()
    };
    let id = recipe["id"].as_str().ok_or_else(|| Error::Data("a recipe without identifier".to_owned()))?;
    let title = text(&recipe["title"]);
    let rest = [text(&recipe["description"]), all("steps", "text").join(" ")].join(" ");
    let words = search::index(&title, &all("ingredients", "text").join(" "), &rest);
    let (mut summary, mut detail) = (recipe.clone(), serde_json::Map::new());
    for field in DETAIL_FIELDS {
        if let Some(value) = summary.as_object_mut().and_then(|fields| fields.remove(field)) {
            detail.insert(field.to_owned(), value);
        }
    }
    connection
        .prepare_cached(
            "INSERT OR REPLACE INTO recipes
             (id, summary, detail, title, created_at, average, ratings, favorite, category, tags, words)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )?
        .execute(params![
            id,
            summary.to_string(),
            Value::Object(detail).to_string(),
            fold(&title),
            text(&recipe["created_at"]),
            recipe["average_rating"].as_f64(),
            recipe["ratings_count"].as_i64().unwrap_or(0),
            recipe["personal"]["is_favorite"].as_bool().unwrap_or(false),
            recipe["category"]["slug"].as_str(),
            format!(" {} ", all("tags", "slug").join(" ")),
            words,
        ])?;
    Ok(())
}

fn decode<T: DeserializeOwned>(json: &str) -> Option<T> {
    serde_json::from_str(json).inspect_err(|e| tracing::info!("discarding part of the local copy: {e}")).ok()
}

#[cfg(test)]
pub mod tests {
    use serde_json::json;

    use super::*;

    pub fn recipe(id: &str) -> Value {
        json!({ "id": id, "title": format!("Receta {id}"), "personal": { "is_favorite": false }, "version": 1,
            "created_at": "2026-12-01T10:00:00.000000Z", "ingredients": [], "steps": [], "can_edit": true })
    }

    fn with(id: &str, fields: Value) -> Value {
        let mut recipe = recipe(id);
        let Value::Object(fields) = fields else { panic!("no es un objeto: {fields}") };
        recipe.as_object_mut().unwrap().extend(fields);
        recipe
    }

    pub fn ids(list: &RecipeList) -> Vec<&str> {
        list.recipes.iter().map(|recipe| recipe.id.as_str()).collect()
    }

    fn save(store: &Store, recipes: &[&str], cursor: &str, last: bool) -> bool {
        let recipes = recipes.iter().map(|id| recipe(id)).collect();
        store.save_changes(&Batch { recipes, cursor, last, ..Batch::default() }).unwrap()
    }

    fn found(store: &Store, query: &RecipeQuery) -> Vec<String> {
        store.list(query).unwrap().recipes.into_iter().map(|recipe| recipe.id).collect()
    }

    #[test]
    fn filters_sorts_and_searches_the_copy() {
        let store = Store::in_memory().unwrap();
        for recipe in [
            with(
                "a",
                json!({ "title": "Ñoquis", "average_rating": 4.0, "ratings_count": 1, "created_at": "2026-12-03",
                "category": { "id": "1", "name": "Pasta", "slug": "pasta" }, "tags": [{ "slug": "sin-horno" }, { "slug": "rapida" }] }),
            ),
            with(
                "b",
                json!({ "title": "Árbol de Navidad", "average_rating": 4.0, "ratings_count": 3, "created_at": "2026-12-01",
                "category": { "id": "2", "name": "Postres", "slug": "postres" }, "tags": [{ "slug": "horno" }] }),
            ),
            with(
                "c",
                json!({ "title": "Bizcocho", "created_at": "2026-12-02", "personal": { "is_favorite": true },
                "category": { "id": "2", "name": "Postres", "slug": "postres" }, "ingredients": [{ "text": "2 tomates" }],
                "steps": [{ "text": "Mete en el horno." }] }),
            ),
        ] {
            store.save_recipe(&recipe).unwrap();
        }
        let all = RecipeQuery::default();
        assert_eq!(found(&store, &all), ["b", "c", "a"]);
        assert_eq!(found(&store, &RecipeQuery { sort: Sort::Newest, ..all.clone() }), ["a", "c", "b"]);
        // A igual media, la que tiene más valoraciones; las que nadie ha valorado, al final
        assert_eq!(found(&store, &RecipeQuery { sort: Sort::BestRated, ..all.clone() }), ["b", "a", "c"]);
        let some = |text: &str| Some(text.to_owned());
        assert_eq!(found(&store, &RecipeQuery { category: some("postres"), ..all.clone() }), ["b", "c"]);
        assert_eq!(found(&store, &RecipeQuery { tag: some("horno"), ..all.clone() }), ["b"]);
        assert_eq!(found(&store, &RecipeQuery { favorite: true, ..all.clone() }), ["c"]);
        let search = |text: &str| found(&store, &RecipeQuery { text: text.into(), ..RecipeQuery::default() });
        assert_eq!(search("tomate"), ["c"]);
        assert_eq!(search("NOQUI"), ["a"]);
        assert_eq!(search("¿?"), Vec::<String>::new());
        assert_eq!(
            found(&store, &RecipeQuery { text: "horno".into(), tag: some("horno"), ..all }),
            Vec::<String>::new()
        );
        let (categories, tags) = store.counts().unwrap();
        assert_eq!((categories["postres"], tags["horno"], tags.len()), (2, 1, 3));
    }

    #[test]
    fn a_recipe_comes_back_as_it_was_saved() {
        let store = Store::in_memory().unwrap();
        let whole = with("a", json!({ "ingredients": [{ "id": "i", "text": "2 huevos" }], "tags": [], "nuevo": 1 }));
        store.save_recipe(&whole).unwrap();
        assert_eq!(store.value("a").unwrap().unwrap(), whole);
        let recipe = store.recipe("a").unwrap().unwrap();
        assert_eq!(recipe.detail.unwrap().ingredients[0].text, "2 huevos");
        assert!(store.recipe("b").unwrap().is_none() && store.value("b").unwrap().is_none());
        assert!(store.photos().unwrap().is_empty());
        let photo = json!({ "id": "f", "alt": null, "width": 4, "height": 3,
            "urls": { "small": "s", "medium": "m", "large": "l" } });
        store.save_recipe(&with("c", json!({ "images": [photo] }))).unwrap();
        assert_eq!(store.photos().unwrap()[0].id, "f");
    }

    #[test]
    fn receives_the_recipes_in_parts() {
        let store = Store::in_memory().unwrap();
        let all = RecipeQuery::default();
        assert_eq!(store.list(&all).unwrap(), RecipeList::default());
        assert!(save(&store, &["a", "b"], "uno", false));
        // Ya se ven, aunque falten
        assert!(!store.list(&all).unwrap().complete);
        assert_eq!(ids(&store.list(&all).unwrap()), ["a", "b"]);
        assert!(save(&store, &["c"], "dos", true));
        let list = store.list(&all).unwrap();
        assert_eq!((ids(&list), list.complete), (vec!["a", "b", "c"], true));
        assert_eq!(store.progress().unwrap().cursor.as_deref(), Some("dos"));
        assert!(!save(&store, &[], "dos", true));
        // Lo borrado se va
        store
            .save_changes(&Batch { deleted: vec!["b", "otra"], cursor: "tres", last: true, ..Batch::default() })
            .unwrap();
        assert_eq!(ids(&store.list(&all).unwrap()), ["a", "c"]);
    }

    #[test]
    fn starting_over_removes_only_what_no_longer_exists() {
        let store = Store::in_memory().unwrap();
        let all = RecipeQuery::default();
        save(&store, &["a", "b", "c", "mía"], "uno", true);
        store.start_over().unwrap();
        // Mientras llegan todas se sigue viendo lo que había
        assert!(store.list(&all).unwrap().complete);
        save(&store, &["a"], "dos", false);
        assert_eq!(store.list(&all).unwrap().recipes.len(), 4);
        store
            .save_changes(&Batch {
                recipes: vec![recipe("c")],
                local: vec!["mía"],
                cursor: "tres",
                last: true,
                ..Batch::default()
            })
            .unwrap();
        assert_eq!(ids(&store.list(&all).unwrap()), ["a", "c", "mía"]);
    }

    #[test]
    fn starts_over_with_a_copy_of_another_version() {
        let path = std::env::temp_dir().join(format!("recetas-prueba-{}.db", std::process::id()));
        let store = Store::open(&path).unwrap();
        save(&store, &["a"], "uno", true);
        drop(store);
        assert!(Store::open(&path).unwrap().recipe("a").unwrap().is_some());
        Connection::open(&path).unwrap().pragma_update(None, "user_version", VERSION + 1).unwrap();
        let store = Store::open(&path).unwrap();
        assert!(store.recipe("a").unwrap().is_none());
        assert_eq!(store.progress().unwrap(), Progress::default());
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }
}
