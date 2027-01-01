//! La aplicación: acciones globales, atajos, aspecto y «Acerca de».

use std::cell::RefCell;
use std::sync::Arc;
use std::time::Duration;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use gtk::{gio, glib};
use recetas_core::Error;

use crate::client::Client;
use crate::config::{APP_ID, DEV_SCHEMA_DIR, RESOURCE_BASE, SCHEMA_ID, VERSION};
use crate::keyring;
use crate::kitchen::Kitchen;
use crate::runtime::{run, runtime};
use crate::window::{RecetasWindow, Target};

/// Los ajustes. Sin instalar, con el esquema que compila `build.rs`.
pub fn settings() -> gio::Settings {
    thread_local! {
        static SETTINGS: gio::Settings = {
            let source = gio::SettingsSchemaSource::default();
            let installed = source.as_ref().and_then(|source| source.lookup(SCHEMA_ID, true));
            let schema = installed.or_else(|| {
                let source = gio::SettingsSchemaSource::from_directory(DEV_SCHEMA_DIR, source.as_ref(), false);
                source.ok().and_then(|source| source.lookup(SCHEMA_ID, false))
            });
            let schema = schema.expect("the GSettings schema is installed or compiled by build.rs");
            gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None)
        };
    }
    SETTINGS.with(Clone::clone)
}

fn apply_style() {
    adw::StyleManager::default().set_color_scheme(match settings().string("style").as_str() {
        "light" => adw::ColorScheme::ForceLight,
        "dark" => adw::ColorScheme::ForceDark,
        _ => adw::ColorScheme::Default,
    });
}

/// Lo que se espera al cerrar a que salgan los últimos cambios, y a que termine de guardarse la sesión.
const GOODBYE: Duration = Duration::from_secs(5);

/// Por qué no hay sesión que abrir.
pub enum NoSession {
    /// No hay ninguna guardada: hay que entrar.
    None,
    /// El llavero no se puede leer.
    Keyring(String),
    /// La guardada no se ha podido abrir.
    Failed(Error),
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct RecetasApplication {
        /// La sesión abierta. La comparten la ventana y la búsqueda de GNOME: dos sesiones renovarían el
        /// token cada una por su lado, y la segunda se quedaría fuera.
        pub client: RefCell<Option<Client>>,
        /// El turno para abrirla o cerrarla: que no la abran dos a la vez, ni mientras se cierra.
        pub restoring: Arc<tokio::sync::Mutex<()>>,
        pub search_provider: RefCell<Option<gio::RegistrationId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RecetasApplication {
        const NAME: &'static str = "RecetasApplication";
        type Type = super::RecetasApplication;
        type ParentType = adw::Application;
    }

    impl ObjectImpl for RecetasApplication {}

    impl ApplicationImpl for RecetasApplication {
        fn startup(&self) {
            self.parent_startup();
            apply_style();
            settings().connect_changed(Some("style"), |_, _| apply_style());
            self.obj().setup_actions();
        }

        fn activate(&self) {
            self.obj().ensure_window().present();
        }

        fn dbus_register(&self, connection: &gio::DBusConnection, object_path: &str) -> Result<(), glib::Error> {
            self.parent_dbus_register(connection, object_path)?;
            let id = crate::search_provider::register(&self.obj(), connection)?;
            self.search_provider.replace(Some(id));
            Ok(())
        }

        fn dbus_unregister(&self, connection: &gio::DBusConnection, object_path: &str) {
            if let Some(id) = self.search_provider.take()
                && let Err(e) = connection.unregister_object(id)
            {
                tracing::warn!("could not withdraw the search provider: {e}");
            }
            self.parent_dbus_unregister(connection, object_path);
        }
    }

    impl GtkApplicationImpl for RecetasApplication {}
    impl AdwApplicationImpl for RecetasApplication {}
}

glib::wrapper! {
    pub struct RecetasApplication(ObjectSubclass<imp::RecetasApplication>)
        @extends gio::Application, gtk::Application, adw::Application,
        @implements gio::ActionGroup, gio::ActionMap;
}

impl Default for RecetasApplication {
    fn default() -> Self {
        glib::Object::builder().property("application-id", APP_ID).property("resource-base-path", RESOURCE_BASE).build()
    }
}

impl RecetasApplication {
    fn setup_actions(&self) {
        let quit = gio::ActionEntry::builder("quit")
            .activate(|app: &Self, _, _| {
                // Cerrando la ventana, que guarda su tamaño y espera a la sesión
                for window in app.windows() {
                    window.close();
                }
            })
            .build();
        let about = gio::ActionEntry::builder("about").activate(|app: &Self, _, _| app.show_about()).build();
        // Los avisos de los temporizadores llevan el identificador del suyo
        let timer = |name, act: fn(&Kitchen, &str)| {
            gio::ActionEntry::builder(name)
                .parameter_type(Some(glib::VariantTy::STRING))
                .activate(move |app: &Self, _, id| {
                    let kitchen = app.window().and_then(|window| window.kitchen());
                    if let Some((kitchen, id)) = kitchen.zip(id.and_then(|id| id.str())) {
                        act(&kitchen, id);
                    }
                })
                .build()
        };
        let show_timer = gio::ActionEntry::builder("show-timer")
            .parameter_type(Some(glib::VariantTy::STRING))
            .activate(|app: &Self, _, id| {
                if let Some((window, id)) = app.window().zip(id.and_then(|id| id.str())) {
                    window.show_timer(id);
                }
            })
            .build();
        let (extend, stop) = (timer("extend-timer", Kitchen::extend), timer("stop-timer", Kitchen::stop));
        self.add_action_entries([quit, about, show_timer, extend, stop]);
        // Los mismos que en data/resources/ui/shortcuts-dialog.ui
        let accelerators: [(&str, &[&str]); 12] = [
            ("app.quit", &["<Control>q"]),
            ("win.preferences", &["<Control>comma"]),
            ("win.search", &["<Control>f"]),
            ("win.refresh", &["<Control>r", "F5"]),
            ("win.toggle-favorite", &["<Control>d"]),
            ("win.cook", &["<Control>Return", "<Control>KP_Enter"]),
            ("win.new-recipe", &["<Control>n"]),
            ("win.edit", &["<Control>e"]),
            ("win.print", &["<Control>p"]),
            ("win.copy-ingredients", &["<Control><Shift>c"]),
            ("win.toggle-fullscreen", &["F11"]),
            ("window.close", &["<Control>w"]),
        ];
        for (action, keys) in accelerators {
            self.set_accels_for_action(action, keys);
        }
    }

