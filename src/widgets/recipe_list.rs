//! El listado: las recetas de una sección en una rejilla, con su búsqueda y su orden. Enseña lo que hay
//! en la copia local, que las tiene todas, y avisa de si no hay conexión y de lo que falta por mandar.

use std::cell::{Cell, OnceCell, RefCell};
use std::sync::OnceLock;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::{gettext, ngettext};
use glib::subclass::Signal;
use gtk::{gio, glib};
use recetas_core::outbox::Reason;
use recetas_core::query::{RecipeQuery, Sort};

use crate::application::settings;
use crate::client::{Client, Status};
use crate::i18n::{fill, recipes_count};
use crate::recipe_object::{RecipeObject, update_model};
use crate::widgets::recipe_card::RecipeCard;
use crate::widgets::shelf::Shelf;
use crate::widgets::sidebar::Section;
use crate::widgets::waiting;

/// Lo que se espera a que se deje de escribir antes de buscar.
const SEARCH_DELAY: u32 = 100;

/// Las columnas que puede llegar a tener la rejilla, y lo ancha que es la lista compacta.
const MAX_COLUMNS: u32 = 8;
const LIST_WIDTH: i32 = 860;

/// Cuántas favoritas y cuántas de las últimas salen en Inicio.
const HOME_FAVORITES: usize = 6;
const HOME_NEWEST: usize = 12;

/// La página que se ve cuando no hay recetas que enseñar.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Empty {
    Search,
    Favorites,
    Section,
    Everything,
}

mod imp {
    use super::*;

    pub struct RecipeList {
        pub client: OnceCell<Client>,
        pub section: RefCell<Section>,
        pub name: RefCell<String>,
        pub model: gio::ListStore,
        pub title: adw::WindowTitle,
        pub search_button: gtk::ToggleButton,
        pub search_bar: gtk::SearchBar,
        pub search: gtk::SearchEntry,
        pub sort_button: gtk::MenuButton,
        pub compact_button: gtk::ToggleButton,
        pub banner: adw::Banner,
        pub stack: gtk::Stack,
        pub grid: gtk::GridView,
        pub clamp: adw::ClampScrollable,
        pub scrolled: gtk::ScrolledWindow,
        /// La página de inicio.
        pub home: gtk::ScrolledWindow,
        pub favorites: Shelf,
        pub newest: Shelf,
        pub empty: adw::StatusPage,
        pub error: adw::StatusPage,
        /// Lo que se ve ahora.
        pub query: RefCell<RecipeQuery>,
    }

    impl Default for RecipeList {
        fn default() -> Self {
            RecipeList {
                client: OnceCell::new(),
                section: RefCell::default(),
                name: RefCell::default(),
                model: gio::ListStore::new::<RecipeObject>(),
                title: adw::WindowTitle::new("", ""),
                search_button: gtk::ToggleButton::builder()
                    .icon_name("edit-find-symbolic")
                    .tooltip_text(gettext("Search"))
                    .build(),
                search_bar: gtk::SearchBar::new(),
                search: gtk::SearchEntry::builder().search_delay(SEARCH_DELAY).hexpand(true).build(),
                sort_button: gtk::MenuButton::builder()
                    .icon_name("view-sort-descending-symbolic")
                    .tooltip_text(gettext("Sort"))
                    .build(),
                compact_button: gtk::ToggleButton::builder()
                    .icon_name("view-list-symbolic")
                    .tooltip_text(gettext("Compact List"))
                    .action_name("list.compact")
                    .build(),
                banner: adw::Banner::new(""),
                stack: gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).build(),
                grid: gtk::GridView::builder()
                    .single_click_activate(true)
                    // Con el tabulador se sale del listado; por las recetas se va con las flechas. Si
                    // no, habría que pasar por todas para llegar a lo que viene después
                    .tab_behavior(gtk::ListTabBehavior::Item)
                    .max_columns(MAX_COLUMNS)
                    .css_classes(["recipes"])
                    .build(),
                clamp: adw::ClampScrollable::new(),
                scrolled: gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).build(),
                home: gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).build(),
                favorites: Shelf::default(),
                newest: Shelf::default(),
                empty: adw::StatusPage::new(),
                error: adw::StatusPage::builder()
                    .icon_name("network-offline-symbolic")
                    .title(gettext("Could Not Load the Recipes"))
                    .child(&pill(&gettext("_Try Again"), "win.refresh"))
                    .build(),
                query: RefCell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RecipeList {
        const NAME: &'static str = "RecetasRecipeList";
        type Type = super::RecipeList;
        type ParentType = adw::NavigationPage;
    }

