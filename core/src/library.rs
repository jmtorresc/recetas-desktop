//! Las recetas de la cuenta. La interfaz lee la copia local, que las tiene todas, y lo que cambia lo
//! cambia ahí: se ve al momento y, si no hay conexión, espera en la cola hasta que la haya
//! (docs/sincronizacion.md).

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::api::Api;
use crate::changes::{Catalogs, Change, Deleted, Draft};
use crate::error::{Error, Result};
use crate::form::{RecipeBody, SourceBody, new_id};
use crate::model::{
    Account, Category, CategoryChange, IngredientList, PersonalChange, Photo, Recipe, Source, Tag, TagChange,
};
use crate::outbox::{Outbox, Pending, Reason, Trouble};
use crate::query::RecipeQuery;
use crate::store::{Batch, RecipeList, Store};

/// Lo que espera quien guarda una receta a que conteste el servidor. Después va a la cola: si llegó a
/// guardarse, al repetir el envío se nota.
const PATIENCE: Duration = Duration::from_secs(10);

const CATEGORIES: &str = "categories";
const TAGS: &str = "tags";
const SOURCES: &str = "sources";
const UNITS: &str = "units";
const ACCOUNT: &str = "account";

pub struct Library {
    api: Arc<Api>,
    store: Arc<Store>,
    outbox: Outbox,
    /// Lo que lee o cambia recetas en el servidor va de uno en uno: si no, una respuesta que se retrasa
    /// podría pisar en la copia a otra posterior.
    turn: tokio::sync::Mutex<()>,
    /// Mirar lo que hay pendiente y guardar en la copia es todo uno. No se espera a la red con él cogido:
    /// también lo coge la interfaz.
    copy: Mutex<()>,
    /// De cada receta y versión enviadas desde la cola, la que tiene ahora: quien la estuviera editando
    /// mientras tanto partía de la anterior, y no es que la haya cambiado otra persona.
    renumbered: Mutex<HashMap<(String, u32), u32>>,
    patience: Duration,
}

/// Dónde ha quedado una receta al guardarla.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Saved {
    Sent,
    /// En la cola, detrás de algo que aún no se había mandado: sale a continuación.
    Next,
    /// En la cola, hasta que haya conexión.
    Waiting,
}

/// Lo que ha salido de la cola.
#[derive(Debug, Default)]
pub struct Pushed {
    /// Si la copia ha cambiado.
    pub changed: bool,
    /// Lo que el servidor no ha aceptado y se ha deshecho. Lo que se escribió de una receta no se deshace
    /// nunca: queda en [`Waiting::troubles`].
    pub refused: Vec<Refused>,
    /// Por qué se ha quedado algo sin mandar.
    pub stopped: Option<Error>,
}

#[derive(Debug)]
pub struct Refused {
    pub title: String,
    pub error: Error,
}

/// Lo que se ha recibido.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pulled {
    pub changed: bool,
    /// Si queda más: hay que volver a pedir.
    pub more: bool,
}

/// Lo que el servidor todavía no tiene.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Waiting {
    /// Los cambios que se mandarán solos.
    pub changes: usize,
    /// De qué recetas son.
    pub recipes: BTreeSet<String>,
    /// Las recetas por las que hay que preguntar.
    pub troubles: Vec<TroubledRecipe>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TroubledRecipe {
    pub id: String,
    /// El que se le ha puesto aquí.
    pub title: String,
    /// Si el servidor no ha llegado a tenerla nunca.
    pub is_new: bool,
    pub trouble: Trouble,
}

/// Qué se hace con lo que se escribió de una receta y el servidor no ha querido.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// Se guarda encima de lo que haya cambiado otra persona.
    Mine,
    /// Se descarta: queda como está en el servidor.
    Theirs,
    /// Se guarda como otra receta, con este título, y la primera queda como está en el servidor.
    Both(String),
}

impl Library {
    pub fn new(api: Arc<Api>, store: Arc<Store>, outbox: Outbox) -> Library {
        let library = Library {
            api,
            store,
            outbox,
            turn: tokio::sync::Mutex::default(),
            copy: Mutex::default(),
            renumbered: Mutex::default(),
            patience: PATIENCE,
        };
        if let Err(e) = library.show_waiting() {
            tracing::warn!("could not show the recipes that have not been sent: {e}");
        }
        library
    }

    fn copy(&self) -> MutexGuard<'_, ()> {
        self.copy.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// De quién es lo que se cambie. Se sabe desde la primera vez que hubo conexión.
    fn owner(&self) -> Result<String> {
        let account = self.account()?.ok_or_else(|| Error::Network("the account is not known yet".to_owned()))?;
        Ok(account.id)
    }

    /// La de quien está dentro, aunque se acabe de entrar y no se sepa todavía.
    async fn known_owner(&self) -> Result<String> {
        if self.account()?.is_none() {
            self.refresh_account().await?;
        }
        self.owner()
    }

    // ---- Leer ----------------------------------------------------------------------------------

    pub fn list(&self, query: &RecipeQuery) -> Result<RecipeList> {
        self.store.list(query)
    }

    pub fn recipe(&self, id: &str) -> Result<Option<Recipe>> {
        self.store.recipe(id)
    }

    /// Si han llegado todas las recetas alguna vez: la que no está, no existe.
    pub fn is_complete(&self) -> bool {
        self.store.progress().is_ok_and(|progress| progress.complete)
    }

    /// Las fotos de todas las recetas.
    pub fn photos(&self) -> Result<Vec<Photo>> {
        self.store.photos()
    }

    /// Lo que aún no tiene el servidor.
    pub fn waiting(&self) -> Result<Waiting> {
        let Ok(owner) = self.owner() else { return Ok(Waiting::default()) };
        let mut waiting = Waiting::default();
        for pending in self.outbox.all(&owner)? {
            let is_new = matches!(pending.change, Change::Create(_));
            match (pending.trouble, pending.change) {
                (Some(trouble), Change::Create(draft) | Change::Update(draft)) => {
                    let (id, title) = (pending.recipe_id, draft.body.title);
                    waiting.troubles.push(TroubledRecipe { id, title, is_new, trouble });
                }
                _ => {
                    waiting.changes += 1;
                    waiting.recipes.insert(pending.recipe_id);
                }
            }
        }
        Ok(waiting)
    }

    // ---- Cambiar -------------------------------------------------------------------------------

    /// Apunta algo de la cuenta en una receta. Falta mandarlo, con [`Library::push`].
    pub fn annotate(&self, id: &str, change: PersonalChange) -> Result<()> {
        self.keep_for_later(id, &Change::Personal(change))
    }

    /// Guarda una receta escrita aquí: en el servidor si `online` y contesta y, si no, en la cola. Si lo
    /// que el servidor contesta es que no, no se guarda en ningún sitio y se devuelve por qué: quien la
    /// escribe aún la tiene delante. [`Error::is_conflict`] es que alguien la ha cambiado; para guardarla
    /// encima, [`Library::save_over`].
    pub async fn save_recipe(&self, id: &str, mut change: Change, online: bool) -> Result<Saved> {
        if online && self.outbox.content(&self.owner()?, id)?.is_some() {
            // Lo nuevo ocupa el sitio de lo que había
            return self.keep_for_later(id, &change).map(|()| Saved::Next);
        }
        self.renumber(id, &mut change);
        if online {
            let sending = async {
                let _turn = self.turn.lock().await;
                // Puede haber cambiado mientras se esperaba el turno
                self.renumber(id, &mut change);
                let saved = self.send_content(id, &change).await?;
                Ok(self.keep(&saved))
            };
            let late = |_| Err(Error::Network("the server is taking too long".to_owned()));
            match tokio::time::timeout(self.patience, sending).await.unwrap_or_else(late) {
                Ok(kept) => return kept.map(|()| Saved::Sent),
                // Sin sesión tampoco se pierde: se mandará al volver a entrar
                Err(Error::SignedOut) => {
                    self.keep_for_later(id, &change)?;
                    return Err(Error::SignedOut);
                }
                Err(e) if is_refusal(&e) => return Err(e),
                Err(e) => tracing::info!("the recipe will be sent later: {e}"),
            }
        }
        self.keep_for_later(id, &change).map(|()| Saved::Waiting)
    }