    /// La ventana, aunque se esté usando otra aplicación.
    fn window(&self) -> Option<RecetasWindow> {
        self.windows().into_iter().find_map(|window| window.downcast().ok())
    }

    /// La ventana o, si no hay o se está cerrando, una nueva.
    fn ensure_window(&self) -> RecetasWindow {
        self.window().filter(|window| !window.is_closing()).unwrap_or_else(|| RecetasWindow::new(self))
    }

    /// Enseña en la ventana lo que se pide desde fuera; si no hay ventana, la abre.
    pub fn show(&self, target: Target) {
        let window = self.ensure_window();
        window.show_target(target);
        window.present();
    }

    /// La sesión abierta, si la hay.
    pub fn client(&self) -> Option<Client> {
        self.imp().client.borrow().clone()
    }

    /// La sesión que se acaba de abrir al entrar, o ninguna al salir.
    pub fn set_client(&self, client: Option<Client>) {
        self.imp().client.replace(client);
    }

    /// La sesión abierta o, si no hay ninguna, la guardada en el llavero.
    pub async fn restore_client(&self) -> Result<Client, NoSession> {
        let _turn = self.imp().restoring.lock().await;
        if let Some(client) = self.client() {
            return Ok(client);
        }
        let stored = run(async { keyring::load().await.map_err(Error::Data) }).await;
        let stored = stored.map_err(|e| NoSession::Keyring(e.to_string()))?.ok_or(NoSession::None)?;
        let client = Client::open(stored).map_err(NoSession::Failed)?;
        self.set_client(Some(client.clone()));
        Ok(client)
    }

    /// Cierra la sesión abierta, al cerrarse la ventana. Si se está renovando, el token nuevo tiene que
    /// llegar al llavero, que el anterior ya no vale; hasta entonces nadie abre otra. La sesión se suelta
    /// y el turno se toma aquí mismo, no al esperar: entre medias podría colarse una búsqueda.
    pub fn close_client(&self) -> impl Future<Output = ()> + use<> {
        let client = self.imp().client.take();
        let turn = Arc::clone(&self.imp().restoring).try_lock_owned().ok();
        let closed = client.map(|client| client.close(GOODBYE));
        async move {
            if let Some(closed) = closed {
                closed.await;
            }
            drop(turn);
        }
    }

    /// El servidor ha cerrado la sesión y no hay ventana que lo cuente: lo guardado no se queda, que
    /// puede entrar otra persona. Una sesión que ha cerrado la ventana también contesta que ha
    /// terminado, y esa no es motivo para vaciar nada: solo cuenta la que sigue abierta.
    pub fn session_ended(&self, client: &Client) {
        if self.window().is_some() || self.client().as_ref() != Some(client) {
            return;
        }
        if let Err(e) = client.library().clear() {
            tracing::warn!("could not empty the local copy: {e}");
        }
        runtime().spawn_blocking(crate::photos::clear);
        self.set_client(None);
    }

    fn show_about(&self) {
        let window = self.window();
        let server = window.as_ref().and_then(RecetasWindow::server).unwrap_or_else(|| "-".to_owned());
        let about = adw::AboutDialog::builder()
            .application_name("Coquus")
            .application_icon(APP_ID)
            .developer_name("Jaime Torres de la Cruz")
            .developers(["Jaime Torres de la Cruz"])
            .version(VERSION)
            .comments(gettext("Your recipe book, always at hand"))
            .website("https://recetas.jamonete.com")
            .license_type(gtk::License::Gpl30)
            .copyright("© 2026 Jaime Torres de la Cruz")
            // Translators: Replace "translator-credits" with your name/username, and optionally an email or URL.
            .translator_credits(gettext("translator-credits"))
            .debug_info(format!(
                "Coquus {VERSION}\nGTK {}.{}.{}\nlibadwaita {}.{}.{}\nServer {server}",
                gtk::major_version(),
                gtk::minor_version(),
                gtk::micro_version(),
                adw::major_version(),
                adw::minor_version(),
                adw::micro_version()
            ))
            .release_notes_version(VERSION)
            .release_notes(crate::release_notes::history_markup(VERSION))
            .build();
        about.add_legal_section(
            &gettext("Icons of the Categories"),
            Some("© Pictogrammers"),
            gtk::License::Apache20,
            None,
        );
        about.present(window.as_ref());
    }
}
