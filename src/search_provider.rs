//! La búsqueda desde la vista de actividades de GNOME (`org.gnome.Shell.SearchProvider2`): al escribir
//! allí salen las recetas que casan, con el mismo buscador que la aplicación: mira en la copia local, así
//! que contesta al momento y también sin conexión. Si no está abierta, GNOME la arranca por D-Bus sin
//! ventana (`--gapplication-service`); usa la sesión guardada y, pasado un rato sin búsquedas, termina
//! sola.

use std::cell::RefCell;
use std::collections::HashMap;

use gtk::gio;
use gtk::glib::{self, Variant};
use gtk::prelude::*;
use recetas_core::Error;
use recetas_core::model::RecipeSummary;
use recetas_core::query::RecipeQuery;

use crate::application::RecetasApplication;
use crate::client::Client;
use crate::config::APP_ID;
use crate::i18n::recipe_facts;
use crate::window::Target;

pub const OBJECT_PATH: &str = "/com/jamonete/Recetas/SearchProvider";

/// Los resultados que se dan, como mucho: GNOME enseña unos pocos de cada aplicación.
const LIMIT: usize = 5;

/// Con menos letras que estas no se busca: saldría medio recetario.
const SHORTEST: usize = 2;

/// Los segundos que sigue abierta tras la última llamada de GNOME, si no tiene ventana.
const KEEP_ALIVE: u32 = 30;

const INTERFACE: &str = r#"
<node>
  <interface name="org.gnome.Shell.SearchProvider2">
    <method name="GetInitialResultSet">
      <arg type="as" name="terms" direction="in"/>
      <arg type="as" name="results" direction="out"/>
    </method>
    <method name="GetSubsearchResultSet">
      <arg type="as" name="previous_results" direction="in"/>
      <arg type="as" name="terms" direction="in"/>
      <arg type="as" name="results" direction="out"/>
    </method>
    <method name="GetResultMetas">
      <arg type="as" name="identifiers" direction="in"/>
      <arg type="aa{sv}" name="metas" direction="out"/>
    </method>
    <method name="ActivateResult">
      <arg type="s" name="identifier" direction="in"/>
      <arg type="as" name="terms" direction="in"/>
      <arg type="u" name="timestamp" direction="in"/>
    </method>
    <method name="LaunchSearch">
      <arg type="as" name="terms" direction="in"/>
      <arg type="u" name="timestamp" direction="in"/>
    </method>
  </interface>
</node>"#;

/// Exporta el servicio en la conexión de la aplicación (desde `dbus_register`).
pub fn register(
    app: &RecetasApplication,
    connection: &gio::DBusConnection,
) -> Result<gio::RegistrationId, glib::Error> {
    let node = gio::DBusNodeInfo::for_xml(INTERFACE)?;
    let interface = node.lookup_interface("org.gnome.Shell.SearchProvider2").expect("the interface is in the XML");
    let app = app.downgrade();
    connection
        .register_object(OBJECT_PATH, &interface)
        .method_call(move |_, _, _, _, method, parameters, invocation| {
            let Some(app) = app.upgrade() else { return };
            keep_alive(&app);
            let strings = |index: usize| parameters.child_value(index).get::<Vec<String>>().unwrap_or_default();
            match method {
                "GetInitialResultSet" | "GetSubsearchResultSet" => {
                    // Se busca de nuevo cada vez: afinar sobre los primeros resultados dejaría fuera recetas
                    let terms = strings(usize::from(method == "GetSubsearchResultSet"));
                    glib::spawn_future_local(async move {
                        let found = search(&app, &terms.join(" ")).await;
                        invocation.return_value(Some(&(found,).to_variant()));
                    });
                }
                "GetResultMetas" => invocation.return_value(Some(&(metas(&app, &strings(0)),).to_variant())),
                "ActivateResult" => {
                    let id = parameters.child_value(0).get::<String>().unwrap_or_default();
                    invocation.return_value(None);
                    app.show(Target::Recipe(id));
                }
                "LaunchSearch" => {
                    invocation.return_value(None);
                    app.show(Target::Search(strings(0).join(" ")));
                }
                _ => invocation.return_error(gio::DBusError::UnknownMethod, "unknown method"),
            }
        })
        .build()
}

/// Arrancada solo para buscar, la aplicación sigue un rato tras la última búsqueda (GNOME pide varias
/// seguidas mientras se escribe) y después termina sola, salvo que tenga una ventana.
fn keep_alive(app: &RecetasApplication) {
    thread_local! {
        static HOLD: RefCell<Option<(gio::ApplicationHoldGuard, glib::SourceId)>> = const { RefCell::new(None) };
    }
    let guard = app.hold();
    let source = glib::timeout_add_seconds_local_once(KEEP_ALIVE, || {
        HOLD.with_borrow_mut(Option::take);
    });
    if let Some((_, previous)) = HOLD.with_borrow_mut(|hold| hold.replace((guard, source))) {
        previous.remove();
    }
}

/// Los identificadores de las recetas que casan con lo escrito. Sin sesión no hay nada que buscar.
async fn search(app: &RecetasApplication, text: &str) -> Vec<String> {
    if text.trim().chars().count() < SHORTEST {
        return Vec::new();
    }
    let Ok(client) = app.restore_client().await else { return Vec::new() };
    let query = RecipeQuery { text: text.to_owned(), ..RecipeQuery::default() };
    let list = || {
        client.library().list(&query).unwrap_or_else(|e| {
            tracing::warn!("could not search for GNOME Shell: {e}");
            Default::default()
        })
    };
    let mut found = list();
    let update = refresh(app.clone(), client.clone());
    if found.complete {
        // Se contesta con lo que hay, y lo nuevo saldrá en la siguiente
        glib::spawn_future_local(update);
    } else {
        update.await;
        found = list();
    }
    found.recipes.into_iter().take(LIMIT).map(|recipe| recipe.id).collect()
}

/// Sin ventana nadie más pone al día la copia.
async fn refresh(app: RecetasApplication, client: Client) {
    if let Err(Error::SignedOut) = client.sync_for_search().await {
        // La ha cerrado el servidor: lo guardado no se queda
        app.session_ended(&client);
    }
}

/// Cómo se enseña cada resultado: el título y, debajo, lo que se sabe de la receta.
fn metas(app: &RecetasApplication, ids: &[String]) -> Vec<HashMap<String, Variant>> {
    let Some(client) = app.client() else { return Vec::new() };
    let saved = |id: &String| client.library().recipe(id).ok().flatten();
    ids.iter().filter_map(saved).map(|recipe| meta(&recipe.summary)).collect()
}

fn meta(recipe: &RecipeSummary) -> HashMap<String, Variant> {
    HashMap::from([
        ("id".to_owned(), recipe.id.to_variant()),
        ("name".to_owned(), recipe.title.to_variant()),
        ("description".to_owned(), recipe_facts(recipe, true).join(" · ").to_variant()),
        ("gicon".to_owned(), APP_ID.to_variant()),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_interface_parses() {
        let node = gio::DBusNodeInfo::for_xml(INTERFACE).unwrap();
        let interface = node.lookup_interface("org.gnome.Shell.SearchProvider2").unwrap();
        for method in
            ["GetInitialResultSet", "GetSubsearchResultSet", "GetResultMetas", "ActivateResult", "LaunchSearch"]
        {
            assert!(interface.lookup_method(method).is_some(), "{method}");
        }
    }
}
