//! La barra lateral: todas las recetas, las favoritas, las categorías y las etiquetas.

use std::cell::RefCell;
use std::sync::OnceLock;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use glib::subclass::Signal;
use gtk::{gio, glib};
use recetas_core::model::{Category, Tag};
use recetas_core::query::RecipeQuery;

use crate::i18n::recipes_count;
use crate::widgets::cover::category_icon;

/// Qué recetas se están viendo. Las categorías y las etiquetas llevan su `slug`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Section {
    #[default]
    Home,
    All,
    Favorites,
    Category(String),
    Tag(String),
}

impl Section {
    /// Con qué nombre se recuerda de una vez para otra (clave `section` de GSettings).
    pub fn key(&self) -> String {
        match self {
            Section::Home => "home".to_owned(),
            Section::All => "all".to_owned(),
            Section::Favorites => "favorites".to_owned(),
            Section::Category(slug) => format!("category:{slug}"),
            Section::Tag(slug) => format!("tag:{slug}"),
        }
    }

    pub fn from_key(key: &str) -> Section {
        match key.split_once(':') {
            Some(("category", slug)) => Section::Category(slug.to_owned()),
            Some(("tag", slug)) => Section::Tag(slug.to_owned()),
            _ if key == "favorites" => Section::Favorites,
            _ if key == "home" => Section::Home,
            _ => Section::All,
        }
    }

    pub fn query(&self) -> RecipeQuery {
        let mut query = RecipeQuery::default();
        match self {
            Section::Home | Section::All => {}
            Section::Favorites => query.favorite = true,
            Section::Category(slug) => query.category = Some(slug.clone()),
            Section::Tag(slug) => query.tag = Some(slug.clone()),
        }
        query
    }
}

/// Una fila de la barra lateral.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    section: Section,
    title: String,
    icon: &'static str,
    count: Option<u32>,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Sidebar {
        pub list: adw::Sidebar,
        pub(super) groups: RefCell<Vec<(Option<String>, Vec<Entry>)>>,
        pub selected: RefCell<Section>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Sidebar {
        const NAME: &'static str = "RecetasSidebar";
        type Type = super::Sidebar;
        type ParentType = adw::NavigationPage;
    }

    impl ObjectImpl for Sidebar {
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| vec![Signal::builder("chosen").build()])
        }

        fn constructed(&self) {
            self.parent_constructed();
            let header = adw::HeaderBar::new();
            // Aquí, y no sobre el listado: en una ventana estrecha su cabecera ya va llena
            header.pack_start(
                &gtk::Button::builder()
                    .icon_name("list-add-symbolic")
                    .tooltip_text(gettext("New Recipe"))
                    .action_name("browser.new-recipe")
                    .build(),
            );
            header.pack_end(
                &gtk::MenuButton::builder()
                    .icon_name("open-menu-symbolic")
                    .menu_model(&main_menu())
                    .primary(true)
                    .tooltip_text(gettext("Main Menu"))
                    .build(),
            );
            let view = adw::ToolbarView::new();
            view.add_top_bar(&header);
            view.set_content(Some(&self.list));
            let page = self.obj();
            page.set_title("Coquus");
            page.set_tag(Some("sidebar"));
            page.set_child(Some(&view));
            self.list.connect_activated(glib::clone!(
                #[weak]
                page,
                move |_, index| page.choose(index)
            ));
            page.fill(&[], &[]);
        }
    }

    impl WidgetImpl for Sidebar {}
    impl NavigationPageImpl for Sidebar {}
}

fn main_menu() -> gio::Menu {
    let menu = gio::Menu::new();
    let actions = gio::Menu::new();
    actions.append(Some(&gettext("_Refresh")), Some("win.refresh"));
    // Solo para quien administra: a los demás ni se les enseña
    let manage = gio::MenuItem::new(Some(&gettext("_Categories and Tags…")), Some("win.manage-catalogs"));
    manage.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
    actions.append_item(&manage);
    let users = gio::MenuItem::new(Some(&gettext("Manage _Users")), Some("win.manage-users"));
    users.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
    actions.append_item(&users);
    menu.append_section(None, &actions);
    let application = gio::Menu::new();
    application.append(Some(&gettext("_Preferences")), Some("win.preferences"));
    application.append(Some(&gettext("_Keyboard Shortcuts")), Some("app.shortcuts"));
    application.append(Some(&gettext("_About Coquus")), Some("app.about"));
    menu.append_section(None, &application);
    menu
}