    impl ObjectImpl for RecipeList {
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| {
                vec![
                    Signal::builder("opened").param_types([String::static_type()]).build(),
                    // Desde Inicio, otra sección entera: su clave
                    Signal::builder("section").param_types([String::static_type()]).build(),
                ]
            })
        }

        fn constructed(&self) {
            self.parent_constructed();
            self.search_bar.set_child(Some(&adw::Clamp::builder().maximum_size(480).child(&self.search).build()));
            self.search_bar.connect_entry(&self.search);
            self.search_button
                .bind_property("active", &self.search_bar, "search-mode-enabled")
                .bidirectional()
                .sync_create()
                .build();

            let header = adw::HeaderBar::builder().title_widget(&self.title).build();
            header.pack_start(&self.search_button);
            header.pack_end(&self.sort_button);
            header.pack_end(&self.compact_button);

            self.clamp.set_child(Some(&self.grid));
            self.scrolled.set_child(Some(&self.clamp));
            self.stack.add_named(&waiting(), Some("loading"));
            let shelves = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
            shelves.append(&self.favorites);
            shelves.append(&self.newest);
            self.home.set_child(Some(&shelves));
            self.stack.add_named(&self.home, Some("home"));
            self.stack.add_named(&self.scrolled, Some("recipes"));
            self.stack.add_named(&self.empty, Some("empty"));
            self.stack.add_named(&self.error, Some("error"));

            let view = adw::ToolbarView::new();
            view.add_top_bar(&header);
            view.add_top_bar(&self.search_bar);
            view.add_top_bar(&self.banner);
            view.set_content(Some(&self.stack));
            let page = self.obj();
            page.set_tag(Some("list"));
            page.set_child(Some(&view));
        }
    }

    impl WidgetImpl for RecipeList {}
    impl NavigationPageImpl for RecipeList {}
}

/// El aviso de arriba del listado.
#[derive(Debug, PartialEq)]
struct Notice {
    text: String,
    button: String,
    action: &'static str,
    /// La receta de la que habla.
    target: Option<String>,
}

/// Lo que hay que contar: que no hay conexión o, habiéndola, que algo no se ha podido guardar.
fn notice(status: &Status) -> Option<Notice> {
    if status.offline.is_some() {
        let count = u32::try_from(status.waiting.changes).unwrap_or(u32::MAX);
        let text = match count {
            0 => gettext("No connection: showing the saved recipes"),
            _ => fill(
                &ngettext(
                    "No connection: {n} change will be sent later",
                    "No connection: {n} changes will be sent later",
                    count,
                ),
                &[("n", &count.to_string())],
            ),
        };
        return Some(Notice { text, button: gettext("_Try Again"), action: "win.refresh", target: None });
    }
    let first = status.waiting.troubles.first()?;
    let count = u32::try_from(status.waiting.troubles.len()).unwrap_or(u32::MAX);
    let text = match (count, first.trouble.reason) {
        // Translators: {title} is the title of a recipe.
        (1, Reason::Changed) => gettext("Someone else has also changed “{title}”"),
        (1, Reason::Gone) => gettext("Someone has deleted “{title}”, which you had changed"),
        (1, Reason::Refused) => gettext("Your changes to “{title}” have not been saved"),
        _ => ngettext(
            "{n} recipe has changes that have not been saved",
            "{n} recipes have changes that have not been saved",
            count,
        ),
    };
    let text = fill(&text, &[("title", &first.title), ("n", &count.to_string())]);
    Some(Notice { text, button: gettext("Re_view…"), action: "browser.resolve", target: Some(first.id.clone()) })
}

