//! La entrada: la dirección del servidor y el inicio de sesión, que sigue en el navegador del sistema.

use std::cell::RefCell;
use std::time::Duration;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use gtk::{gio, glib};
use recetas_core::api::{AddressProblem, http_client, server_address, server_config};
use recetas_core::auth::{Authorization, CallbackPage, StoredSession};
use recetas_core::url::Url;
use recetas_core::{Error, reqwest};

use crate::application::settings;
use crate::config::{APP_ID, DEFAULT_SERVER};
use crate::i18n::{explain, fill, language};
use crate::runtime::{run, runtime};

/// Lo que se espera a que se termine de entrar en el navegador.
const PATIENCE: Duration = Duration::from_secs(15 * 60);

type SignedIn = Box<dyn Fn(StoredSession)>;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct LoginPage {
        pub stack: gtk::Stack,
        pub server: adw::EntryRow,
        pub error: gtk::Label,
        pub sign_in: gtk::Button,
        /// La dirección que se ha abierto en el navegador, por si hay que copiarla.
        pub address: RefCell<Option<String>>,
        /// La espera en curso, para poder cancelarla.
        pub waiting: RefCell<Option<tokio::task::AbortHandle>>,
        pub on_signed_in: RefCell<Option<SignedIn>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for LoginPage {
        const NAME: &'static str = "RecetasLoginPage";
        type Type = super::LoginPage;
        type ParentType = adw::Bin;
    }

    impl ObjectImpl for LoginPage {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().setup();
        }
    }

    impl WidgetImpl for LoginPage {}
    impl BinImpl for LoginPage {}
}

