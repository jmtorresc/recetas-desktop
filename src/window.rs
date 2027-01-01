//! La ventana: abre la sesión guardada y enseña la entrada o las recetas.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::{gettext, ngettext};
use gtk::{gio, glib};
use recetas_core::Error;
use recetas_core::auth::{StoredSession, Vault};

use crate::application::{NoSession, RecetasApplication, settings};
use crate::client::Client;
use crate::config::DEVEL;
use crate::i18n::{explain, fill};
use crate::keyring::Keyring;
use crate::kitchen::Kitchen;
use crate::runtime::{run, runtime};
use crate::widgets::browser::Browser;
use crate::widgets::login_page::LoginPage;
use crate::widgets::{catalogs_dialog, preferences, waiting};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct RecetasWindow {
        pub toasts: adw::ToastOverlay,
        pub stack: gtk::Stack,
        pub login: LoginPage,
        pub client: RefCell<Option<Client>>,
        pub browser: RefCell<Option<Browser>>,
        /// Lo que hay que enseñar en cuanto se abra la sesión.
        pub pending: RefCell<Option<Target>>,
        /// La espera a que el servidor cierre la sesión.
        pub watch: RefCell<Option<glib::JoinHandle<()>>>,
        pub closing: Cell<bool>,
        /// Se cierra aunque haya temporizadores en marcha.
        pub leave_timers: Cell<bool>,
        /// El último aviso con «Deshacer», mientras se puede.
        pub undo: RefCell<Option<adw::Toast>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RecetasWindow {
        const NAME: &'static str = "RecetasWindow";
        type Type = super::RecetasWindow;
        type ParentType = adw::ApplicationWindow;

        fn class_init(class: &mut Self::Class) {
            class.install_action("win.search", None, |window, _, _| window.with_browser(Browser::search));
            class.install_action("win.refresh", None, |window, _, _| window.with_browser(Browser::refresh));
            class.install_action("win.toggle-favorite", None, |window, _, _| {
                window.with_browser(Browser::toggle_favorite);
            });
            class.install_action("win.cook", None, |window, _, _| window.with_browser(Browser::cook_visible));
            class.install_action("win.new-recipe", None, |window, _, _| window.with_browser(Browser::new_recipe));
            class.install_action("win.edit", None, |window, _, _| window.with_browser(Browser::edit_visible));
            class.install_action("win.print", None, |window, _, _| window.with_browser(Browser::print));
            class.install_action("win.copy-ingredients", None, |window, _, _| {
                window.with_browser(Browser::copy_ingredients);
            });
            class.install_action("win.undo", None, |window, _, _| window.undo());
            class.install_action("win.toggle-fullscreen", None, |window, _, _| {
                window.set_fullscreened(!window.is_fullscreen());
            });
            class.install_action("win.manage-catalogs", None, |window, _, _| window.manage_catalogs());
            class.install_action("win.manage-users", None, |window, _, _| {
                if let Some(client) = window.client() {
                    preferences::open_in_browser(
                        &format!("{}/usuarios", client.account_url()),
                        Some(window.upcast_ref()),
                    );
                }
            });
            class.install_action("win.preferences", None, |window, _, _| {
                if let Some(client) = window.client() {
                    preferences::present(&client, window);
                }
            });
            class.install_action("win.sign-out", None, |window, _, _| window.ask_to_sign_out());
        }
    }

    impl ObjectImpl for RecetasWindow {
        fn constructed(&self) {
            self.parent_constructed();
            let window = self.obj();
            if DEVEL {
                window.add_css_class("devel");
            }
            let loading_view = adw::ToolbarView::new();
            loading_view.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
            loading_view.set_content(Some(&waiting()));
            self.stack.set_transition_type(gtk::StackTransitionType::Crossfade);
            self.stack.add_named(&loading_view, Some("loading"));
            self.stack.add_named(&self.login, Some("login"));
            self.toasts.set_child(Some(&self.stack));
            window.set_content(Some(&self.toasts));
            window.set_title(Some("Coquus"));
            window.set_size_request(360, 294);
            self.login.connect_signed_in(glib::clone!(
                #[weak]
                window,
                move |session| window.signed_in(session)
            ));
            window.enable_actions(false);
            window.action_set_enabled("win.undo", false);
            // Al volver a ella, por si ha cambiado algo en otro sitio
            window.connect_is_active_notify(|window| {
                if let Some(client) = window.client().filter(|_| window.is_active()) {
                    client.sync_if_old();
                }
            });
            // No va con los demás atajos (application.rs), que se miran antes que el campo que tiene el foco:
            // en uno de texto, Ctrl + Z deshace lo escrito
            let keys = gtk::ShortcutController::new();
            keys.add_shortcut(gtk::Shortcut::new(
                gtk::ShortcutTrigger::parse_string("<Control>z"),
                Some(gtk::NamedAction::new("win.undo")),
            ));
            window.add_controller(keys);
        }
    }

    impl WidgetImpl for RecetasWindow {}

    impl WindowImpl for RecetasWindow {
        fn close_request(&self) -> glib::Propagation {
            let window = self.obj();
            // Lo que se está escribiendo, lo primero: cerrar lo perdería
            if !self.closing.get() && window.has_unsaved() {
                window.ask_to_discard(|window| window.close());
                return glib::Propagation::Stop;
            }
            if !self.closing.get() && !self.leave_timers.get() && window.any_timer_running() {
                window.ask_to_close();
                return glib::Propagation::Stop;
            }
            window.save_size();
            self.login.cancel();
            // Si se está renovando la sesión, el token nuevo tiene que llegar al llavero: el anterior ya
            // no vale. La ventana se oculta y se cierra en cuanto termina
            let Some(client) = self.client.borrow().clone().filter(|_| !self.closing.replace(true)) else {
                return self.parent_close_request();
            };
            client.close_kitchen();
            // La sesión se cierra con la ventana: si la aplicación sigue, para la búsqueda de GNOME, la
            // abrirá otra vez con lo que quede en el llavero
            let closed = window.app().map(|app| app.close_client());
            window.set_visible(false);
            glib::spawn_future_local(glib::clone!(
                #[weak]
                window,
                async move {
                    if let Some(closed) = closed {
                        closed.await;
                    }
                    window.close();
                }
            ));
            glib::Propagation::Stop
        }
    }

    impl ApplicationWindowImpl for RecetasWindow {}
    impl AdwApplicationWindowImpl for RecetasWindow {}
}