    /// Le pone la versión que tiene ahora lo que se empezó a editar, si entre tanto se ha enviado desde aquí.
    fn renumber(&self, id: &str, change: &mut Change) {
        let Change::Update(Draft { body: RecipeBody { version: Some(version), .. }, .. }) = change else { return };
        let renumbered = self.renumbered.lock().unwrap_or_else(PoisonError::into_inner);
        while let Some(next) = renumbered.get(&(id.to_owned(), *version)) {
            *version = *next;
        }
    }

    /// Guarda una receta encima de lo que haya cambiado otra persona.
    pub async fn save_over(&self, id: &str, draft: Draft) -> Result<()> {
        let _turn = self.turn.lock().await;
        let saved = self.send_over(id, draft).await?;
        self.keep(&saved)
    }

    /// Borra una receta. Se puede recuperar con [`Library::restore_recipe`].
    pub fn delete_recipe(&self, id: &str) -> Result<()> {
        let owner = self.owner()?;
        let _copy = self.copy();
        let Some(recipe) = self.store.value(id)? else { return Ok(()) };
        // Lo que estuviera por mandar ya no hace falta, salvo que se arrepienta
        let replaced = self.outbox.of(&owner, id)?.into_iter().map(|pending| pending.change).collect();
        self.outbox.forget(&owner, id)?;
        self.outbox.add(&owner, id, &Change::Delete(Deleted { recipe, replaced }))?;
        self.store.delete_recipe(id)
    }

    /// Recupera una receta borrada, aquí si aún no se había mandado y, si no, en el servidor.
    pub async fn restore_recipe(&self, id: &str) -> Result<()> {
        if self.undo_deletion(id)? {
            return Ok(());
        }
        // Puede ir de camino: se espera a que llegue
        let _turn = self.turn.lock().await;
        if self.undo_deletion(id)? {
            return Ok(());
        }
        let recipe = self.api.restore_recipe(id).await?;
        self.keep(&recipe)
    }

    fn undo_deletion(&self, id: &str) -> Result<bool> {
        let owner = self.owner()?;
        let _copy = self.copy();
        let Some(Pending { change: Change::Delete(deleted), position, .. }) = self.outbox.deletion(&owner, id)? else {
            return Ok(false);
        };
        self.outbox.remove(position)?;
        for change in &deleted.replaced {
            self.outbox.add(&owner, id, change)?;
        }
        self.store.save_recipe(&deleted.recipe)?;
        Ok(true)
    }

    /// Decide qué se hace con lo que el servidor no quiso ([`Waiting::troubles`]). Hace falta conexión.
    pub async fn resolve(&self, id: &str, choice: Choice) -> Result<()> {
        let owner = self.owner()?;
        let _turn = self.turn.lock().await;
        let Some(pending) = self.outbox.content(&owner, id)? else { return Ok(()) };
        let (Change::Create(draft) | Change::Update(draft)) = pending.change.clone() else { return Ok(()) };
        if choice == Choice::Mine {
            let saved = self.send_over(id, draft).await?;
            self.outbox.settle(&pending, version_of(&saved))?;
            return self.keep(&saved);
        }
        let latest = self.latest(id).await?;
        if let Choice::Both(title) = choice {
            self.keep_for_later(&new_id(), &Change::Create(draft.as_new(&title)))?;
        }
        self.outbox.remove(pending.position)?;
        self.keep_latest(&owner, id, latest.as_ref())
    }

    /// Apunta un cambio en la cola y lo deja hecho en la copia.
    fn keep_for_later(&self, id: &str, change: &Change) -> Result<()> {
        let owner = self.owner()?;
        let _copy = self.copy();
        // Primero en la cola: si se corta aquí, no se pierde
        self.outbox.add(&owner, id, change)?;
        if let Some(recipe) = change.apply(self.store.value(id)?, id, &self.catalogs()?) {
            self.store.save_recipe(&recipe)?;
        }
        Ok(())
    }

    /// Guarda una receta del servidor, con lo que haya pendiente de ella encima.
    fn keep(&self, recipe: &Value) -> Result<()> {
        let id = id_of(recipe)?;
        let owner = self.owner()?;
        let _copy = self.copy();
        let pending = self.outbox.of(&owner, id)?;
        match self.with_pending(&owner, id, recipe, pending.iter().map(|pending| &pending.change))? {
            Some(recipe) => self.store.save_recipe(&recipe),
            None => self.store.delete_recipe(id),
        }
    }