glib::wrapper! {
    pub struct LoginPage(ObjectSubclass<imp::LoginPage>)
        @extends adw::Bin, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for LoginPage {
    fn default() -> Self {
        glib::Object::new()
    }
}

fn pill(label: &str, classes: &[&str]) -> gtk::Button {
    let button = gtk::Button::builder().label(label).use_underline(true).halign(gtk::Align::Center).build();
    button.add_css_class("pill");
    for class in classes {
        button.add_css_class(class);
    }
    button
}

impl LoginPage {
    fn setup(&self) {
        let menu = gio::Menu::new();
        menu.append(Some(&gettext("_Keyboard Shortcuts")), Some("app.shortcuts"));
        menu.append(Some(&gettext("_About Coquus")), Some("app.about"));
        let header = adw::HeaderBar::builder().show_title(false).build();
        header.pack_end(
            &gtk::MenuButton::builder()
                .icon_name("open-menu-symbolic")
                .menu_model(&menu)
                .primary(true)
                .tooltip_text(gettext("Main Menu"))
                .build(),
        );
        let stack = &self.imp().stack;
        stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        stack.add_named(&self.welcome(), Some("welcome"));
        stack.add_named(&self.waiting(), Some("waiting"));
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(stack));
        self.set_child(Some(&view));
    }

    fn welcome(&self) -> adw::StatusPage {
        let imp = self.imp();
        let saved = settings().string("server-url");
        imp.server.set_title(&gettext("Server _Address"));
        imp.server.set_use_underline(true);
        imp.server.set_text(if saved.is_empty() { DEFAULT_SERVER } else { saved.trim_end_matches('/') });
        imp.server.set_input_purpose(gtk::InputPurpose::Url);
        let group = adw::PreferencesGroup::new();
        group.add(&imp.server);
        imp.error.set_wrap(true);
        imp.error.set_justify(gtk::Justification::Center);
        imp.error.add_css_class("error");
        imp.error.set_accessible_role(gtk::AccessibleRole::Alert);
        imp.error.set_visible(false);
        imp.sign_in.set_child(Some(&gtk::Label::builder().label(gettext("_Sign In")).use_underline(true).build()));
        imp.sign_in.set_halign(gtk::Align::Center);
        imp.sign_in.set_css_classes(&["pill", "suggested-action"]);

        let form = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).build();
        form.append(&group);
        form.append(&imp.error);
        form.append(&imp.sign_in);

        let start = glib::clone!(
            #[weak(rename_to = page)]
            self,
            move || page.start()
        );
        imp.sign_in.connect_clicked(glib::clone!(
            #[strong]
            start,
            move |_| start()
        ));
        imp.server.connect_entry_activated(move |_| start());
        imp.server.connect_changed(glib::clone!(
            #[weak(rename_to = sign_in)]
            imp.sign_in,
            move |server| sign_in.set_sensitive(!server.text().trim().is_empty())
        ));
        adw::StatusPage::builder()
            .icon_name(APP_ID)
            .title(gettext("Your Recipe Book, Always at Hand"))
            .description(gettext("Sign in to see your recipes and to search them by dish or by ingredient"))
            .child(&adw::Clamp::builder().maximum_size(400).child(&form).build())
            .css_classes(["login-page"])
            .build()
    }

    fn waiting(&self) -> adw::StatusPage {
        let copy = pill(&gettext("_Copy Link"), &[]);
        copy.connect_clicked(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_| page.copy_address()
        ));
        let cancel = pill(&gettext("C_ancel"), &[]);
        cancel.connect_clicked(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_| page.cancel()
        ));
        let buttons = adw::WrapBox::builder().child_spacing(12).line_spacing(12).align(0.5).build();
        buttons.append(&copy);
        buttons.append(&cancel);
        let waiting = adw::StatusPage::builder()
            .title(gettext("Continue in Your Browser"))
            .description(gettext(
                "Sign in on the page that has just opened. If it has not, copy the link and paste it in your browser.",
            ))
            .child(&buttons)
            .build();
        waiting.set_paintable(Some(&adw::SpinnerPaintable::new(Some(&waiting))));
        waiting
    }

    fn copy_address(&self) {
        if let Some(address) = &*self.imp().address.borrow() {
            self.clipboard().set_text(address);
            crate::window::toast(self, &gettext("Link copied"));
        }
    }

    pub fn connect_signed_in(&self, f: impl Fn(StoredSession) + 'static) {
        self.imp().on_signed_in.replace(Some(Box::new(f)));
    }

    /// Vuelve al principio, con el motivo si lo hay.
    pub fn reset(&self, error: Option<&str>) {
        let imp = self.imp();
        imp.error.set_label(error.unwrap_or_default());
        imp.error.set_visible(error.is_some());
        imp.server.set_sensitive(true);
        imp.sign_in.set_sensitive(!imp.server.text().trim().is_empty());
        imp.stack.set_visible_child_name("welcome");
        imp.sign_in.grab_focus();
    }

    /// Deja de esperar al navegador.
    pub fn cancel(&self) {
        if let Some(waiting) = self.imp().waiting.take() {
            waiting.abort();
        }
        self.reset(None);
    }

    fn start(&self) {
        let imp = self.imp();
        let server = match server_address(&imp.server.text()) {
            Ok(server) => server,
            Err(problem) => {
                self.reset(Some(&match problem {
                    AddressProblem::NotAnAddress => gettext("That is not the address of a server"),
                    AddressProblem::NotEncrypted => gettext("The address must start with https"),
                }));
                imp.server.grab_focus();
                return;
            }
        };
        if !imp.sign_in.is_sensitive() {
            return;
        }
        imp.error.set_visible(false);
        imp.server.set_sensitive(false);
        imp.sign_in.set_sensitive(false);
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = page)]
            self,
            async move {
                match page.sign_in(server).await {
                    Ok(Some(session)) => page.finish(session),
                    // Cancelada: ya se ha vuelto al principio
                    Ok(None) => {}
                    Err(e) => {
                        tracing::info!("could not sign in: {e}");
                        page.reset(refusal(&e).as_deref());
                    }
                }
            }
        ));
    }

    /// Todo el camino, de la dirección a los tokens. `None`: se ha cancelado.
    async fn sign_in(&self, server: Url) -> recetas_core::Result<Option<StoredSession>> {
        let http: reqwest::Client = http_client(language())?;
        let ask_who = settings().boolean("ask-account");
        let (client, address) = (http.clone(), server.clone());
        let (config, authorization) = run(async move {
            let config = server_config(&client, &address).await?;
            let authorization = Authorization::begin(&config.oauth, language(), ask_who).await?;
            Ok((config, authorization))
        })
        .await?;
        self.open_browser(authorization.url.as_str());

        let (oauth, device) = (config.oauth.clone(), device_name());
        let page = CallbackPage {
            language: language().to_owned(),
            title: gettext("You Can Go Back to Coquus"),
            body: gettext("You can close this page"),
        };
        let waiting =
            runtime().spawn(async move { authorization.finish(&http, &oauth, &device, &page, PATIENCE).await });
        self.imp().waiting.replace(Some(waiting.abort_handle()));
        let tokens = match waiting.await {
            Ok(tokens) => tokens?,
            Err(e) if e.is_cancelled() => return Ok(None),
            Err(e) => return Err(Error::Data(e.to_string())),
        };
        self.imp().waiting.take();
        Ok(Some(StoredSession { server, config, tokens }))
    }

    fn open_browser(&self, address: &str) {
        let imp = self.imp();
        imp.address.replace(Some(address.to_owned()));
        imp.stack.set_visible_child_name("waiting");
        let window = self.root().and_downcast::<gtk::Window>();
        gtk::UriLauncher::new(address).launch(window.as_ref(), gio::Cancellable::NONE, |result| {
            // Queda el botón de copiar el enlace
            if let Err(e) = result {
                tracing::warn!("could not open the browser: {e}");
            }
        });
    }

    fn finish(&self, session: StoredSession) {
        for result in
            [settings().set_string("server-url", session.server.as_str()), settings().set_boolean("ask-account", false)]
        {
            if let Err(e) = result {
                tracing::warn!("could not remember the server: {e}");
            }
        }
        // El navegador se queda delante: la ventana vuelve a la vista con la sesión abierta
        if let Some(window) = self.root().and_downcast::<gtk::Window>() {
            window.present();
        }
        if let Some(signed_in) = &*self.imp().on_signed_in.borrow() {
            signed_in(session);
        }
    }
}

/// Con qué nombre sale este equipo en las sesiones abiertas de la cuenta.
fn device_name() -> String {
    // Translators: the name of this device in the list of open sessions. {host} is the name of the computer.
    fill(&gettext("Coquus on {host}"), &[("host", &glib::host_name())])
}

/// Por qué no se ha entrado, si hace falta decirlo.
fn refusal(error: &Error) -> Option<String> {
    match error {
        // La persona ha dicho que no en el navegador: ya lo sabe
        Error::Auth(reason) if reason == "access_denied" => None,
        Error::Auth(_) | Error::SignedOut => Some(gettext("You could not be signed in. Try again.")),
        // Ha contestado algo que no es la API de Coquus
        Error::Data(_) => Some(gettext("There is no Coquus server at that address")),
        Error::Api(problem) if problem.status == 404 => Some(gettext("There is no Coquus server at that address")),
        e => Some(explain(e)),
    }
}