glib::wrapper! {
    pub struct RecetasWindow(ObjectSubclass<imp::RecetasWindow>)
        @extends adw::ApplicationWindow, gtk::ApplicationWindow, gtk::Window, gtk::Widget,
        @implements gio::ActionGroup, gio::ActionMap, gtk::Accessible, gtk::Buildable,
            gtk::ConstraintTarget, gtk::Native, gtk::Root, gtk::ShortcutManager;
}

/// Lo que se puede pedir desde fuera de la ventana, como la búsqueda de GNOME.
pub enum Target {
    Recipe(String),
    /// El buscador, con un texto ya escrito.
    Search(String),
}

/// Un aviso breve al pie de la vista en la que está `widget`.
pub fn toast(widget: &impl IsA<gtk::Widget>, text: &str) {
    // Los avisos interpretan marcado, y el texto puede venir del servidor
    show_toast(widget, adw::Toast::new(&glib::markup_escape_text(text)));
}

/// Sale en el sitio de los avisos más cercano: el de las recetas queda por encima de los temporizadores,
/// que así no se tapan. Lo que no está en ninguno usa el de la ventana.
pub fn show_toast(widget: &impl IsA<gtk::Widget>, toast: adw::Toast) {
    if let Some(place) = widget.ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>() {
        place.add_toast(toast);
    } else if let Some(window) = widget.root().and_downcast::<RecetasWindow>() {
        window.imp().toasts.add_toast(toast);
    }
}

/// Un aviso con «Deshacer», que también se pulsa con Ctrl + Z mientras está a la vista. `seconds`, si hace
/// falta más tiempo que en un aviso cualquiera.
pub fn offer_undo(widget: &impl IsA<gtk::Widget>, title: &str, seconds: Option<u32>, undo: impl Fn() + 'static) {
    let notice = adw::Toast::builder().title(title).button_label(gettext("_Undo")).build();
    if let Some(seconds) = seconds {
        notice.set_timeout(seconds);
    }
    notice.connect_button_clicked(move |_| undo());
    if let Some(window) = widget.root().and_downcast::<RecetasWindow>() {
        window.can_undo(&notice);
    }
    show_toast(widget, notice);
}