    /// Una receta del servidor con lo que hay pendiente de ella. Si está borrada aquí, se apunta cómo está
    /// ahora: es lo que volvería al deshacerlo.
    fn with_pending<'a>(
        &self,
        owner: &str,
        id: &str,
        recipe: &Value,
        pending: impl IntoIterator<Item = &'a Change> + Clone,
    ) -> Result<Option<Value>> {
        let catalogs = self.catalogs()?;
        for change in pending.clone() {
            if let Change::Delete(Deleted { replaced, .. }) = change {
                if let Some(recipe) = compose(recipe.clone(), id, replaced, &catalogs) {
                    let deleted = Deleted { recipe, replaced: replaced.clone() };
                    self.outbox.add(owner, id, &Change::Delete(deleted))?;
                }
                return Ok(None);
            }
        }
        Ok(compose(recipe.clone(), id, pending, &catalogs))
    }

    /// Deja una receta como está en el servidor. Si ya no está, tampoco queda nada por mandar de ella,
    /// salvo lo que se haya escrito: por eso se pregunta.
    fn keep_latest(&self, owner: &str, id: &str, latest: Option<&Value>) -> Result<()> {
        if let Some(recipe) = latest {
            return self.keep(recipe);
        }
        let _copy = self.copy();
        if self.outbox.content(owner, id)?.is_none() {
            self.outbox.forget(owner, id)?;
            self.store.delete_recipe(id)?;
        }
        Ok(())
    }

    /// Las recetas que están en la cola y no en la copia, a la vista. Pasa si la copia se ha vaciado, o si
    /// alguien ha borrado una en la que aquí se había escrito.
    fn show_waiting(&self) -> Result<()> {
        let Ok(owner) = self.owner() else { return Ok(()) };
        let _copy = self.copy();
        let pending = self.outbox.all(&owner)?;
        for written in pending.iter().filter(|pending| is_written(&pending.change)) {
            let id = &written.recipe_id;
            if self.store.value(id)?.is_none() {
                let of_it = pending.iter().filter(|other| other.recipe_id == *id).map(|pending| &pending.change);
                if let Some(recipe) = compose(Value::Null, id, of_it, &self.catalogs()?) {
                    self.store.save_recipe(&recipe)?;
                }
            }
        }
        Ok(())
    }

    fn catalogs(&self) -> Result<Catalogs> {
        let list = |name: &str| Ok::<_, Error>(self.store.document(name)?.unwrap_or_default());
        Ok(Catalogs { categories: list(CATEGORIES)?, sources: list(SOURCES)?, tags: list(TAGS)?, units: list(UNITS)? })
    }

    // ---- Poner de acuerdo la copia y el servidor -------------------------------------------------

    /// Manda lo que haya en la cola, en su orden, hasta que se acabe o falle la conexión.
    pub async fn push(&self) -> Result<Pushed> {
        let _turn = self.turn.lock().await;
        // Puede quedar algo de antes de volver a entrar
        let owner = self.known_owner().await?;
        let mut pushed = Pushed::default();
        while let Some(pending) = self.outbox.next(&owner)? {
            let sent = self.push_one(&owner, &pending).await;
            self.outbox.rest();
            match sent {
                Ok(refused) => {
                    pushed.changed = true;
                    pushed.refused.extend(refused);
                }
                Err(e) => {
                    pushed.stopped = Some(e);
                    break;
                }
            }
        }
        Ok(pushed)
    }

    /// Manda un cambio y deja la copia como diga el servidor. Un error es que no ha llegado: se queda en
    /// la cola. Lo que no acepta sale de ella, menos lo escrito de una receta, que espera una respuesta.
    async fn push_one(&self, owner: &str, pending: &Pending) -> Result<Option<Refused>> {
        let id = &pending.recipe_id;
        let refusal = match &pending.change {
            Change::Personal(change) => match self.api.annotate(id, change).await {
                Ok(answer) => {
                    let _copy = self.copy();
                    self.outbox.settle(pending, None)?;
                    self.save_personal(owner, id, &answer)?;
                    return Ok(None);
                }
                Err(e) if !is_refusal(&e) => return Err(e),
                Err(e) => e,
            },
            change @ (Change::Create(draft) | Change::Update(draft)) => match self.send_content(id, change).await {
                Ok(saved) => {
                    let version = version_of(&saved);
                    let before = draft.body.version.unwrap_or(0);
                    if let Some(now) = version.filter(|now| *now > before) {
                        let mut renumbered = self.renumbered.lock().unwrap_or_else(PoisonError::into_inner);
                        renumbered.insert((id.clone(), before), now);
                    }
                    self.outbox.settle(pending, version)?;
                    self.keep(&saved)?;
                    return Ok(None);
                }
                Err(e) if !is_refusal(&e) => return Err(e),
                Err(e) => {
                    let reason = match e.status() {
                        Some(409) => Reason::Changed,
                        Some(404 | 410) => Reason::Gone,
                        _ => Reason::Refused,
                    };
                    self.outbox.set_trouble(pending, &Trouble { reason, detail: Some(e.to_string()) })?;
                    return Ok(None);
                }
            },
            Change::Delete(_) => match self.api.delete_recipe(id).await {
                // Ya la había borrado otra persona, o no se llegó a crear
                Err(e) if is_refusal(&e) && !is_gone(&e) => e,
                Err(e) if !is_gone(&e) => return Err(e),
                _ => {
                    self.outbox.settle(pending, None)?;
                    return Ok(None);
                }
            },
        };
        // La copia vuelve a como está en el servidor
        let latest = self.latest(id).await?;
        self.outbox.settle(pending, None)?;
        self.keep_latest(owner, id, latest.as_ref())?;
        let title = latest.as_ref().and_then(|recipe| recipe["title"].as_str()).unwrap_or_default().to_owned();
        // Si ya no existe no hay nada que contar: se ve que no está
        Ok(latest.map(|_| Refused { title, error: refusal }))
    }

    /// Manda lo que se ha escrito de una receta y devuelve cómo queda en el servidor.
    async fn send_content(&self, id: &str, change: &Change) -> Result<Value> {
        let (Change::Create(draft) | Change::Update(draft)) = change else {
            return Err(Error::Data("nothing was written".to_owned()));
        };
        let draft = self.read_lines(draft.clone()).await?;
        let mut body = draft.body.clone();
        if matches!(change, Change::Create(_)) {
            (body.id, body.version) = (Some(id.to_owned()), None);
            match self.api.create_recipe(&body).await {
                // Ya se había creado y la respuesta no llegó: es un cambio en lo que se creó
                Err(e) if e.is_conflict() => body.version = Some(1),
                other => return other,
            }
        }
        body.id = None;
        match self.api.update_recipe(id, &body).await {
            Err(e) if e.is_conflict() => {
                let latest = self.api.recipe(id).await?;
                // Ya se había guardado y la respuesta no llegó
                if draft.is_in(&latest) { Ok(latest) } else { Err(e) }
            }
            other => other,
        }
    }

    async fn send_over(&self, id: &str, draft: Draft) -> Result<Value> {
        let draft = self.read_lines(draft).await?;
        let latest = self.api.recipe(id).await?;
        self.api.update_recipe(id, &draft.over(&latest).body).await
    }

    /// Entiende las líneas de ingredientes que se escribieron sin conexión. Las que la API no quiera leer
    /// se mandan tal cual.
    async fn read_lines(&self, mut draft: Draft) -> Result<Draft> {
        for index in std::mem::take(&mut draft.unread) {
            let Some(line) = draft.body.ingredients.get_mut(index) else { continue };
            match self.api.read_ingredients(&line.text).await {
                Ok(list) => {
                    if let Some(read) = list.ingredients.into_iter().next() {
                        (line.quantity, line.unit_id, line.ingredient_id) =
                            (read.quantity, read.unit_id, read.ingredient_id);
                    }
                }
                Err(e) if !is_refusal(&e) => return Err(e),
                Err(e) => tracing::info!("an ingredient could not be read: {e}"),
            }
        }
        Ok(draft)
    }

    /// Una receta como está ahora en el servidor, o `None` si no está.
    async fn latest(&self, id: &str) -> Result<Option<Value>> {
        match self.api.recipe(id).await {
            Err(e) if is_gone(&e) => Ok(None),
            other => other.map(Some),
        }
    }

    /// Guarda lo que la API contesta al apuntar algo de la cuenta: solo eso y la media, que es lo que
    /// puede haber cambiado. Lo demás de la receta puede estar a medio mandar.
    fn save_personal(&self, owner: &str, id: &str, answer: &Value) -> Result<()> {
        let Some(mut recipe) = self.store.value(id)? else { return Ok(()) };
        for field in ["personal", "average_rating", "ratings_count"] {
            recipe[field] = answer[field].clone();
        }
        for pending in self.outbox.of(owner, id)? {
            if let Change::Personal(change) = pending.change {
                change.apply(&mut recipe);
            }
        }
        self.store.save_recipe(&recipe)
    }

    /// Recibe lo que haya cambiado en el servidor, o una parte: hay que repetirlo mientras haya más.
    pub async fn pull(&self) -> Result<Pulled> {
        let _turn = self.turn.lock().await;
        let owner = self.known_owner().await?;
        let cursor = self.store.progress()?.cursor;
        let changes = match self.api.changes(cursor.as_deref()).await {
            Err(e) if e.status() == Some(410) && cursor.is_some() => {
                self.store.start_over()?;
                return Ok(Pulled { changed: false, more: true });
            }
            other => other?,
        };
        let changed = {
            let _copy = self.copy();
            let pending = self.outbox.all(&owner)?;
            let mut batch = Batch { cursor: &changes.cursor, last: !changes.has_more, ..Batch::default() };
            for recipe in &changes.recipes {
                let id = id_of(recipe)?;
                let of_it = pending.iter().filter(|pending| pending.recipe_id == id).map(|pending| &pending.change);
                match self.with_pending(&owner, id, recipe, of_it)? {
                    Some(recipe) => batch.recipes.push(recipe),
                    None => batch.deleted.push(id),
                }
            }
            for id in &changes.deleted {
                // Lo que se ha escrito de ella no se pierde: al mandarlo se preguntará qué hacer
                if self.outbox.content(&owner, id)?.is_none() {
                    self.outbox.forget(&owner, id)?;
                    batch.deleted.push(id);
                }
            }
            let written = pending.iter().filter(|pending| is_written(&pending.change));
            batch.local = written.map(|pending| pending.recipe_id.as_str()).collect();
            self.store.save_changes(&batch)?
        };
        if !changes.has_more {
            self.show_waiting()?;
        }
        Ok(Pulled { changed, more: changes.has_more })
    }

    // ---- Lo que hace falta al escribir -----------------------------------------------------------

    /// Sube una foto con el identificador que ha elegido la aplicación. Falta ponerla en una receta.
    pub async fn upload_photo(&self, id: &str, name: &str, mime: &str, bytes: &[u8]) -> Result<Photo> {
        let uploaded = self.api.upload_image(id, name, mime, bytes).await?;
        Ok(Photo::deserialize(&uploaded)?)
    }

    /// Lo que la API entiende de una lista de ingredientes escrita a mano. No guarda nada.
    pub async fn read_ingredients(&self, text: &str) -> Result<IngredientList> {
        self.api.read_ingredients(text).await
    }

    pub fn sources(&self) -> Result<Vec<Source>> {
        Ok(self.store.document(SOURCES)?.unwrap_or_default())
    }

    /// Añade una fuente al catálogo y la devuelve.
    pub async fn add_source(&self, body: &SourceBody) -> Result<Source> {
        let added = self.api.create_entry(SOURCES, body).await?;
        let source = Source::deserialize(&added)?;
        let mut sources: Vec<Value> = self.store.document(SOURCES)?.unwrap_or_default();
        sources.push(added);
        // Sin su `ETag`: la lista ya no es la que dio el servidor
        self.store.save_document(SOURCES, &Value::Array(sources), None)?;
        Ok(source)
    }

    // ---- Catálogos -----------------------------------------------------------------------------

    /// Las categorías, con las recetas que hay ahora de cada una: el recuento del servidor es de cuando
    /// se pidieron.
    pub fn categories(&self) -> Result<Vec<Category>> {
        let mut categories: Vec<Category> = self.store.document(CATEGORIES)?.unwrap_or_default();
        if self.store.progress()?.complete {
            let (counts, _) = self.store.counts()?;
            for category in &mut categories {
                category.recipes_count = Some(counts.get(&category.slug).copied().unwrap_or(0));
            }
        }
        Ok(categories)
    }

    pub fn tags(&self) -> Result<Vec<Tag>> {
        let mut tags: Vec<Tag> = self.store.document(TAGS)?.unwrap_or_default();
        if self.store.progress()?.complete {
            let (_, counts) = self.store.counts()?;
            for tag in &mut tags {
                tag.recipes_count = Some(counts.get(&tag.slug).copied().unwrap_or(0));
            }
        }
        Ok(tags)
    }

    // ---- Gestionar los catálogos: solo quien administra, salvo añadir una etiqueta -----------------

    /// Añade una categoría al final de la lista.
    pub async fn add_category(&self, name: &str, icon: Option<&str>) -> Result<()> {
        let last = self.categories()?.iter().map(|category| category.position).max().unwrap_or(0);
        let new = CategoryChange {
            name: Some(name.trim().to_owned()),
            icon: Some(icon.map(str::to_owned)),
            position: Some(last + 1),
        };
        self.api.create_entry(CATEGORIES, &new).await?;
        self.refresh_catalogs().await.map(drop)
    }

    pub async fn change_category(&self, id: &str, change: &CategoryChange) -> Result<()> {
        self.api.update_entry(CATEGORIES, id, change).await?;
        self.refresh_catalogs().await.map(drop)
    }

    /// Lleva una categoría a otro sitio de la lista. Solo se envían las que cambian de número.
    pub async fn move_category(&self, id: &str, to: usize) -> Result<()> {
        let mut order = self.categories()?;
        let Some(from) = order.iter().position(|category| category.id == id) else { return Ok(()) };
        if to >= order.len() || to == from {
            return Ok(());
        }
        let moved = order.remove(from);
        order.insert(to, moved);
        let mut result = Ok(());
        for (category, position) in order.iter().zip(1..) {
            if category.position != position {
                let change = CategoryChange { position: Some(position), ..CategoryChange::default() };
                result = self.api.update_entry(CATEGORIES, &category.id, &change).await.map(drop);
                if result.is_err() {
                    break;
                }
            }
        }
        // Aunque falle a medias, lo que se ve es lo que ha quedado en el servidor
        let refreshed = self.refresh_catalogs().await.map(drop);
        result.and(refreshed)
    }

    pub async fn delete_category(&self, id: &str) -> Result<()> {
        self.api.delete_entry(CATEGORIES, id).await?;
        self.refresh_catalogs().await.map(drop)
    }

    pub async fn add_tag(&self, name: &str) -> Result<()> {
        self.api.create_entry(TAGS, &TagChange { name: name.trim().to_owned() }).await?;
        self.refresh_catalogs().await.map(drop)
    }

    pub async fn rename_tag(&self, id: &str, name: &str) -> Result<()> {
        self.api.update_entry(TAGS, id, &TagChange { name: name.trim().to_owned() }).await?;
        self.refresh_catalogs().await.map(drop)
    }

    pub async fn delete_tag(&self, id: &str) -> Result<()> {
        self.api.delete_entry(TAGS, id).await?;
        self.refresh_catalogs().await.map(drop)
    }

    /// Vuelve a pedir los catálogos. Dice si ha cambiado algo.
    pub async fn refresh_catalogs(&self) -> Result<bool> {
        let (categories, tags, sources, units) = tokio::join!(
            self.refresh_catalog::<Category>(CATEGORIES),
            self.refresh_catalog::<Tag>(TAGS),
            self.refresh_catalog::<Source>(SOURCES),
            self.refresh_catalog::<Value>(UNITS),
        );
        Ok(categories? | tags? | sources? | units?)
    }

    async fn refresh_catalog<T: DeserializeOwned>(&self, name: &str) -> Result<bool> {
        let etag = self.store.document_etag(name)?;
        let Some(fresh) = self.api.catalog(name, etag.as_deref()).await? else { return Ok(false) };
        let mut body = fresh.body;
        self.keep_document::<Vec<T>>(name, &body["data"].take(), fresh.etag.as_deref())?;
        Ok(true)
    }

    pub fn account(&self) -> Result<Option<Account>> {
        self.store.document(ACCOUNT)
    }

    pub async fn refresh_account(&self) -> Result<()> {
        let account = self.api.account().await?;
        self.keep_document::<Account>(ACCOUNT, &account, None)
    }

    /// Guarda un documento si se entiende: lo que hubiera es mejor que algo que no se puede leer.
    fn keep_document<T: DeserializeOwned>(&self, name: &str, data: &Value, etag: Option<&str>) -> Result<()> {
        T::deserialize(data).map_err(Error::from)?;
        self.store.save_document(name, data, etag)
    }

    /// La ficha de una receta en PDF. Hace falta conexión: la compone el servidor.
    pub async fn sheet(&self, id: &str, factor: f64) -> Result<Vec<u8>> {
        self.api.sheet(id, factor).await
    }

    pub async fn photo(&self, url: &str) -> Result<Vec<u8>> {
        self.api.photo(url).await
    }

    /// Cierra la sesión en el servidor. La copia se borra aparte, con [`Library::clear`].
    pub async fn sign_out(&self) -> Result<()> {
        self.api.sign_out().await
    }

    /// Vacía la copia. Lo que no se ha llegado a mandar se queda: si vuelve a entrar la misma cuenta, se
    /// mandará.
    pub fn clear(&self) -> Result<()> {
        let _copy = self.copy();
        self.store.clear()
    }

    /// Descarta también lo que no se ha mandado.
    pub fn discard_waiting(&self) -> Result<()> {
        self.outbox.clear(&self.owner()?)
    }
}