glib::wrapper! {
    pub struct Sidebar(ObjectSubclass<imp::Sidebar>)
        @extends adw::NavigationPage, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for Sidebar {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl Sidebar {
    /// Rehace la lista, si ha cambiado algo. Lo elegido sigue elegido.
    pub fn fill(&self, categories: &[Category], tags: &[Tag]) {
        let entry = |section, title: &str, icon, count| Entry { section, title: title.to_owned(), icon, count };
        let mut groups = vec![(
            None,
            vec![
                entry(Section::Home, &gettext("Home"), "user-home-symbolic", None),
                entry(Section::All, &gettext("All Recipes"), "recetas-recipes-symbolic", None),
                entry(Section::Favorites, &gettext("Favorites"), "recetas-favorite-outline-symbolic", None),
            ],
        )];
        let categories: Vec<_> = categories
            .iter()
            .map(|category| {
                let icon = category_icon(category.icon.as_deref());
                entry(Section::Category(category.slug.clone()), &category.name, icon, category.recipes_count)
            })
            .collect();
        if !categories.is_empty() {
            groups.push((Some(gettext("Categories")), categories));
        }
        // Una etiqueta que ya no lleva ninguna receta no sirve para buscar
        let tags: Vec<_> = tags
            .iter()
            .filter(|tag| tag.recipes_count != Some(0))
            .map(|tag| entry(Section::Tag(tag.slug.clone()), &tag.name, "recetas-tag-symbolic", tag.recipes_count))
            .collect();
        if !tags.is_empty() {
            groups.push((Some(gettext("Tags")), tags));
        }

        let imp = self.imp();
        if *imp.groups.borrow() == groups {
            return;
        }
        let focused = imp.list.focus_child().is_some();
        imp.list.remove_all();
        for (title, entries) in &groups {
            let section = adw::SidebarSection::new();
            section.set_title(title.as_deref());
            for entry in entries {
                section.append(row(entry));
            }
            imp.list.append(section);
        }
        imp.groups.replace(groups);
        self.select(&self.selected());
        if focused {
            self.focus_list();
        }
    }

    /// Lleva el foco a la sección elegida.
    pub fn focus_list(&self) {
        // Con `grab_focus` no entra en las filas
        self.imp().list.child_focus(gtk::DirectionType::TabForward);
    }

    pub fn selected(&self) -> Section {
        self.imp().selected.borrow().clone()
    }

    /// Marca una sección sin avisar.
    pub fn select(&self, section: &Section) {
        self.imp().selected.replace(section.clone());
        let position = self.entries().iter().position(|entry| entry.section == *section);
        self.imp()
            .list
            .set_selected(position.and_then(|p| u32::try_from(p).ok()).unwrap_or(gtk::INVALID_LIST_POSITION));
    }

    /// Cómo se llama una sección. Una que ya no está se queda sin nombre.
    pub fn title_of(&self, section: &Section) -> Option<String> {
        self.entries().into_iter().find(|entry| entry.section == *section).map(|entry| entry.title)
    }

    /// Colapsada, la barra es una página entera, con las filas más grandes.
    pub fn set_page_mode(&self, page: bool) {
        self.imp().list.set_mode(if page { adw::SidebarMode::Page } else { adw::SidebarMode::Sidebar });
    }

    fn entries(&self) -> Vec<Entry> {
        self.imp().groups.borrow().iter().flat_map(|(_, entries)| entries.clone()).collect()
    }

    fn choose(&self, index: u32) {
        if let Some(entry) = self.entries().into_iter().nth(index as usize) {
            self.imp().selected.replace(entry.section);
            self.emit_by_name::<()>("chosen", &[]);
        }
    }

    pub fn connect_chosen(&self, f: impl Fn(&Self) + 'static) {
        self.connect_closure("chosen", false, glib::closure_local!(move |sidebar: &Self| f(sidebar)));
    }
}

fn row(entry: &Entry) -> adw::SidebarItem {
    let item = adw::SidebarItem::builder().title(&entry.title).icon_name(entry.icon);
    match entry.count {
        Some(count) => {
            let label = gtk::Label::builder().label(count.to_string()).css_classes(["dimmed", "numeric"]).build();
            label.update_property(&[gtk::accessible::Property::Label(&recipes_count(count))]);
            item.suffix(&label).build()
        }
        None => item.build(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_every_section() {
        for section in [
            Section::Home,
            Section::All,
            Section::Favorites,
            Section::Category("postres".into()),
            Section::Tag("a:b".into()),
        ] {
            assert_eq!(Section::from_key(&section.key()), section);
        }
        assert_eq!(Section::from_key("algo de otra versión"), Section::All);
    }
}
