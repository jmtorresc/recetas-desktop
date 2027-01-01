//! La cola de lo que se ha cambiado y el servidor todavía no tiene. Es lo único de este equipo que no se
//! puede volver a pedir, así que va en su propio fichero, con los datos de la aplicación y no en la
//! caché, y sus tablas no se vacían nunca al cambiar de versión: se amplían.

use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use crate::changes::{CONTENT, Change, DELETE};
use crate::error::{Error, Result};

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS changes (
        -- El orden en que se mandan
        position INTEGER PRIMARY KEY AUTOINCREMENT,
        -- De qué cuenta es: lo de una no se manda nunca con la sesión de otra
        owner TEXT NOT NULL,
        recipe_id TEXT NOT NULL,
        slot TEXT NOT NULL,
        change TEXT NOT NULL,
        -- Sube cada vez que se sustituye: mientras se manda uno, puede llegar otro de lo mismo
        revision INTEGER NOT NULL DEFAULT 1,
        -- Por qué no lo quiere el servidor, si hay que preguntar qué hacer
        trouble TEXT,
        UNIQUE (owner, recipe_id, slot)
    );
";

/// Por qué se ha quedado sin guardar en el servidor lo que se escribió de una receta.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Alguien la ha cambiado mientras tanto.
    Changed,
    /// Alguien la ha borrado.
    Gone,
    /// El servidor no la acepta: ya no se puede cambiar o algo no vale.
    Refused,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Trouble {
    pub reason: Reason,
    /// Lo que ha dicho el servidor, para la persona.
    pub detail: Option<String>,
}

/// Un cambio de la cola.
#[derive(Debug, Clone, PartialEq)]
pub struct Pending {
    pub position: i64,
    pub revision: i64,
    pub recipe_id: String,
    pub change: Change,
    pub trouble: Option<Trouble>,
}

pub struct Outbox {
    connection: Mutex<Connection>,
    /// El que se está mandando ahora; 0 si ninguno.
    sending: AtomicI64,
}

impl Outbox {
    pub fn open(path: &Path) -> Result<Outbox> {
        if let Some(directory) = path.parent() {
            std::fs::create_dir_all(directory).map_err(|e| Error::Data(e.to_string()))?;
        }
        Outbox::prepare(Connection::open(path)?)
    }

    pub fn in_memory() -> Result<Outbox> {
        Outbox::prepare(Connection::open_in_memory()?)
    }

    fn prepare(connection: Connection) -> Result<Outbox> {
        // Aquí se escribe poco y no se puede perder nada: cada cambio llega al disco antes de seguir
        connection.execute_batch(&format!("PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; {SCHEMA}"))?;
        Ok(Outbox { connection: Mutex::new(connection), sending: AtomicI64::new(0) })
    }

    fn connection(&self) -> MutexGuard<'_, Connection> {
        self.connection.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Apunta un cambio. Si ya había otro de lo mismo, ocupa su sitio en la cola.
    pub fn add(&self, owner: &str, recipe_id: &str, change: &Change) -> Result<()> {
        let slot = change.slot();
        let had = if slot == CONTENT { self.content(owner, recipe_id)? } else { None };
        let change = match (had.map(|had| had.change), change.clone()) {
            // Lo que aún no se ha creado se sigue creando, y lo ya cambiado parte de la misma versión
            (Some(Change::Create(had)), Change::Update(draft)) => Change::Create(draft.following(&had)),
            (Some(Change::Update(had)), Change::Update(draft)) => Change::Update(draft.following(&had)),
            (_, change) => change,
        };
        self.connection().execute(
            "INSERT INTO changes (owner, recipe_id, slot, change) VALUES (?, ?, ?, ?)
             ON CONFLICT (owner, recipe_id, slot)
             DO UPDATE SET change = excluded.change, revision = revision + 1, trouble = NULL",
            params![owner, recipe_id, slot, serde_json::to_string(&change)?],
        )?;
        Ok(())
    }

    /// Todo lo pendiente de una cuenta, en su orden.
    pub fn all(&self, owner: &str) -> Result<Vec<Pending>> {
        let connection = self.connection();
        let mut statement = connection.prepare_cached(
            "SELECT position, revision, recipe_id, change, trouble FROM changes WHERE owner = ? ORDER BY position",
        )?;
        let rows = statement.query_map([owner], read)?.collect::<rusqlite::Result<Vec<_>>>()?;
        // Lo que no se entienda (lo escribió una versión posterior) se queda guardado, sin tocarlo
        Ok(rows.into_iter().flatten().collect())
    }

    /// Lo pendiente de una receta, en su orden.
    pub fn of(&self, owner: &str, recipe_id: &str) -> Result<Vec<Pending>> {
        Ok(self.all(owner)?.into_iter().filter(|pending| pending.recipe_id == recipe_id).collect())
    }

    /// Lo que se ha escrito de una receta, si aún no lo tiene el servidor.
    pub fn content(&self, owner: &str, recipe_id: &str) -> Result<Option<Pending>> {
        self.slot(owner, recipe_id, CONTENT)
    }

