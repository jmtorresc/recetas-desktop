//! Las preferencias: el aspecto, el modo cocina y la cuenta.

use adw::prelude::*;
use gettextrs::gettext;
use gtk::{gio, glib};

use crate::application::settings;
use crate::client::Client;

pub fn present(client: &Client, parent: &impl IsA<gtk::Widget>) {
    let page = adw::PreferencesPage::new();
    page.add(&appearance());
    page.add(&cooking());
    page.add(&account(client));
    // El alto natural de una página con desplazamiento deja fuera la salida de la cuenta
    let dialog = adw::PreferencesDialog::builder().search_enabled(false).content_height(640).build();
    dialog.add(&page);
    dialog.present(Some(parent));
}

fn appearance() -> adw::PreferencesGroup {
    let labels = [gettext("Follow system"), gettext("Light"), gettext("Dark")];
    let style = adw::ComboRow::builder()
        .title(gettext("St_yle"))
        .use_underline(true)
        .model(&gtk::StringList::new(&labels.each_ref().map(String::as_str)))
        .build();
    // Los valores de la enumeración están en el mismo orden que la lista
    style.set_selected(settings().enum_("style").unsigned_abs());
    style.connect_selected_notify(|row| {
        if let Err(e) = i32::try_from(row.selected()).map(|value| settings().set_enum("style", value)) {
            tracing::warn!("could not change the style: {e}");
        }
    });
    let group = adw::PreferencesGroup::builder().title(gettext("Appearance")).build();
    group.add(&style);
    group
}

fn cooking() -> adw::PreferencesGroup {
    let fullscreen = adw::SwitchRow::builder()
        .title(gettext("_Full Screen"))
        .use_underline(true)
        .subtitle(gettext("Fill the whole screen while cooking"))
        .build();
    settings().bind("cook-fullscreen", &fullscreen, "active").build();
    let group = adw::PreferencesGroup::builder().title(gettext("Cooking Mode")).build();
    group.add(&fullscreen);
    group
}

fn account(client: &Client) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(gettext("Account")).build();
    let person = property(&gettext("Name"), "");
    let email = property(&gettext("Email"), "");
    show_account(client, &person, &email);
    glib::spawn_future_local(glib::clone!(
        #[weak]
        client,
        #[weak]
        person,
        #[weak]
        email,
        async move {
            match client.request(|library| async move { library.refresh_account().await }).await {
                Ok(()) => show_account(&client, &person, &email),
                Err(e) => tracing::info!("could not refresh the account: {e}"),
            }
        }
    ));
    group.add(&person);
    group.add(&email);
    group.add(&property(&gettext("Server"), client.server().trim_end_matches('/')));

    let address = client.account_url();
    group.add(&in_browser(
        &gettext("_Manage Account"),
        &gettext("Name, password and open sessions, in your browser"),
        address.to_owned(),
    ));
    // Pide la contraseña, así que se hace en la página de la cuenta
    let erase = in_browser(
        &gettext("_Delete My Data"),
        &gettext("Favorites, ratings, notes and, if you want, your recipes, without closing the account"),
        format!("{address}/datos"),
    );
    erase.connect_activated(glib::clone!(
        #[weak]
        client,
        move |_| client.expect_changes()
    ));
    group.add(&erase);

    let sign_out =
        adw::ButtonRow::builder().title(gettext("_Sign Out")).use_underline(true).action_name("win.sign-out").build();
    // Añadida, y no puesta al construirlo: tiene ya clases suyas
    sign_out.add_css_class("destructive-action");
    group.add(&sign_out);
    group
}

/// Una fila que abre una dirección en el navegador.
fn in_browser(title: &str, subtitle: &str, address: String) -> adw::ActionRow {
    let row = adw::ActionRow::builder().title(title).subtitle(subtitle).use_underline(true).activatable(true).build();
    row.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
    row.connect_activated(move |row| {
        open_in_browser(&address, row.root().and_downcast::<gtk::Window>().as_ref());
    });
    row
}

pub fn open_in_browser(address: &str, window: Option<&gtk::Window>) {
    gtk::UriLauncher::new(address).launch(window, gio::Cancellable::NONE, |result| {
        if let Err(e) = result {
            tracing::warn!("could not open the browser: {e}");
        }
    });
}

fn property(title: &str, value: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .title(title)
        .subtitle(value)
        .use_markup(false)
        .subtitle_selectable(true)
        .css_classes(["property"])
        .build()
}

fn show_account(client: &Client, person: &adw::ActionRow, email: &adw::ActionRow) {
    let account = client.library().account().unwrap_or_default();
    person.set_visible(account.is_some());
    email.set_visible(account.is_some());
    if let Some(account) = account {
        person.set_subtitle(&account.name);
        email.set_subtitle(&account.email);
    }
}