fn pill(label: &str, action: &str) -> gtk::Button {
    gtk::Button::builder()
        .label(label)
        .use_underline(true)
        .action_name(action)
        .halign(gtk::Align::Center)
        .css_classes(["pill"])
        .build()
}

glib::wrapper! {
    pub struct RecipeList(ObjectSubclass<imp::RecipeList>)
        @extends adw::NavigationPage, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl RecipeList {
    pub fn new(client: &Client) -> Self {
        let page: Self = glib::Object::new();
        page.imp().client.set(client.clone()).expect("the client is only set here");
        page.setup_grid(client);
        page.setup_home(client);
        page.setup_search();
        page.setup_sort();
        client.connect_recipe_changed(&page, |page, _| page.reload());
        client.connect_synced(&page, Self::reload);
        client.connect_status_changed(&page, Self::show_status);
        page.show_status();
        page
    }

    fn client(&self) -> &Client {
        self.imp().client.get().expect("RecipeList::new sets the client")
    }

    /// Las recetas en tarjetas o, con `compact`, en filas de una sola columna.
    fn set_compact(&self, client: &Client, compact: bool) {
        let imp = self.imp();
        imp.grid.set_max_columns(if compact { 1 } else { MAX_COLUMNS });
        imp.clamp.set_maximum_size(if compact { LIST_WIDTH } else { i32::MAX });
        if compact {
            imp.grid.add_css_class("compact");
        } else {
            imp.grid.remove_css_class("compact");
        }
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(move |_, item| {
            if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
                item.set_child(Some(&if compact { RecipeCard::row() } else { RecipeCard::default() }));
            }
        });
        factory.connect_bind(glib::clone!(
            #[weak(rename_to = page)]
            self,
            #[weak]
            client,
            move |_, item| {
                let with_category = !matches!(*page.imp().section.borrow(), Section::Category(_));
                if let Some(item) = item.downcast_ref::<gtk::ListItem>()
                    && let Some(card) = item.child().and_downcast::<RecipeCard>()
                {
                    let Some(recipe) = item.item().and_downcast::<RecipeObject>() else { return };
                    let weak = item.downgrade();
                    card.bind(&client, &recipe, with_category, move |text| {
                        if let Some(item) = weak.upgrade() {
                            item.set_accessible_label(text);
                        }
                    });
                }
            }
        ));
        factory.connect_unbind(|_, item| {
            let item = item.downcast_ref::<gtk::ListItem>();
            if let Some(card) = item.and_then(gtk::ListItem::child).and_downcast::<RecipeCard>() {
                card.unbind();
            }
        });
        imp.grid.set_factory(Some(&factory));
    }

    fn setup_grid(&self, client: &Client) {
        let imp = self.imp();
        self.set_compact(client, settings().boolean("compact"));
        imp.grid.set_model(Some(&gtk::NoSelection::new(Some(imp.model.clone()))));
        imp.grid.connect_activate(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_, position| {
                if let Some(recipe) = page.imp().model.item(position).and_downcast::<RecipeObject>() {
                    page.emit_by_name::<()>("opened", &[&recipe.id()]);
                }
            }
        ));
    }

    fn setup_home(&self, client: &Client) {
        let imp = self.imp();
        let shelves = [
            (&imp.favorites, gettext("Favorites"), Section::Favorites),
            (&imp.newest, gettext("Latest Recipes"), Section::All),
        ];
        for (shelf, title, section) in shelves {
            shelf.setup(client, &title);
            shelf.connect_opened(glib::clone!(
                #[weak(rename_to = page)]
                self,
                move |id| page.emit_by_name::<()>("opened", &[&id])
            ));
            shelf.connect_all(glib::clone!(
                #[weak(rename_to = page)]
                self,
                move || page.emit_by_name::<()>("section", &[&section.key()])
            ));
        }
    }

    /// Inicio, mientras no se busque nada.
    fn at_home(&self) -> bool {
        *self.imp().section.borrow() == Section::Home && self.text().is_empty()
    }

    fn setup_search(&self) {
        let imp = self.imp();
        imp.search.connect_search_changed(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_| {
                page.update_sort_menu();
                page.show_query();
            }
        ));
        imp.search.update_property(&[gtk::accessible::Property::Label(&gettext("Search"))]);
        // Bajar del buscador a los resultados sin soltar el teclado
        imp.search.connect_activate(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_| {
                page.imp().grid.grab_focus();
            }
        ));
    }

    fn setup_sort(&self) {
        let group = gio::SimpleActionGroup::new();
        group.add_action(&settings().create_action("sort"));
        group.add_action(&settings().create_action("compact"));
        let everywhere = gio::ActionEntry::builder("search-everywhere")
            .activate(glib::clone!(
                #[weak(rename_to = page)]
                self,
                move |_, _, _| page.emit_by_name::<()>("opened", &[&""])
            ))
            .build();
        group.add_action_entries([everywhere]);
        self.insert_action_group("list", Some(&group));
        let sort = settings().connect_changed(
            Some("sort"),
            glib::clone!(
                #[weak(rename_to = page)]
                self,
                move |_, _| page.show_query()
            ),
        );
        let compact = settings().connect_changed(
            Some("compact"),
            glib::clone!(
                #[weak(rename_to = page)]
                self,
                move |settings, _| page.set_compact(page.client(), settings.boolean("compact"))
            ),
        );
        let handlers = Cell::new(vec![sort, compact]);
        self.connect_destroy(move |_| {
            for handler in handlers.take() {
                settings().disconnect(handler);
            }
        });
        self.update_sort_menu();
    }

    /// Al buscar, el orden de partida no es el del título: es lo que más se parece.
    fn update_sort_menu(&self) {
        let first = if self.text().is_empty() { gettext("_Title") } else { gettext("Most _Similar") };
        let menu = gio::Menu::new();
        menu.append(Some(&first), Some("list.sort::title"));
        menu.append(Some(&gettext("_Newest First")), Some("list.sort::newest"));
        menu.append(Some(&gettext("_Best Rated")), Some("list.sort::best-rated"));
        self.imp().sort_button.set_menu_model(Some(&menu));
    }

    fn text(&self) -> String {
        self.imp().search.text().trim().to_owned()
    }

    /// Cambia de sección. La búsqueda se queda si `keep_search`.
    pub fn set_section(&self, section: Section, name: &str, keep_search: bool) {
        let imp = self.imp();
        if imp.section.replace(section.clone()) != section {
            // Que cada tarjeta se rehaga para la sección nueva
            imp.model.remove_all();
        }
        self.set_name(name);
        if !keep_search {
            imp.search_bar.set_search_mode(false);
            imp.search.set_text("");
        }
        self.show_query();
    }

    /// El nombre de la sección, que puede llegar después que ella.
    pub fn set_name(&self, name: &str) {
        let imp = self.imp();
        imp.name.replace(name.to_owned());
        self.set_title(name);
        imp.title.set_title(name);
        let placeholder = match *imp.section.borrow() {
            Section::Home | Section::All => gettext("A dish, an ingredient…"),
            // Translators: {section} is the name of a category, for example "Desserts".
            _ => fill(&gettext("Search in {section}"), &[("section", name)]),
        };
        imp.search.set_placeholder_text(Some(&placeholder));
    }

    /// Escribir en cualquier parte de `widget` abre el buscador; con `None`, en ninguna.
    pub fn search_from(&self, widget: Option<&gtk::Widget>) {
        self.imp().search_bar.set_key_capture_widget(widget);
    }

    /// Busca un texto que viene de fuera, como si se hubiera escrito aquí.
    pub fn search_for(&self, text: &str) {
        let imp = self.imp();
        imp.search_bar.set_search_mode(true);
        imp.search.set_text(text);
        imp.search.grab_focus();
        imp.search.set_position(-1);
    }

    pub fn start_search(&self) {
        self.imp().search_bar.set_search_mode(true);
        self.imp().search.grab_focus();
    }

    /// Enseña lo que piden la sección, el buscador y el orden, desde el principio.
    fn show_query(&self) {
        let imp = self.imp();
        let mut query = imp.section.borrow().query();
        query.text = self.text();
        query.sort = match settings().string("sort").as_str() {
            "newest" => Sort::Newest,
            "best-rated" => Sort::BestRated,
            _ => Sort::Title,
        };
        if *imp.query.borrow() != query {
            imp.query.replace(query);
            imp.scrolled.vadjustment().set_value(0.0);
        }
        self.reload();
    }

    /// Vuelve a leer la copia local.
    fn reload(&self) {
        let imp = self.imp();
        let read = |query: &RecipeQuery| {
            self.client().library().list(query).unwrap_or_else(|e| {
                tracing::warn!("could not read the local copy: {e}");
                Default::default()
            })
        };
        let home = self.at_home();
        // En Inicio no se elige ni el orden ni cómo se ven
        imp.sort_button.set_visible(!home);
        imp.compact_button.set_visible(!home);
        let list = if home {
            read(&RecipeQuery { sort: Sort::Newest, ..Default::default() })
        } else {
            read(&imp.query.borrow())
        };
        let count = u32::try_from(list.recipes.len()).unwrap_or(u32::MAX);
        // Cuántas hay no se sabe hasta que hayan llegado todas
        imp.title.set_subtitle(&if list.complete { recipes_count(count) } else { String::new() });
        let page = match (count, list.complete) {
            (0, true) => {
                self.describe_empty();
                "empty"
            }
            (0, false) if self.client().is_offline() => "error",
            (0, false) => "loading",
            _ if home => "home",
            _ => "recipes",
        };
        if home {
            let favorites = read(&RecipeQuery { favorite: true, sort: Sort::Newest, ..Default::default() });
            imp.favorites.show_recipes(favorites.recipes.into_iter().take(HOME_FAVORITES).collect());
            imp.newest.show_recipes(list.recipes.into_iter().take(HOME_NEWEST).collect());
        } else {
            update_model(&imp.model, list.recipes);
        }
        imp.stack.set_visible_child_name(page);
    }

    /// Enseña si hay conexión y si falta algo por mandar.
    fn show_status(&self) {
        let imp = self.imp();
        let status = self.client().status();
        if let Some(reason) = &status.offline {
            imp.error.set_description(Some(&glib::markup_escape_text(reason)));
        }
        // Al volver la conexión, o al perderla, sin recetas todavía
        if matches!(imp.stack.visible_child_name().as_deref(), Some("loading" | "error")) {
            self.reload();
        }
        let notice = notice(&status);
        // El texto se queda mientras se esconde
        if let Some(notice) = &notice {
            imp.banner.set_title(&glib::markup_escape_text(&notice.text));
            imp.banner.set_button_label(Some(&notice.button));
            // Primero sin acción: si no, durante un momento el nombre y el dato no casan
            imp.banner.set_action_name(None);
            imp.banner.set_action_target_value(notice.target.as_ref().map(ToVariant::to_variant).as_ref());
            imp.banner.set_action_name(Some(notice.action));
        }
        // Si no hay nada que ver, ya lo cuenta la página entera
        imp.banner.set_revealed(notice.is_some() && imp.stack.visible_child_name().as_deref() != Some("error"));
    }

    fn describe_empty(&self) {
        let imp = self.imp();
        let searching = !self.text().is_empty();
        let kind = match *imp.section.borrow() {
            _ if searching => Empty::Search,
            Section::Favorites => Empty::Favorites,
            Section::Home | Section::All => Empty::Everything,
            _ => Empty::Section,
        };
        let (icon, title, description) = match kind {
            Empty::Search => ("edit-find-symbolic", gettext("No Recipes Found"), gettext("Try a different search")),
            Empty::Favorites => (
                "recetas-favorite-outline-symbolic",
                gettext("No Favorites Yet"),
                gettext("Press the heart of a recipe and you will have it here"),
            ),
            Empty::Section => ("recetas-recipes-symbolic", gettext("No Recipes Here"), String::new()),
            Empty::Everything => ("recetas-recipes-symbolic", gettext("No Recipes Yet"), String::new()),
        };
        imp.empty.set_icon_name(Some(icon));
        imp.empty.set_title(&title);
        imp.empty.set_description(Some(&description));
        let button = match kind {
            Empty::Search if !matches!(*imp.section.borrow(), Section::Home | Section::All) => {
                Some(pill(&gettext("Search in _All Recipes"), "list.search-everywhere"))
            }
            // Lo único que se puede hacer con un recetario vacío
            Empty::Everything => {
                let button = pill(&gettext("_New Recipe"), "browser.new-recipe");
                button.add_css_class("suggested-action");
                Some(button)
            }
            _ => None,
        };
        imp.empty.set_child(button.as_ref());
    }

    /// Cuántas columnas caben depende de lo que mida como poco una tarjeta (style.css).
    pub fn set_narrow(&self, narrow: bool) {
        self.imp().favorites.set_narrow(narrow);
        self.imp().newest.set_narrow(narrow);
        if narrow {
            self.imp().grid.add_css_class("narrow");
        } else {
            self.imp().grid.remove_css_class("narrow");
        }
    }

    /// Se quiere ver entera una sección de Inicio.
    pub fn connect_section(&self, f: impl Fn(&Self, Section) + 'static) {
        self.connect_closure(
            "section",
            false,
            glib::closure_local!(move |page: &Self, key: &str| f(page, Section::from_key(key))),
        );
    }

    /// Se ha elegido una receta.
    pub fn connect_opened(&self, f: impl Fn(&Self, &str) + 'static) {
        self.connect_closure("opened", false, glib::closure_local!(move |page: &Self, id: &str| f(page, id)));
    }
}

