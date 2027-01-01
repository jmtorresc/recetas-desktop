//! La sesión abierta: une las recetas del núcleo con la interfaz y las pone de acuerdo con el servidor
//! (docs/sincronizacion.md). Avisa con sus señales a las vistas:
//!
//! - `recipe-changed`: se ha cambiado una receta desde aquí.
//! - `synced`: han llegado cambios del servidor, de cualquier receta o de los catálogos.
//! - `status-changed`: si hay conexión y qué falta por mandar.
//! - `refused`: el servidor no ha aceptado algo y se ha deshecho; lleva el texto que lo cuenta.

use std::cell::{Cell, OnceCell, RefCell};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use gettextrs::gettext;
use glib::subclass::Signal;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};
use recetas_core::api::{self, Api};
use recetas_core::auth::{Session, StoredSession};
use recetas_core::changes::{Change, Draft};
use recetas_core::library::{Choice, Library, Saved, Waiting};
use recetas_core::model::PersonalChange;
use recetas_core::outbox::Outbox;
use recetas_core::store::Store;
use recetas_core::{Error, Result};

use crate::i18n::{explain, fill, language};
use crate::keyring::Keyring;
use crate::kitchen::Kitchen;
use crate::runtime::{run, runtime};
use crate::watch::{text, watch};

/// Cada cuánto se mira si hay algo nuevo, con la ventana abierta.
const EVERY: Duration = Duration::from_mins(5);

/// Lo que se espera para volver a probar cuando no hay conexión. Se dobla cada vez, hasta [`EVERY`].
const RETRY: Duration = Duration::from_secs(30);

/// Al volver a la ventana, lo que tiene que haber pasado desde la última vez para mirar otra vez.
const RECENT: Duration = Duration::from_mins(1);

/// Al cambiar la red, lo que se espera a que termine de cambiar: avisa varias veces seguidas.
const SETTLE: Duration = Duration::from_secs(2);

/// Cómo está la copia respecto al servidor.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    /// Por qué no se ha podido hablar con el servidor la última vez, contado a la persona.
    pub offline: Option<String>,
    pub waiting: Waiting,
}

pub struct Inner {
    library: Arc<Library>,
    session: Arc<Session>,
    store: Arc<Store>,
    /// Se abre la primera vez que hace falta: buscando para GNOME, sin ventana, no hay nada que cocinar.
    kitchen: OnceCell<Kitchen>,
    server: String,
    account_url: String,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Client {
        pub inner: OnceCell<Inner>,
        pub status: RefCell<Status>,
        /// Si se está hablando con el servidor, y lo que se ha pedido mientras tanto: `true` si es todo.
        pub syncing: Cell<bool>,
        pub again: Cell<Option<bool>>,
        /// La última vez que se recibió todo.
        pub last: Cell<Option<Instant>>,
        /// Si se sincroniza sola, que es mientras haya ventana.
        pub running: Cell<bool>,
        pub failures: Cell<u32>,
        pub timer: RefCell<Option<glib::SourceId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Client {
        const NAME: &'static str = "RecetasClient";
        type Type = super::Client;
    }

    impl ObjectImpl for Client {
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| {
                let with_text = |name: &str| Signal::builder(name).param_types([String::static_type()]).build();
                let alone = |name: &str| Signal::builder(name).build();
                vec![with_text("recipe-changed"), with_text("refused"), alone("synced"), alone("status-changed")]
            })
        }

        fn dispose(&self) {
            self.obj().stop();
        }
    }
}

glib::wrapper! {
    pub struct Client(ObjectSubclass<imp::Client>);
}

/// Lo que se puede volver a pedir: la copia de las recetas y las fotos.
pub fn cache_dir() -> PathBuf {
    glib::user_cache_dir().join("recetas")
}

fn open_store() -> Result<Store> {
    Store::open(&cache_dir().join("library.db")).or_else(|e| {
        tracing::warn!("could not open the local copy, continuing without it: {e}");
        Store::in_memory()
    })
}

/// Lo que aún no tiene el servidor va con los datos y no en la caché, que se puede vaciar.
fn open_outbox() -> Result<Outbox> {
    Outbox::open(&glib::user_data_dir().join("recetas").join("pending.db")).or_else(|e| {
        tracing::error!("what is changed without a connection will not survive closing: {e}");
        Outbox::in_memory()
    })
}