impl RecetasWindow {
    pub fn new(app: &RecetasApplication) -> Self {
        let settings = settings();
        let window: Self = glib::Object::builder()
            .property("application", app)
            .property("default-width", settings.int("window-width"))
            .property("default-height", settings.int("window-height"))
            .property("maximized", settings.boolean("window-maximized"))
            .build();
        glib::spawn_future_local(glib::clone!(
            #[weak]
            window,
            async move { window.restore().await }
        ));
        window
    }

    fn save_size(&self) {
        let settings = settings();
        let (width, height) = self.default_size();
        let maximized = self.is_maximized();
        let mut results = vec![settings.set_boolean("window-maximized", maximized)];
        if !maximized {
            results.push(settings.set_int("window-width", width));
            results.push(settings.set_int("window-height", height));
        }
        if let Some(e) = results.into_iter().find_map(std::result::Result::err) {
            tracing::warn!("could not remember the window size: {e}");
        }
    }

    fn client(&self) -> Option<Client> {
        self.imp().client.borrow().clone()
    }

    /// Se ha pedido cerrarla y solo espera a que se guarde la sesión.
    pub fn is_closing(&self) -> bool {
        self.imp().closing.get()
    }

    fn app(&self) -> Option<RecetasApplication> {
        self.application().and_downcast()
    }

    /// Enseña una receta o una búsqueda que se pide desde fuera. Si la sesión aún se está abriendo, en
    /// cuanto se abra.
    pub fn show_target(&self, target: Target) {
        let browser = self.imp().browser.borrow().clone();
        match browser {
            Some(browser) => {
                // Un diálogo abierto taparía lo que se pide
                if !browser.is_covered()
                    && let Some(dialog) = self.visible_dialog()
                {
                    dialog.close();
                }
                browser.show_target(&target);
            }
            None => drop(self.imp().pending.replace(Some(target))),
        }
    }

    pub fn kitchen(&self) -> Option<Kitchen> {
        self.client().map(|client| client.kitchen().clone())
    }

    /// Va al paso en el que se puso un temporizador, que deja de sonar.
    pub fn show_timer(&self, id: &str) {
        let Some(kitchen) = self.kitchen() else { return };
        kitchen.attend(id);
        if let Some(dialog) = self.visible_dialog() {
            dialog.close();
        }
        if let Some(timer) = kitchen.timer(id) {
            self.with_browser(|browser| browser.cook(&timer.recipe_id, timer.step));
        }
        self.present();
    }

    fn any_timer_running(&self) -> bool {
        self.kitchen().is_some_and(|kitchen| kitchen.any_running())
    }

    /// Cerrada, la aplicación no puede avisar.
    fn ask_to_close(&self) {
        let body = gettext(
            "They will not ring while the application is closed. If you open it again before they end, they will still be there.",
        );
        self.ask_to_leave_timers(&body, &gettext("_Close"), |window| {
            window.imp().leave_timers.set(true);
            window.close();
        });
    }

    /// La gestión de las categorías y las etiquetas, que es de quien administra.
    fn manage_catalogs(&self) {
        let (Some(client), Some(browser)) = (self.client(), self.imp().browser.borrow().clone()) else { return };
        let browser = browser.downgrade();
        catalogs_dialog::present(&client, self, move || {
            if let Some(browser) = browser.upgrade() {
                browser.catalogs_changed();
            }
        });
    }

    /// Lo que solo puede hacer quien administra, según lo que se sabe de la cuenta.
    fn enable_admin_actions(&self) {
        let account = self.client().and_then(|client| client.library().account().ok().flatten());
        let is_admin = account.is_some_and(|account| account.is_admin);
        self.action_set_enabled("win.manage-catalogs", is_admin);
        self.action_set_enabled("win.manage-users", is_admin);
    }

    fn has_unsaved(&self) -> bool {
        self.imp().browser.borrow().as_ref().is_some_and(Browser::has_unsaved)
    }