    /// Su borrado, si aún no se ha mandado ni va de camino.
    pub fn deletion(&self, owner: &str, recipe_id: &str) -> Result<Option<Pending>> {
        let deletion = self.slot(owner, recipe_id, DELETE)?;
        Ok(deletion.filter(|pending| pending.position != self.sending.load(Ordering::SeqCst)))
    }

    fn slot(&self, owner: &str, recipe_id: &str, slot: &str) -> Result<Option<Pending>> {
        let connection = self.connection();
        let mut statement = connection.prepare_cached(
            "SELECT position, revision, recipe_id, change, trouble FROM changes
             WHERE owner = ? AND recipe_id = ? AND slot = ?",
        )?;
        Ok(statement.query_row([owner, recipe_id, slot], read).optional()?.flatten())
    }

    /// El siguiente que se puede mandar. Lo que espera una respuesta de la persona se queda, y con una
    /// receta que no se ha llegado a crear, también lo demás que se haya hecho con ella.
    pub fn next(&self, owner: &str) -> Result<Option<Pending>> {
        let all = self.all(owner)?;
        let stuck: Vec<&str> = all
            .iter()
            .filter(|pending| pending.trouble.is_some() && matches!(pending.change, Change::Create(_)))
            .map(|pending| pending.recipe_id.as_str())
            .collect();
        let ready = |pending: &&Pending| pending.trouble.is_none() && !stuck.contains(&pending.recipe_id.as_str());
        let next = all.iter().find(ready).cloned();
        self.sending.store(next.as_ref().map_or(0, |pending| pending.position), Ordering::SeqCst);
        Ok(next)
    }

    /// Ya no se está mandando nada.
    pub fn rest(&self) {
        self.sending.store(0, Ordering::SeqCst);
    }

    /// El servidor ya tiene un cambio: sale de la cola. Si mientras tanto se ha escrito otra cosa de lo
    /// mismo, lo que queda es cambiar lo que se acaba de guardar, con su `version`.
    pub fn settle(&self, sent: &Pending, version: Option<u32>) -> Result<()> {
        let connection = self.connection();
        let removed = connection
            .execute("DELETE FROM changes WHERE position = ? AND revision = ?", [sent.position, sent.revision])?;
        if removed > 0 {
            return Ok(());
        }
        let left = connection
            .query_row(
                "SELECT position, revision, recipe_id, change, trouble FROM changes WHERE position = ?",
                [sent.position],
                read,
            )
            .optional()?;
        if let Some(Change::Create(mut draft) | Change::Update(mut draft)) = left.flatten().map(|left| left.change) {
            draft.body.version = version;
            connection.execute(
                "UPDATE changes SET change = ? WHERE position = ?",
                params![serde_json::to_string(&Change::Update(draft))?, sent.position],
            )?;
        }
        Ok(())
    }

    /// El servidor no lo quiere y hay que preguntar. Si mientras tanto se ha escrito otra cosa, se probará
    /// con ella.
    pub fn set_trouble(&self, sent: &Pending, trouble: &Trouble) -> Result<()> {
        self.connection().execute(
            "UPDATE changes SET trouble = ? WHERE position = ? AND revision = ?",
            params![serde_json::to_string(trouble)?, sent.position, sent.revision],
        )?;
        Ok(())
    }

    pub fn remove(&self, position: i64) -> Result<()> {
        self.connection().execute("DELETE FROM changes WHERE position = ?", [position])?;
        Ok(())
    }

    /// Todo lo de una receta.
    pub fn forget(&self, owner: &str, recipe_id: &str) -> Result<()> {
        self.connection().execute("DELETE FROM changes WHERE owner = ? AND recipe_id = ?", [owner, recipe_id])?;
        Ok(())
    }

    /// Todo lo de una cuenta, cuando sale y acepta perderlo.
    pub fn clear(&self, owner: &str) -> Result<()> {
        self.connection().execute("DELETE FROM changes WHERE owner = ?", [owner])?;
        Ok(())
    }
}