/// Cómo queda una receta con lo que hay pendiente de ella; `None` si está borrada. `recipe` es nulo si el
/// servidor aún no la tiene.
fn compose<'a>(
    recipe: Value,
    id: &str,
    pending: impl IntoIterator<Item = &'a Change>,
    catalogs: &Catalogs,
) -> Option<Value> {
    let recipe = Some(recipe).filter(|recipe| !recipe.is_null());
    pending.into_iter().fold(recipe, |recipe, change| change.apply(recipe, id, catalogs))
}

/// Si es lo que se ha escrito de una receta, que es lo que nunca se descarta sin preguntar.
fn is_written(change: &Change) -> bool {
    matches!(change, Change::Create(_) | Change::Update(_))
}

fn id_of(recipe: &Value) -> Result<&str> {
    recipe["id"].as_str().ok_or_else(|| Error::Data("a recipe without identifier".to_owned()))
}

fn version_of(recipe: &Value) -> Option<u32> {
    recipe["version"].as_u64().and_then(|version| u32::try_from(version).ok())
}

/// La API ha entendido lo que se le manda y no lo quiere: repetirlo no serviría de nada. Lo demás es que
/// no ha llegado, o que quien contesta es otro (la página de una wifi con registro).
fn is_refusal(error: &Error) -> bool {
    matches!(error, Error::Api(_)) && !error.is_passing()
}