impl Client {
    pub fn open(stored: StoredSession) -> Result<Client> {
        let http = api::http_client(language())?;
        let (server, account_url) = (stored.server.clone(), stored.config.account_url.clone());
        let session = Session::new(http.clone(), Arc::new(Keyring), stored);
        let api = Api::new(http, server.clone(), Arc::clone(&session));
        let store = Arc::new(open_store()?);
        let library = Arc::new(Library::new(Arc::new(api), Arc::clone(&store), open_outbox()?));
        let client: Client = glib::Object::new();
        let inner =
            Inner { library, session, store, kitchen: OnceCell::new(), server: server.to_string(), account_url };
        assert!(client.imp().inner.set(inner).is_ok(), "a client is only opened once");
        client.update_status();
        Ok(client)
    }

    fn inner(&self) -> &Inner {
        self.imp().inner.get().expect("clients are only created by Client::open")
    }

    /// Para leer la copia local, que responde al momento.
    pub fn library(&self) -> &Library {
        &self.inner().library
    }

    /// Lo que se está cocinando.
    pub fn kitchen(&self) -> &Kitchen {
        let inner = self.inner();
        inner.kitchen.get_or_init(|| Kitchen::open(Arc::clone(&inner.store)))
    }

    /// Para los temporizadores y lo que suene, si se había llegado a cocinar algo.
    pub fn close_kitchen(&self) {
        if let Some(kitchen) = self.inner().kitchen.get() {
            kitchen.close();
        }
    }

    pub fn server(&self) -> &str {
        &self.inner().server
    }

    /// Una página del servidor, en el mismo sitio que la de la cuenta: `/condiciones`.
    pub fn page_url(&self, path: &str) -> String {
        let account = self.account_url();
        format!("{}{path}", account.strip_suffix("/cuenta").unwrap_or(account))
    }

    /// La página del servidor donde se cambian el nombre, la contraseña y las sesiones.
    pub fn account_url(&self) -> &str {
        &self.inner().account_url
    }

    /// Pide algo a la API, en el hilo de la red.
    pub async fn request<T, F>(&self, work: impl FnOnce(Arc<Library>) -> F) -> Result<T>
    where
        T: Send + 'static,
        F: Future<Output = Result<T>> + Send + 'static,
    {
        run(work(Arc::clone(&self.inner().library))).await
    }

    // ---- Cambiar -------------------------------------------------------------------------------

    /// Apunta algo de la cuenta en una receta: si es favorita, su valoración, sus notas o un día que se
    /// cocinó. Se ve al momento en todas partes y se manda en cuanto se puede.
    pub fn annotate(&self, id: &str, change: PersonalChange) -> Result<()> {
        self.library().annotate(id, change)?;
        self.changed_here(id);
        Ok(())
    }

    pub fn set_favorite(&self, id: &str, favorite: bool) -> Result<()> {
        self.annotate(id, PersonalChange::Favorite(favorite))
    }

    /// Guarda una receta: en el servidor o, sin conexión, aquí hasta que la haya.
    pub async fn save_recipe(&self, id: &str, change: Change) -> Result<Saved> {
        let online = self.status().offline.is_none();
        let asked = id.to_owned();
        let saved = self.request(|library| async move { library.save_recipe(&asked, change, online).await }).await?;
        self.changed_here(id);
        Ok(saved)
    }

    /// Guarda una receta encima de lo que haya cambiado otra persona.
    pub async fn save_over(&self, id: &str, draft: Draft) -> Result<()> {
        let asked = id.to_owned();
        self.request(|library| async move { library.save_over(&asked, draft).await }).await?;
        self.changed_here(id);
        Ok(())
    }

    pub fn delete_recipe(&self, id: &str) -> Result<()> {
        self.library().delete_recipe(id)?;
        self.changed_here(id);
        Ok(())
    }

    pub async fn restore_recipe(&self, id: &str) -> Result<()> {
        let asked = id.to_owned();
        self.request(|library| async move { library.restore_recipe(&asked).await }).await?;
        self.changed_here(id);
        Ok(())
    }