/// Un cambio, o `None` si no se entiende.
fn read(row: &Row<'_>) -> rusqlite::Result<Option<Pending>> {
    let (change, trouble): (String, Option<String>) = (row.get(3)?, row.get(4)?);
    let change = serde_json::from_str(&change)
        .inspect_err(|e| tracing::warn!("a pending change cannot be understood by this version: {e}"));
    let (position, revision, recipe_id) = (row.get(0)?, row.get(1)?, row.get(2)?);
    Ok(change.ok().map(|change| Pending {
        position,
        revision,
        recipe_id,
        change,
        trouble: trouble.and_then(|trouble| serde_json::from_str(&trouble).ok()),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changes::tests::draft;
    use crate::model::PersonalChange;

    fn rating(stars: u8) -> Change {
        Change::Personal(PersonalChange::Rating(Some(stars)))
    }

    fn version(outbox: &Outbox) -> Option<u32> {
        match outbox.content("yo", "a").unwrap().unwrap().change {
            Change::Create(draft) | Change::Update(draft) => draft.body.version,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn keeps_the_last_of_each_thing_and_its_order() {
        let outbox = Outbox::in_memory().unwrap();
        for change in [Change::Create(draft("Pan", None)), rating(3), rating(5)] {
            outbox.add("yo", "a", &change).unwrap();
        }
        outbox.add("otra", "a", &rating(1)).unwrap();
        // Seguir escribiendo una que aún no se ha mandado no la convierte en un cambio
        outbox.add("yo", "a", &Change::Update(draft("Pan de ajo", Some(0)))).unwrap();
        let all: Vec<Change> = outbox.all("yo").unwrap().into_iter().map(|pending| pending.change).collect();
        assert_eq!(all.len(), 2);
        assert!(
            matches!(&all[0], Change::Create(draft) if draft.body.title == "Pan de ajo" && draft.body.version.is_none())
        );
        assert_eq!(all[1], rating(5));
        // Lo de otra cuenta espera a que vuelva
        outbox.clear("yo").unwrap();
        assert_eq!((outbox.all("yo").unwrap().len(), outbox.all("otra").unwrap().len()), (0, 1));
    }

    #[test]
    fn what_changes_while_it_is_being_sent_is_not_lost() {
        let outbox = Outbox::in_memory().unwrap();
        outbox.add("yo", "a", &Change::Update(draft("Uno", Some(3)))).unwrap();
        let sent = outbox.next("yo").unwrap().unwrap();
        outbox.add("yo", "a", &Change::Update(draft("Dos", Some(3)))).unwrap();
        assert_eq!(version(&outbox), Some(3));
        outbox.settle(&sent, Some(4)).unwrap();
        // Queda el segundo, que ya parte de lo guardado
        assert_eq!(version(&outbox), Some(4));
        let sent = outbox.next("yo").unwrap().unwrap();
        outbox.settle(&sent, Some(5)).unwrap();
        assert!(outbox.next("yo").unwrap().is_none());
        // Una nueva que se ha llegado a crear pasa a ser un cambio
        outbox.add("yo", "a", &Change::Create(draft("Uno", None))).unwrap();
        let sent = outbox.next("yo").unwrap().unwrap();
        outbox.add("yo", "a", &Change::Update(draft("Dos", Some(0)))).unwrap();
        outbox.settle(&sent, Some(1)).unwrap();
        assert!(matches!(outbox.content("yo", "a").unwrap().unwrap().change, Change::Update(_)));
        assert_eq!(version(&outbox), Some(1));
    }

    #[test]
    fn what_waits_for_an_answer_does_not_stop_the_rest() {
        let outbox = Outbox::in_memory().unwrap();
        let trouble = Trouble { reason: Reason::Refused, detail: Some("No vale.".into()) };
        outbox.add("yo", "a", &Change::Create(draft("Pan", None))).unwrap();
        outbox.add("yo", "a", &rating(5)).unwrap();
        outbox.add("yo", "b", &rating(4)).unwrap();
        let sent = outbox.next("yo").unwrap().unwrap();
        outbox.set_trouble(&sent, &trouble).unwrap();
        // La valoración de la que no se ha creado espera con ella
        let next = outbox.next("yo").unwrap().unwrap();
        assert_eq!((next.recipe_id.as_str(), &next.change), ("b", &rating(4)));
        assert_eq!(outbox.content("yo", "a").unwrap().unwrap().trouble, Some(trouble));
        // Al escribir otra cosa se vuelve a probar
        outbox.add("yo", "a", &Change::Update(draft("Pan", None))).unwrap();
        assert_eq!(outbox.next("yo").unwrap().unwrap().recipe_id, "a");
    }

    #[test]
    fn a_deletion_on_its_way_can_no_longer_be_undone_here() {
        let outbox = Outbox::in_memory().unwrap();
        let deleted = crate::changes::Deleted { recipe: serde_json::json!({ "id": "a" }), replaced: vec![rating(5)] };
        outbox.add("yo", "a", &Change::Delete(deleted)).unwrap();
        assert!(outbox.deletion("yo", "a").unwrap().is_some());
        outbox.next("yo").unwrap();
        assert!(outbox.deletion("yo", "a").unwrap().is_none());
        outbox.rest();
        assert!(outbox.deletion("yo", "a").unwrap().is_some());
    }

    #[test]
    fn survives_closing_the_application() {
        let path = std::env::temp_dir().join(format!("recetas-cola-{}.db", std::process::id()));
        Outbox::open(&path).unwrap().add("yo", "a", &rating(5)).unwrap();
        // Y lo que haya apuntado una versión posterior se queda como estaba
        Connection::open(&path)
            .unwrap()
            .execute("INSERT INTO changes (owner, recipe_id, slot, change) VALUES ('yo', 'a', 'x', '{\"x\":1}')", [])
            .unwrap();
        let outbox = Outbox::open(&path).unwrap();
        assert_eq!(outbox.all("yo").unwrap().len(), 1);
        let rows: u32 = outbox.connection().query_row("SELECT count(*) FROM changes", [], |row| row.get(0)).unwrap();
        assert_eq!(rows, 2);
        drop(outbox);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }
}