    /// Pregunta si se descarta la receta a medio escribir y, si se acepta, sigue con `then`.
    fn ask_to_discard(&self, then: impl Fn(&Self) + 'static) {
        let Some(browser) = self.imp().browser.borrow().clone() else { return };
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = window)]
            self,
            async move {
                if browser.confirm_leaving().await {
                    then(&window);
                }
            }
        ));
    }

    fn ask_to_sign_out(&self) {
        if self.has_unsaved() {
            return self.ask_to_discard(Self::ask_to_sign_out);
        }
        if self.any_timer_running() {
            let body = gettext("Signing out removes them");
            self.ask_to_leave_timers(&body, &gettext("_Sign Out"), Self::ask_to_lose_changes);
        } else {
            self.ask_to_lose_changes();
        }
    }

    /// Al salir no queda nada en este equipo: tampoco lo que no se ha llegado a mandar.
    fn ask_to_lose_changes(&self) {
        let waiting = self.client().map(|client| client.status().waiting).unwrap_or_default();
        let count = u32::try_from(waiting.changes + waiting.troubles.len()).unwrap_or(u32::MAX);
        if count == 0 {
            return self.sign_out();
        }
        let body = ngettext(
            "If you sign out now, {n} change made on this device will be lost",
            "If you sign out now, {n} changes made on this device will be lost",
            count,
        );
        let body = fill(&body, &[("n", &count.to_string())]);
        self.ask_to_leave(&gettext("There Are Changes Not Sent Yet"), &body, &gettext("_Sign Out"), Self::sign_out);
    }

    fn ask_to_leave_timers(&self, body: &str, action: &str, leave: impl Fn(&Self) + 'static) {
        self.ask_to_leave(&gettext("There Are Timers Running"), body, action, leave);
    }

    fn ask_to_leave(&self, heading: &str, body: &str, action: &str, leave: impl Fn(&Self) + 'static) {
        if self.visible_dialog().is_some_and(|dialog| dialog.is::<adw::AlertDialog>()) {
            return;
        }
        let leave = Rc::new(leave);
        let dialog = adw::AlertDialog::new(Some(heading), Some(body));
        dialog.add_responses(&[("cancel", &gettext("_Cancel")), ("leave", action)]);
        dialog.set_response_appearance("leave", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.connect_response(
            Some("leave"),
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                move |_, _| {
                    let leave = Rc::clone(&leave);
                    // Con este diálogo ya cerrado: puede hacer falta otro
                    glib::idle_add_local_once(move || leave(&window));
                }
            ),
        );
        dialog.present(Some(self));
    }

    /// El servidor de la sesión abierta.
    pub fn server(&self) -> Option<String> {
        self.client().map(|client| client.server().to_owned())
    }

    /// Lo último que se ha hecho se puede deshacer mientras dure su aviso.
    fn can_undo(&self, notice: &adw::Toast) {
        notice.connect_dismissed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |notice| {
                // Puede haber ya otro más nuevo
                if window.imp().undo.borrow().as_ref() == Some(notice) {
                    window.imp().undo.take();
                    window.action_set_enabled("win.undo", false);
                }
            }
        ));
        self.imp().undo.replace(Some(notice.clone()));
        self.action_set_enabled("win.undo", true);
    }

    fn undo(&self) {
        let notice = self.imp().undo.borrow().clone();
        if let Some(notice) = notice {
            notice.emit_by_name::<()>("button-clicked", &[]);
            notice.dismiss();
        }
    }

    fn with_browser(&self, f: impl Fn(&Browser)) {
        let browser = self.imp().browser.borrow().clone();
        if let Some(browser) = browser {
            f(&browser);
        }
    }

    /// Sin sesión, las acciones que la necesitan no se pueden usar.
    fn enable_actions(&self, enabled: bool) {
        let actions = [
            "win.search",
            "win.refresh",
            "win.toggle-favorite",
            "win.cook",
            "win.new-recipe",
            "win.edit",
            "win.print",
            "win.copy-ingredients",
            "win.preferences",
            "win.sign-out",
        ];
        for action in actions {
            self.action_set_enabled(action, enabled);
        }
        if !enabled {
            self.action_set_enabled("win.manage-catalogs", false);
            self.action_set_enabled("win.manage-users", false);
        }
    }

    /// Al arrancar: la sesión guardada, si la hay.
    async fn restore(&self) {
        runtime().spawn_blocking(crate::photos::prune);
        let Some(app) = self.app() else { return };
        match app.restore_client().await {
            Ok(client) => self.show_client(client),
            Err(NoSession::None) => self.show_login(None),
            Err(NoSession::Keyring(e)) => {
                tracing::warn!("could not read the keyring: {e}");
                self.show_login(Some(&gettext(
                    "The system keyring is not available, so you will have to sign in every time",
                )));
            }
            Err(NoSession::Failed(e)) => {
                tracing::warn!("could not open the session: {e}");
                self.show_login(Some(&explain(&e)));
            }
        }
    }

    fn signed_in(&self, session: StoredSession) {
        let saved = session.clone();
        self.open(session);
        let failed = gettext("The session could not be saved: you will have to sign in again next time");
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = window)]
            self,
            async move {
                if let Err(e) = run(async move { Keyring.write(Some(&saved)).await.map_err(Error::Data) }).await {
                    tracing::warn!("could not save the session in the keyring: {e}");
                    toast(&window, &failed);
                }
            }
        ));
    }

    /// Abre la sesión con la que se acaba de entrar.
    fn open(&self, session: StoredSession) {
        match Client::open(session) {
            Ok(client) => {
                if let Some(app) = self.app() {
                    app.set_client(Some(client.clone()));
                }
                self.show_client(client);
            }
            Err(e) => {
                tracing::warn!("could not open the session: {e}");
                self.show_login(Some(&explain(&e)));
            }
        }
    }

    /// Enseña las recetas de una sesión abierta.
    fn show_client(&self, client: Client) {
        let imp = self.imp();
        let browser = Browser::new(&client);
        imp.stack.add_named(&browser, Some("recipes"));
        imp.stack.set_visible_child_name("recipes");
        browser.focus();
        let session = client.session();
        let watch = glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = window)]
            self,
            async move {
                session.ended().await;
                window.ended().await;
            }
        ));
        imp.watch.replace(Some(watch));
        imp.client.replace(Some(client.clone()));
        client.start();
        if let Some(target) = imp.pending.take() {
            browser.show_target(&target);
        }
        imp.browser.replace(Some(browser));
        self.enable_actions(true);
        // Con lo que se sabía de la cuenta y, en cuanto conteste el servidor, con lo que diga
        self.enable_admin_actions();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = window)]
            self,
            async move {
                match client.request(|library| async move { library.refresh_account().await }).await {
                    Ok(()) => window.enable_admin_actions(),
                    Err(e) => tracing::info!("could not refresh the account: {e}"),
                }
            }
        ));
    }

    /// La ha cerrado el servidor. La copia no se queda: puede entrar otra persona. Lo que no se había
    /// mandado sí, hasta que vuelva la misma cuenta.
    async fn ended(&self) {
        let waiting = self.client().is_some_and(|client| client.status().waiting.changes > 0);
        if let Some(client) = self.client()
            && let Err(e) = client.library().clear()
        {
            tracing::warn!("could not empty the local copy: {e}");
        }
        let _ = runtime().spawn_blocking(crate::photos::clear).await;
        self.show_login(Some(&if waiting {
            gettext("Your session has ended. Sign in again to send the changes made on this device.")
        } else {
            gettext("Your session has ended. Sign in again.")
        }));
    }

    fn sign_out(&self) {
        let Some(client) = self.client() else { return };
        client.close_kitchen();
        self.enable_actions(false);
        if let Some(dialog) = self.visible_dialog() {
            dialog.close();
        }
        self.imp().stack.set_visible_child_name("loading");
        let failed = gettext("The server could not be told: you can also close this session from your account");
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = window)]
            self,
            async move {
                let result = client.sign_out().await;
                if let Err(e) = settings().set_boolean("ask-account", true) {
                    tracing::warn!("could not remember to ask for the account: {e}");
                }
                window.show_login(None);
                if let Err(e) = result {
                    tracing::warn!("could not close the session on the server: {e}");
                    toast(&window, &failed);
                }
            }
        ));
    }

    fn show_login(&self, error: Option<&str>) {
        let imp = self.imp();
        self.enable_actions(false);
        if let Some(watch) = imp.watch.take() {
            watch.abort();
        }
        if let Some(client) = imp.client.take() {
            client.stop();
            client.close_kitchen();
        }
        // La de la aplicación también: la búsqueda de GNOME no puede seguir usándola
        if let Some(app) = self.app() {
            app.set_client(None);
        }
        imp.login.reset(error);
        imp.stack.set_visible_child_name("login");
        if let Some(browser) = imp.browser.take() {
            imp.stack.remove(&browser);
        }
    }
}