    /// Decide qué se hace con lo que el servidor no quiso guardar.
    pub async fn resolve(&self, id: &str, choice: Choice) -> Result<()> {
        let asked = id.to_owned();
        self.request(|library| async move { library.resolve(&asked, choice).await }).await?;
        self.changed_here(id);
        Ok(())
    }

    /// Lo enseña y lo manda.
    fn changed_here(&self, id: &str) {
        self.emit_by_name::<()>("recipe-changed", &[&id]);
        self.update_status();
        self.sync(false);
    }

    /// Llama a `f` mientras exista `watcher`.
    pub fn connect_recipe_changed<W: IsA<glib::Object>>(&self, watcher: &W, f: impl Fn(&W, &str) + 'static) {
        watch(self, "recipe-changed", watcher, move |watcher, values| f(watcher, text(values)));
    }

    pub fn connect_synced<W: IsA<glib::Object>>(&self, watcher: &W, f: impl Fn(&W) + 'static) {
        watch(self, "synced", watcher, move |watcher, _| f(watcher));
    }

    pub fn connect_status_changed<W: IsA<glib::Object>>(&self, watcher: &W, f: impl Fn(&W) + 'static) {
        watch(self, "status-changed", watcher, move |watcher, _| f(watcher));
    }

    pub fn connect_refused<W: IsA<glib::Object>>(&self, watcher: &W, f: impl Fn(&W, &str) + 'static) {
        watch(self, "refused", watcher, move |watcher, values| f(watcher, text(values)));
    }

    // ---- Sincronizar -----------------------------------------------------------------------------

    pub fn status(&self) -> Status {
        self.imp().status.borrow().clone()
    }

    pub fn is_offline(&self) -> bool {
        self.imp().status.borrow().offline.is_some()
    }

    fn update_status(&self) {
        let waiting = self.library().waiting().unwrap_or_else(|e| {
            tracing::warn!("could not read what is waiting: {e}");
            Waiting::default()
        });
        self.change_status(|status| status.waiting = waiting);
    }

    fn change_status(&self, change: impl FnOnce(&mut Status)) {
        let mut status = self.status();
        change(&mut status);
        if *self.imp().status.borrow() != status {
            self.imp().status.replace(status);
            self.emit_by_name::<()>("status-changed", &[]);
        }
    }

    /// Empieza a sincronizar sola: ahora, cada cierto tiempo y cuando vuelve la red.
    pub fn start(&self) {
        if self.imp().running.replace(true) {
            return;
        }
        watch(&gio::NetworkMonitor::default(), "network-changed", self, |client, _| client.sync_in(SETTLE));
        self.sync(true);
    }

    pub fn stop(&self) {
        self.imp().running.set(false);
        if let Some(timer) = self.imp().timer.take() {
            timer.remove();
        }
    }

    fn sync_in(&self, wait: Duration) {
        let imp = self.imp();
        if !imp.running.get() {
            return;
        }
        let weak = self.downgrade();
        let timer = glib::timeout_add_local_once(wait, move || {
            if let Some(client) = weak.upgrade() {
                client.imp().timer.take();
                client.sync(true);
            }
        });
        if let Some(previous) = imp.timer.replace(Some(timer)) {
            previous.remove();
        }
    }

    /// Al volver a la ventana, por si ha cambiado algo mientras tanto.
    pub fn sync_if_old(&self) {
        if self.imp().running.get() && self.is_older_than(RECENT) {
            self.sync(true);
        }
    }

    /// Se va a cambiar algo fuera, en el navegador: al volver a la ventana se mira aunque se acabe de mirar.
    pub fn expect_changes(&self) {
        self.imp().last.set(None);
    }

    fn is_older_than(&self, limit: Duration) -> bool {
        self.imp().last.get().is_none_or(|last| last.elapsed() > limit)
    }

    /// Manda lo pendiente y, si `whole`, recibe lo que haya cambiado. Va de una en una: lo que se pida
    /// mientras tanto se hace al acabar.
    pub fn sync(&self, whole: bool) {
        let imp = self.imp();
        if imp.syncing.get() {
            return imp.again.set(Some(whole || imp.again.get() == Some(true)));
        }
        let client = self.clone();
        glib::spawn_future_local(async move {
            let mut next = Some(whole);
            while let Some(whole) = next {
                // De lo que falle ya avisa el estado, y del fin de la sesión, ella misma
                let _ = client.sync_once(whole).await;
                next = client.imp().again.take();
            }
        });
    }