#[cfg(test)]
mod tests {
    use recetas_core::library::{TroubledRecipe, Waiting};
    use recetas_core::outbox::Trouble;

    use super::*;

    #[test]
    fn tells_first_that_there_is_no_connection() {
        assert_eq!(notice(&Status::default()), None);
        let trouble = |id: &str, reason| TroubledRecipe {
            id: id.into(),
            title: format!("Receta {id}"),
            is_new: false,
            trouble: Trouble { reason, detail: None },
        };
        let mut status = Status { offline: Some("x".into()), waiting: Waiting { changes: 2, ..Waiting::default() } };
        status.waiting.troubles.push(trouble("a", Reason::Gone));
        let first = notice(&status).unwrap();
        assert_eq!((first.text.as_str(), first.action), ("No connection: 2 changes will be sent later", "win.refresh"));
        // Sin conexión no se puede decidir; al volver, se cuenta lo que ha pasado
        status.offline = None;
        let gone = notice(&status).unwrap();
        assert_eq!(gone.text, "Someone has deleted “Receta a”, which you had changed");
        assert_eq!((gone.action, gone.target.as_deref()), ("browser.resolve", Some("a")));
        status.waiting.troubles.push(trouble("b", Reason::Changed));
        assert_eq!(notice(&status).unwrap().text, "2 recipes have changes that have not been saved");
    }
}