/// Ya no existe en el servidor.
fn is_gone(error: &Error) -> bool {
    matches!(error.status(), Some(404 | 410))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::auth::Session;
    use crate::changes::tests::draft;
    use crate::store::tests::{ids, recipe};
    use crate::testing::{Memory, Server, stored};

    fn library(server: &Server) -> Library {
        let stored = stored(&server.address, 900);
        let session = Session::new(reqwest::Client::new(), Arc::new(Memory::default()), stored.clone());
        let api = Api::new(reqwest::Client::new(), stored.server, session);
        let store = Store::in_memory().unwrap();
        store.save_document(ACCOUNT, &json!({ "id": "yo", "name": "Ana", "email": "ana@example.org" }), None).unwrap();
        Library::new(Arc::new(api), Arc::new(store), Outbox::in_memory().unwrap())
    }

    /// Una biblioteca que ya tiene estas recetas.
    fn library_with(server: &Server, recipes: &[&str]) -> Library {
        let library = library(server);
        let recipes = recipes.iter().map(|id| recipe(id)).collect();
        library.store.save_changes(&Batch { recipes, cursor: "uno", last: true, ..Batch::default() }).unwrap();
        library
    }

    fn data(value: &Value) -> (u16, String) {
        (200, json!({ "data": value }).to_string())
    }

    fn problem(status: u16) -> (u16, String) {
        (status, json!({ "code": "x", "detail": "No puede ser." }).to_string())
    }

    fn changes(recipes: &[Value], deleted: &[&str], cursor: &str, more: bool) -> (u16, String) {
        data(&json!({ "recipes": recipes, "deleted": deleted, "cursor": cursor, "has_more": more }))
    }

    /// El servidor contesta esto, por orden, y después nada.
    async fn answers(list: Vec<(u16, String)>) -> Server {
        Server::start(move |n| list.get(n - 1).cloned().unwrap_or((503, String::new()))).await
    }

    /// Lo que se ha pedido: el método y la dirección.
    fn asked(server: &Server) -> Vec<String> {
        let line = |request: &String| request.split(" HTTP/").next().unwrap().replace("/api/v1/", "");
        server.requests().iter().map(line).collect()
    }

    fn sent(server: &Server, index: usize) -> Value {
        serde_json::from_str(server.requests()[index].rsplit("\r\n\r\n").next().unwrap()).unwrap()
    }

    fn all(library: &Library) -> Vec<String> {
        ids(&library.list(&RecipeQuery::default()).unwrap()).into_iter().map(str::to_owned).collect()
    }

    fn title(library: &Library, id: &str) -> Option<String> {
        library.recipe(id).unwrap().map(|recipe| recipe.summary.title)
    }

    /// La receta «a» como quedaría en el servidor con ese título.
    fn saved(id: &str, title: &str, version: u32) -> Value {
        let mut recipe = Change::Update(draft(title, None)).apply(Some(recipe(id)), id, &Catalogs::default()).unwrap();
        recipe["category"] = json!({ "id": "c", "name": "Pan", "slug": "pan" });
        recipe["version"] = json!(version);
        recipe
    }

    const RATED: PersonalChange = PersonalChange::Rating(Some(5));

    #[tokio::test]
    async fn receives_everything_once_and_then_only_the_changes() {
        let server = answers(vec![
            changes(&[recipe("a"), recipe("b")], &[], "uno", true),
            changes(&[recipe("c")], &[], "dos", false),
            changes(&[], &[], "dos", false),
            changes(&[saved("a", "Otra", 2)], &["b"], "tres", false),
        ])
        .await;
        let library = library(&server);
        assert_eq!(library.pull().await.unwrap(), Pulled { changed: true, more: true });
        assert_eq!(library.pull().await.unwrap(), Pulled { changed: true, more: false });
        assert_eq!(library.pull().await.unwrap(), Pulled { changed: false, more: false });
        assert_eq!(library.pull().await.unwrap(), Pulled { changed: true, more: false });
        assert_eq!(asked(&server), ["GET sync", "GET sync?cursor=uno", "GET sync?cursor=dos", "GET sync?cursor=dos"]);
        assert_eq!((all(&library), title(&library, "a").as_deref()), (vec!["a".into(), "c".into()], Some("Otra")));
        assert!(library.pull().await.unwrap_err().is_passing());
    }

    #[tokio::test]
    async fn starts_over_if_the_server_no_longer_knows_where_it_was() {
        let server = answers(vec![problem(410), changes(&[recipe("b")], &[], "otro", false)]).await;
        let library = library_with(&server, &["a", "b"]);
        assert_eq!(library.pull().await.unwrap(), Pulled { changed: false, more: true });
        // Mientras llegan de nuevo, no se deja de ver nada
        assert_eq!(all(&library), ["a", "b"]);
        assert!(!library.pull().await.unwrap().more);
        assert_eq!(asked(&server), ["GET sync?cursor=uno", "GET sync"]);
        assert_eq!(all(&library), ["b"]);
    }

    #[tokio::test]
    async fn asks_whose_it_is_before_anything_else() {
        let account = json!({ "id": "yo", "name": "Ana", "email": "ana@example.org" });
        let server = answers(vec![data(&account), changes(&[recipe("a")], &[], "uno", false)]).await;
        let library = library(&server);
        library.store.clear().unwrap();
        assert!(library.annotate("a", RATED).is_err());
        library.pull().await.unwrap();
        assert_eq!(asked(&server), ["GET me", "GET sync"]);
        library.annotate("a", RATED).unwrap();
        assert_eq!(library.waiting().unwrap().changes, 1);
    }

    #[tokio::test]
    async fn what_was_left_goes_out_as_soon_as_one_signs_in_again() {
        let account = json!({ "id": "yo", "name": "Ana", "email": "ana@example.org" });
        let server = answers(vec![data(&account), data(&json!({ "personal": {} }))]).await;
        let library = library_with(&server, &["a"]);
        library.annotate("a", RATED).unwrap();
        library.clear().unwrap();
        // Aún no se sabe quién ha entrado: se pregunta antes de dar por hecho que no hay nada
        assert!(library.push().await.unwrap().changed);
        assert_eq!(asked(&server), ["GET me", "PATCH recipes/a/personal"]);
    }

    #[tokio::test]
    async fn what_is_noted_without_a_connection_is_sent_later() {
        let mut rated = recipe("a");
        (rated["average_rating"], rated["ratings_count"]) = (json!(4.5), json!(2));
        rated["personal"]["rating"] = json!(5);
        let server = answers(vec![(503, String::new()), data(&rated), problem(422), data(&recipe("a"))]).await;
        let library = library_with(&server, &["a"]);
        let recipe = || library.recipe("a").unwrap().unwrap().summary;
        library.annotate("a", RATED).unwrap();
        library.annotate("a", PersonalChange::Favorite(true)).unwrap();
        assert!((recipe().personal.rating, recipe().personal.is_favorite) == (Some(5), true));
        assert_eq!(all(&library).len(), 1);
        let pushed = library.push().await.unwrap();
        assert!(!pushed.changed && pushed.stopped.is_some_and(|e| e.is_passing()));
        assert_eq!(library.waiting().unwrap().changes, 2);
        // Al volver: la valoración entra y trae la media; la favorita no la acepta y se deshace
        let pushed = library.push().await.unwrap();
        assert!(pushed.changed && pushed.stopped.is_none());
        assert_eq!((pushed.refused[0].title.as_str(), pushed.refused[0].error.status()), ("Receta a", Some(422)));
        assert_eq!(library.waiting().unwrap(), Waiting::default());
        assert!(!recipe().personal.is_favorite);
        assert_eq!(
            asked(&server),
            ["PATCH recipes/a/personal", "PATCH recipes/a/personal", "PATCH recipes/a/personal", "GET recipes/a"]
        );
        assert_eq!((sent(&server, 1), sent(&server, 2)), (json!({ "rating": 5 }), json!({ "is_favorite": true })));
    }

    #[tokio::test]
    async fn what_is_pending_stays_on_top_of_what_arrives() {
        let server = answers(vec![changes(&[saved("a", "La de otra persona", 2)], &["b"], "dos", false)]).await;
        let library = library_with(&server, &["a", "b"]);
        library.annotate("a", RATED).unwrap();
        for id in ["a", "b"] {
            let change = Change::Update(draft("La mía", Some(1)));
            assert_eq!(library.save_recipe(id, change, false).await.unwrap(), Saved::Waiting);
        }
        library.pull().await.unwrap();
        let recipe = library.recipe("a").unwrap().unwrap().summary;
        assert_eq!((recipe.title.as_str(), recipe.version, recipe.personal.rating), ("La mía", 2, Some(5)));
        // Alguien ha borrado la otra, pero lo que se escribió en ella no se pierde
        assert_eq!(title(&library, "b").as_deref(), Some("La mía"));
        assert_eq!(library.waiting().unwrap().changes, 3);
    }

    #[tokio::test]
    async fn creates_without_a_connection_and_sends_it_only_once() {
        let line = json!({ "servings": null, "notes": [], "ingredients": [
            { "section": null, "text": "2 tazas de harina", "quantity": 2.0, "unit_id": "u", "ingredient_id": "h" }] });
        // La crea, pero la respuesta se pierde; al repetirlo dice que ya existe y que ya no es la misma
        let server = answers(vec![
            data(&line),
            (502, String::new()),
            data(&line),
            problem(409),
            problem(409),
            data(&saved("n", "Pan", 1)),
        ])
        .await;
        let library = library_with(&server, &["a"]);
        library.save_recipe("n", Change::Create(draft("Pan", None)), false).await.unwrap();
        library.annotate("n", RATED).unwrap();
        assert_eq!(all(&library), ["n", "a"]);
        assert!(library.push().await.unwrap().stopped.is_some());
        let pushed = library.push().await.unwrap();
        assert_eq!(
            asked(&server)[..6],
            [
                "POST ingredients/parse",
                "POST recipes",
                "POST ingredients/parse",
                "POST recipes",
                "PATCH recipes/n",
                "GET recipes/n"
            ]
        );
        // Con la línea ya entendida, su identificador y, al repetirlo, sobre lo que se creó
        let body = sent(&server, 1);
        assert_eq!((&body["id"], &body["ingredients"][0]["quantity"]), (&json!("n"), &json!(2.0)));
        assert_eq!(body["ingredients"][0]["id"].as_str().map(str::len), Some(36));
        assert_eq!(sent(&server, 4)["version"], json!(1));
        // Era la misma: no hay nada que preguntar, y lo siguiente que se manda es la valoración
        assert!(pushed.changed && library.waiting().unwrap().troubles.is_empty());
        assert_eq!(asked(&server)[6], "PATCH recipes/n/personal");
        assert_eq!(library.recipe("n").unwrap().unwrap().summary.personal.rating, Some(5));
    }

    #[tokio::test]
    async fn saves_directly_when_it_can() {
        let server = answers(vec![
            data(&saved("a", "Uno", 2)),
            problem(422),
            problem(409),
            data(&saved("a", "La de otra persona", 3)),
            data(&saved("a", "La de otra persona", 3)),
            data(&saved("a", "Dos", 4)),
        ])
        .await;
        let library = library_with(&server, &["a"]);
        let ready = |title: &str, version| Draft { unread: Vec::new(), ..draft(title, Some(version)) };
        let save = |title: &str, version| library.save_recipe("a", Change::Update(ready(title, version)), true);
        assert_eq!(save("Uno", 1).await.unwrap(), Saved::Sent);
        assert_eq!(sent(&server, 0)["version"], json!(1));
        // Lo que el servidor no acepta se le dice a quien la está escribiendo, y no cambia nada
        assert_eq!(save("Dos", 2).await.unwrap_err().status(), Some(422));
        assert!(save("Dos", 2).await.unwrap_err().is_conflict());
        assert_eq!((title(&library, "a").as_deref(), library.waiting().unwrap().changes), (Some("Uno"), 0));
        library.save_over("a", ready("Dos", 2)).await.unwrap();
        assert_eq!((title(&library, "a").as_deref(), &sent(&server, 5)["version"]), (Some("Dos"), &json!(3)));
        // Si justo se corta, queda para luego
        assert_eq!(save("Tres", 4).await.unwrap(), Saved::Waiting);
        assert_eq!((title(&library, "a").as_deref(), library.waiting().unwrap().changes), (Some("Tres"), 1));
        assert_eq!(save("Cuatro", 4).await.unwrap(), Saved::Next);
        assert_eq!((title(&library, "a").as_deref(), library.waiting().unwrap().changes), (Some("Cuatro"), 1));
    }

    /// Una biblioteca en la que otra persona ha cambiado «a» y no se ha podido mandar lo escrito aquí.
    async fn troubled(rest: Vec<(u16, String)>) -> (Server, Library) {
        let mut list = vec![problem(409), data(&saved("a", "La de otra persona", 3))];
        list.extend(rest);
        let server = answers(list).await;
        let library = library_with(&server, &["a"]);
        let mine = Draft { unread: Vec::new(), ..draft("La mía", Some(1)) };
        library.save_recipe("a", Change::Update(mine), false).await.unwrap();
        assert!(library.push().await.unwrap().stopped.is_none());
        let waiting = library.waiting().unwrap();
        assert_eq!((waiting.changes, waiting.troubles[0].trouble.reason), (0, Reason::Changed));
        assert_eq!((waiting.troubles[0].title.as_str(), title(&library, "a").as_deref()), ("La mía", Some("La mía")));
        // Y no se repite solo
        library.push().await.unwrap();
        assert_eq!(server.requests().len(), 2);
        (server, library)
    }

    #[tokio::test]
    async fn a_conflict_can_be_solved_with_mine_with_theirs_or_with_both() {
        let theirs = || data(&saved("a", "La de otra persona", 3));
        let (server, library) = troubled(vec![theirs(), data(&saved("a", "La mía", 4))]).await;
        library.resolve("a", Choice::Mine).await.unwrap();
        assert_eq!(sent(&server, 3)["version"], json!(3));
        assert_eq!((library.waiting().unwrap(), title(&library, "a").as_deref()), (Waiting::default(), Some("La mía")));

        let (_server, library) = troubled(vec![theirs()]).await;
        library.resolve("a", Choice::Theirs).await.unwrap();
        assert_eq!(library.waiting().unwrap(), Waiting::default());
        assert_eq!(title(&library, "a").as_deref(), Some("La de otra persona"));

        let (_server, library) = troubled(vec![theirs()]).await;
        library.resolve("a", Choice::Both("La mía (2)".into())).await.unwrap();
        assert_eq!(title(&library, "a").as_deref(), Some("La de otra persona"));
        let waiting = library.waiting().unwrap();
        assert!(waiting.changes == 1 && waiting.troubles.is_empty() && all(&library).len() == 2);

        // Sin conexión no se decide nada
        let (_server, library) = troubled(vec![]).await;
        for choice in [Choice::Mine, Choice::Theirs, Choice::Both("Otra".into())] {
            assert!(library.resolve("a", choice).await.unwrap_err().is_passing());
        }
        assert_eq!((library.waiting().unwrap().troubles.len(), all(&library).len()), (1, 1));
    }

    #[tokio::test]
    async fn what_was_written_in_a_deleted_recipe_is_kept_until_it_is_decided() {
        let server = answers(vec![problem(404), problem(404), problem(404), problem(404)]).await;
        let library = library_with(&server, &["a"]);
        library.annotate("a", RATED).unwrap();
        let mine = Draft { unread: Vec::new(), ..draft("La mía", Some(1)) };
        library.save_recipe("a", Change::Update(mine), false).await.unwrap();
        // La valoración no tiene dónde ir; lo escrito espera una respuesta
        assert!(library.push().await.unwrap().refused.is_empty());
        let waiting = library.waiting().unwrap();
        assert_eq!((waiting.changes, waiting.troubles[0].trouble.reason), (0, Reason::Gone));
        library.resolve("a", Choice::Both("La mía".into())).await.unwrap();
        assert!(library.recipe("a").unwrap().is_none());
        assert_eq!((all(&library).len(), library.waiting().unwrap().changes), (1, 1));
    }

    #[tokio::test]
    async fn deletes_and_restores_with_or_without_a_connection() {
        let server = answers(vec![
            changes(&[saved("a", "Cambiada", 2)], &[], "dos", false),
            (204, String::new()),
            data(&saved("a", "Cambiada", 2)),
            problem(410),
            problem(403),
            data(&recipe("b")),
        ])
        .await;
        let library = library_with(&server, &["a", "b"]);
        library.annotate("a", RATED).unwrap();
        library.delete_recipe("a").unwrap();
        assert_eq!((all(&library), library.waiting().unwrap().changes), (vec!["b".into()], 1));
        // Aunque llegue de nuevo, sigue borrada; al deshacerlo vuelve como está ahora, con lo pendiente
        library.pull().await.unwrap();
        assert_eq!(all(&library), ["b"]);
        library.restore_recipe("a").await.unwrap();
        assert_eq!(server.requests().len(), 1);
        let back = library.recipe("a").unwrap().unwrap().summary;
        assert_eq!((back.title.as_str(), back.personal.rating), ("Cambiada", Some(5)));
        assert_eq!(library.waiting().unwrap().changes, 1);
        library.outbox.clear("yo").unwrap();
        // Ya mandado, se recupera en el servidor
        library.delete_recipe("a").unwrap();
        library.push().await.unwrap();
        library.restore_recipe("a").await.unwrap();
        assert_eq!(asked(&server)[1..], ["DELETE recipes/a", "POST recipes/a/restore"]);
        assert_eq!(all(&library), ["a", "b"]);
        // Si ya la había borrado otra persona, eso era lo que se quería; si no se puede, vuelve
        library.delete_recipe("a").unwrap();
        library.delete_recipe("b").unwrap();
        let pushed = library.push().await.unwrap();
        assert_eq!((pushed.refused.len(), pushed.refused[0].title.as_str()), (1, "Receta b"));
        assert_eq!((all(&library), library.waiting().unwrap()), (vec!["b".into()], Waiting::default()));
    }

    #[tokio::test]
    async fn an_answer_that_is_not_from_the_api_keeps_everything_waiting() {
        // La página de una wifi con registro
        let server = answers(vec![(200, "<html>".into())]).await;
        let library = library_with(&server, &["a"]);
        let mine = Draft { unread: Vec::new(), ..draft("La mía", Some(1)) };
        library.save_recipe("a", Change::Update(mine), false).await.unwrap();
        assert!(library.push().await.unwrap().stopped.is_some());
        assert_eq!((library.waiting().unwrap().changes, title(&library, "a").as_deref()), (1, Some("La mía")));
    }

    #[tokio::test]
    async fn what_was_not_sent_survives_signing_out_and_an_emptied_copy() {
        let server = answers(vec![]).await;
        let library = library_with(&server, &["a"]);
        let account = library.store.document::<Value>(ACCOUNT).unwrap().unwrap();
        library.save_recipe("n", Change::Create(draft("Pan", None)), false).await.unwrap();
        library.annotate("a", RATED).unwrap();
        library.clear().unwrap();
        assert!(all(&library).is_empty() && library.waiting().unwrap() == Waiting::default());
        // Con otra cuenta no se ve ni se manda; con la misma, sí
        library.store.save_document(ACCOUNT, &json!({ "id": "otra", "name": "Eva", "email": "e" }), None).unwrap();
        library.show_waiting().unwrap();
        assert!(library.push().await.unwrap().stopped.is_none() && all(&library).is_empty());
        library.store.save_document(ACCOUNT, &account, None).unwrap();
        library.show_waiting().unwrap();
        assert_eq!((all(&library), library.waiting().unwrap().changes), (vec!["n".into()], 2));
        library.discard_waiting().unwrap();
        assert_eq!(library.waiting().unwrap(), Waiting::default());
    }

    #[tokio::test]
    async fn what_was_sent_while_editing_is_not_a_conflict() {
        let server =
            answers(vec![data(&saved("n", "Uno", 1)), data(&saved("n", "Dos", 2)), data(&saved("n", "Tres", 3))]).await;
        let library = library_with(&server, &[]);
        let ready = |title: &str, version| Draft { unread: Vec::new(), ..draft(title, version) };
        library.save_recipe("n", Change::Create(ready("Uno", None)), false).await.unwrap();
        // El editor se abre con la que solo está aquí, y mientras tanto vuelve la conexión
        let version = library.recipe("n").unwrap().unwrap().summary.version;
        library.push().await.unwrap();
        library.save_recipe("n", Change::Update(ready("Dos", Some(version))), true).await.unwrap();
        assert_eq!((version, sent(&server, 1)["version"].clone()), (0, json!(1)));
        library.save_recipe("n", Change::Update(ready("Tres", Some(2))), true).await.unwrap();
        assert_eq!(sent(&server, 2)["version"], json!(2));
    }

    #[tokio::test]
    async fn neither_is_it_if_there_is_no_connection_by_the_time_it_is_saved() {
        let server = answers(vec![data(&saved("n", "Uno", 1))]).await;
        let library = library_with(&server, &[]);
        let created = Draft { unread: Vec::new(), ..draft("Uno", None) };
        library.save_recipe("n", Change::Create(created), false).await.unwrap();
        library.push().await.unwrap();
        library.save_recipe("n", Change::Update(draft("Dos", Some(0))), false).await.unwrap();
        let Some(Pending { change: Change::Update(waiting), .. }) = library.outbox.content("yo", "n").unwrap() else {
            panic!("nothing is waiting")
        };
        assert_eq!(waiting.body.version, Some(1));
    }

    #[tokio::test]
    async fn who_saves_does_not_wait_forever() {
        let server = answers(vec![]).await;
        let library = Library { patience: Duration::from_millis(30), ..library_with(&server, &["a"]) };
        // Otra petición que no acaba de contestar
        let turn = library.turn.lock().await;
        let saved = library.save_recipe("a", Change::Update(draft("Uno", Some(1))), true).await;
        assert_eq!((saved.unwrap(), library.waiting().unwrap().changes), (Saved::Waiting, 1));
        assert_eq!(title(&library, "a").as_deref(), Some("Uno"));
        drop(turn);
        assert!(server.requests().is_empty());
    }

    #[tokio::test]
    async fn counts_the_recipes_it_has() {
        let server = answers(vec![]).await;
        let library = library(&server);
        let catalog =
            json!([{ "id": "c", "name": "Pan", "slug": "pan", "icon": null, "position": 1, "recipes_count": 9 }]);
        library.store.save_document(CATEGORIES, &catalog, None).unwrap();
        let count = || library.categories().unwrap()[0].recipes_count;
        // Hasta tenerlas todas, vale lo que dijo el servidor
        assert_eq!(count(), Some(9));
        library.store.save_changes(&Batch { cursor: "uno", last: true, ..Batch::default() }).unwrap();
        assert_eq!(count(), Some(0));
        library.save_recipe("n", Change::Create(draft("Pan", None)), false).await.unwrap();
        assert_eq!(count(), Some(1));
    }

    #[tokio::test]
    async fn reads_a_list_and_adds_a_source() {
        let list = json!({ "data": { "servings": 4, "notes": ["Para 4"], "ingredients": [
            { "section": null, "text": "2 huevos", "quantity": 2.0, "unit_id": null, "ingredient_id": "h" }] } });
        let source = json!({ "data": { "id": "s", "type": "person", "name": "Marina", "url": null } });
        let rejected = r#"{"code":"validation_failed","detail":"Mal.","errors":{"name":["Ya existe."]}}"#;
        let server = Server::start(move |n| match n {
            1 => (200, list.to_string()),
            2 => (201, source.to_string()),
            _ => (422, rejected.into()),
        })
        .await;
        let library = library(&server);
        let read = library.read_ingredients("2 huevos\nPara 4").await.unwrap();
        assert_eq!((read.servings, read.ingredients[0].ingredient_id.as_deref()), (Some(4), Some("h")));
        assert!(server.requests()[0].starts_with("POST /api/v1/ingredients/parse "));
        let new = crate::form::new_source("Marina");
        assert_eq!(library.add_source(&new).await.unwrap().id, "s");
        assert_eq!(library.sources().unwrap().len(), 1);
        let error = library.add_source(&new).await.unwrap_err();
        assert_eq!(error.field_errors()["name"], ["Ya existe."]);
        assert!(!error.is_conflict() && library.sources().unwrap().len() == 1);
    }

    fn category(id: &str, position: u32) -> Value {
        json!({ "id": id, "name": format!("Categoría {id}"), "slug": id, "icon": null, "position": position })
    }

    #[tokio::test]
    async fn moving_a_category_only_sends_the_ones_that_change() {
        let list = |ids: &[(&str, u32)]| {
            let all: Vec<Value> = ids.iter().map(|(id, position)| category(id, *position)).collect();
            json!({ "data": all }).to_string()
        };
        let after = list(&[("c", 1), ("a", 2), ("b", 3), ("d", 4)]);
        let server = Server::start(move |n| match n {
            1..=3 => (200, json!({ "data": category("x", 0) }).to_string()),
            4 => (200, after.clone()),
            _ => (200, json!({ "data": [] }).to_string()),
        })
        .await;
        let library = library(&server);
        let before: Value = serde_json::from_str(&list(&[("a", 1), ("b", 2), ("c", 3), ("d", 4)])).unwrap();
        library.store.save_document(CATEGORIES, &before["data"], None).unwrap();
        library.move_category("c", 0).await.unwrap();
        let requests = server.requests();
        let sent: Vec<&str> = requests[..3].iter().map(|request| request.split(' ').nth(1).unwrap()).collect();
        assert_eq!(sent, ["/api/v1/categories/c", "/api/v1/categories/a", "/api/v1/categories/b"]);
        assert!(requests[0].starts_with("PATCH ") && requests[0].ends_with(r#"{"position":1}"#), "{}", requests[0]);
        assert!(requests[2].ends_with(r#"{"position":3}"#));
        // Y después se vuelven a pedir los catálogos
        assert_eq!(requests.len(), 7);
        let order: Vec<String> = library.categories().unwrap().into_iter().map(|category| category.id).collect();
        assert_eq!(order, ["c", "a", "b", "d"]);
        // Dejarla donde está, o llevarla fuera de la lista, no pide nada
        library.move_category("c", 0).await.unwrap();
        library.move_category("c", 9).await.unwrap();
        library.move_category("z", 1).await.unwrap();
        assert_eq!(server.requests().len(), 7);
    }

    #[tokio::test]
    async fn manages_categories_and_tags() {
        let forbidden = r#"{"code":"forbidden","detail":"No puedes."}"#;
        let server = Server::start(move |n| match n {
            1 | 6 | 11 => (200, json!({ "data": category("n", 5) }).to_string()),
            16 => (204, String::new()),
            21 => (403, forbidden.into()),
            _ => (200, json!({ "data": [] }).to_string()),
        })
        .await;
        let library = library(&server);
        let known: Value = json!([category("a", 4)]);
        library.store.save_document(CATEGORIES, &known, None).unwrap();
        library.add_category(" Postres ", Some("dessert")).await.unwrap();
        let change = CategoryChange { icon: Some(None), ..CategoryChange::default() };
        library.change_category("n", &change).await.unwrap();
        library.rename_tag("t", " Horno ").await.unwrap();
        library.delete_tag("t").await.unwrap();
        let requests = server.requests();
        let body = |index: usize| requests[index].rsplit("\r\n\r\n").next().unwrap().to_owned();
        assert!(requests[0].starts_with("POST /api/v1/categories "));
        assert_eq!(body(0), r#"{"name":"Postres","icon":"dessert","position":5}"#);
        assert!(requests[5].starts_with("PATCH /api/v1/categories/n ") && body(5) == r#"{"icon":null}"#);
        assert!(requests[10].starts_with("PATCH /api/v1/tags/t ") && body(10) == r#"{"name":"Horno"}"#);
        assert!(requests[15].starts_with("DELETE /api/v1/tags/t "));
        // Quien no administra se entera, y no se vuelve a pedir nada
        let error = library.delete_category("a").await.unwrap_err();
        assert_eq!((error.status(), server.requests().len()), (Some(403), 21));
    }

    #[tokio::test]
    async fn uploads_a_photo_with_the_identifier_it_chose() {
        let photo = json!({ "data": { "id": "f1", "alt": null, "width": 800, "height": 600,
            "urls": { "small": "s", "medium": "m", "large": "l" } } });
        let rejected =
            r#"{"code":"validation_failed","detail":"No es una foto.","errors":{"file":["No es una foto."]}}"#;
        let server = Server::start(move |n| match n {
            // El token ha caducado: se renueva y la foto se manda otra vez, entera
            1 => (401, String::new()),
            2 => (200, r#"{"access_token":"nuevo","refresh_token":"otro","expires_in":900}"#.to_owned()),
            3 => (201, photo.to_string()),
            _ => (422, rejected.into()),
        })
        .await;
        let library = library(&server);
        let uploaded = library.upload_photo("f1", "pan.jpg", "image/jpeg", b"contenido").await.unwrap();
        assert_eq!((uploaded.id.as_str(), uploaded.width), ("f1", 800));
        let request = &server.requests()[2];
        assert!(request.starts_with("POST /api/v1/images ") && request.contains("Bearer nuevo"), "{request}");
        assert!(request.to_lowercase().contains("content-type: multipart/form-data; boundary="));
        assert!(request.contains("name=\"id\"\r\n\r\nf1\r\n"), "{request}");
        assert!(request.contains("name=\"file\"; filename=\"pan.jpg\"") && request.contains("\r\n\r\ncontenido\r\n"));
        assert!(request.to_lowercase().contains("content-type: image/jpeg"));
        let error = library.upload_photo("f2", "nota.txt", "text/plain", b"hola").await.unwrap_err();
        assert_eq!((error.status(), error.to_string().as_str()), (Some(422), "No es una foto."));
    }
}