    async fn sync_once(&self, whole: bool) -> Result<()> {
        let imp = self.imp();
        if imp.syncing.replace(true) {
            return Ok(());
        }
        let result = self.exchange(whole).await;
        imp.syncing.set(false);
        match &result {
            Ok(false) | Err(Error::SignedOut) => {}
            Ok(true) => {
                imp.failures.set(0);
                if whole {
                    imp.last.set(Some(Instant::now()));
                }
                self.change_status(|status| status.offline = None);
                self.sync_in(EVERY);
            }
            Err(e) => {
                tracing::info!("could not talk to the server: {e}");
                let failures = imp.failures.get();
                imp.failures.set(failures + 1);
                self.change_status(|status| status.offline = Some(explain(e)));
                self.sync_in((RETRY * 2u32.pow(failures.min(8))).min(EVERY));
            }
        }
        self.update_status();
        result.map(drop)
    }

    /// Dice si se ha llegado a hablar con el servidor.
    async fn exchange(&self, whole: bool) -> Result<bool> {
        let synced = || self.emit_by_name::<()>("synced", &[]);
        let pushed = self.request(|library| async move { library.push().await }).await?;
        if pushed.changed {
            // Ha habido conexión: si se ha vuelto a cortar, el siguiente intento es pronto
            self.imp().failures.set(0);
            synced();
        }
        for refused in &pushed.refused {
            // Translators: {recipe} is the title of a recipe and {reason} what the server says, for example "You cannot do that."
            let text = gettext("A change in “{recipe}” was undone: {reason}");
            let text = fill(&text, &[("recipe", &refused.title), ("reason", &explain(&refused.error))]);
            self.emit_by_name::<()>("refused", &[&text]);
        }
        // Un fallo del servidor con un cambio no impide recibir lo demás; sin conexión no hay más que hacer
        let stopped = match pushed.stopped {
            Some(e) if e.status().is_none() => return Err(e),
            stopped => stopped,
        };
        if whole {
            if self.request(|library| async move { library.refresh_catalogs().await }).await? {
                synced();
            }
            loop {
                let pulled = self.request(|library| async move { library.pull().await }).await?;
                if pulled.changed {
                    synced();
                }
                if !pulled.more {
                    break;
                }
            }
            crate::photos::fetch_missing(self);
        }
        match stopped {
            Some(e) => Err(e),
            None => Ok(whole || pushed.changed),
        }
    }

    /// Para buscar desde fuera, sin ventana: si hace tiempo que no se sincroniza, se hace. Espera solo si
    /// todavía no hay ninguna receta en la que buscar.
    pub async fn sync_for_search(&self) -> Result<()> {
        if self.imp().running.get() || !self.is_older_than(EVERY) {
            return Ok(());
        }
        self.sync_once(true).await
    }

    pub fn session(&self) -> Arc<Session> {
        Arc::clone(&self.inner().session)
    }

    /// Se cierra con la ventana: manda lo último que se haya hecho, si hay conexión, y espera a que la
    /// sesión se guarde. Cada cosa, `limit` como mucho; lo que no llegue a mandarse saldrá al volver.
    pub fn close(&self, limit: Duration) -> impl Future<Output = ()> + use<> {
        self.stop();
        self.update_status();
        let status = self.status();
        let push = status.offline.is_none() && status.waiting.changes > 0;
        let (library, session) = (Arc::clone(&self.inner().library), self.session());
        async move {
            let work = async move {
                if push && tokio::time::timeout(limit, library.push()).await.is_err() {
                    tracing::info!("the last changes will be sent the next time");
                }
                session.close(limit).await;
            };
            let _ = runtime().spawn(work).await;
        }
    }

    /// Sale: cierra la sesión en el servidor y borra lo guardado en este equipo, también lo que no se
    /// había mandado y también si el servidor no contesta. En ese caso devuelve el motivo.
    pub async fn sign_out(&self) -> Result<()> {
        self.stop();
        let session = self.session();
        self.request(|library| async move {
            let told = library.sign_out().await;
            session.forget().await;
            library.discard_waiting()?;
            library.clear()?;
            crate::photos::clear();
            match told {
                Err(Error::SignedOut) => Ok(()),
                told => told,
            }
        })
        .await
    }
}
