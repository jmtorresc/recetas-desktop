//! La gestión de las categorías y las etiquetas, para quien administra: añadirlas, cambiarles el nombre,
//! ordenarlas y quitarlas. Cada cambio se envía al momento, y las listas se pintan otra vez con lo que
//! queda en el servidor.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gettextrs::{gettext, ngettext};
use gtk::{gdk, gio, glib};
use recetas_core::library::Library;
use recetas_core::model::{CATEGORY_ICONS, Category, CategoryChange, Tag};
use recetas_core::{Error, Result};

use crate::client::Client;
use crate::i18n::{explain, fill};
use crate::widgets::cover::category_icon;

/// Lo que caben en un nombre (docs/modelo-datos.md).
const MAX_CATEGORY: i32 = 60;
const MAX_TAG: i32 = 40;

struct Manager {
    client: Client,
    dialog: adw::PreferencesDialog,
    categories: adw::PreferencesGroup,
    tags: adw::PreferencesGroup,
    /// Las filas que hay puestas, para quitarlas al pintarlas de nuevo.
    rows: RefCell<Vec<(adw::PreferencesGroup, gtk::Widget)>>,
    /// Las de las categorías, en su orden: al soltar una sobre otra hay que saber cuál es cada una.
    order: RefCell<Vec<(adw::ActionRow, String)>>,
    /// Hay un cambio enviándose: los demás esperan.
    busy: Cell<bool>,
    on_change: Box<dyn Fn()>,
}

/// Abre el diálogo. `on_change` se llama cada vez que cambia algo, para que se vea en el resto.
pub fn present(client: &Client, parent: &impl IsA<gtk::Widget>, on_change: impl Fn() + 'static) {
    let page = |title: String, icon: &str, hint: String| {
        let group = adw::PreferencesGroup::builder().description(hint).build();
        let page = adw::PreferencesPage::builder().title(title).use_underline(true).icon_name(icon).build();
        page.add(&group);
        (page, group)
    };
    let (categories_page, categories) = page(
        gettext("_Categories"),
        "recetas-category-other-symbolic",
        gettext("Each recipe has one. Drag them to change their order."),
    );
    let (tags_page, tags) = page(
        gettext("_Tags"),
        "recetas-tag-symbolic",
        gettext("A recipe can have several. The ones no recipe uses are not shown in the sidebar."),
    );
    let dialog = adw::PreferencesDialog::builder()
        .title(gettext("Categories and Tags"))
        .search_enabled(false)
        .content_height(640)
        .build();
    dialog.add(&categories_page);
    dialog.add(&tags_page);
    let manager = Rc::new(Manager {
        client: client.clone(),
        dialog: dialog.clone(),
        categories,
        tags,
        rows: RefCell::default(),
        order: RefCell::default(),
        busy: Cell::default(),
        on_change: Box::new(on_change),
    });
    manager.fill();
    // Las filas no sujetan a quien las lleva: lo sujeta el diálogo, hasta que se cierra
    let alive = RefCell::new(Some(manager));
    dialog.connect_closed(move |_| drop(alive.take()));
    dialog.present(Some(parent));
}

impl Manager {
    /// Pinta las dos listas con lo que hay en la copia local.
    fn fill(self: &Rc<Self>) {
        for (group, row) in self.rows.take() {
            group.remove(&row);
        }
        let library = self.client.library();
        let warn = |e| tracing::warn!("could not read the local copy: {e}");
        let categories = library.categories().map_err(warn).unwrap_or_default();
        let mut order = Vec::new();
        for (index, category) in categories.iter().enumerate() {
            let row = self.category_row(category, index, categories.len());
            order.push((row.clone(), category.id.clone()));
            self.add(&self.categories, &row);
        }
        self.order.replace(order);
        let new = self.new_row(&gettext("_New Category"), MAX_CATEGORY, |library, name| async move {
            library.add_category(&name, None).await
        });
        self.add(&self.categories, &new);
        for tag in library.tags().map_err(warn).unwrap_or_default() {
            self.add(&self.tags, &self.tag_row(&tag));
        }
        let new =
            self.new_row(&gettext("New T_ag"), MAX_TAG, |library, name| async move { library.add_tag(&name).await });
        self.add(&self.tags, &new);
    }

    fn add(&self, group: &adw::PreferencesGroup, row: &impl IsA<gtk::Widget>) {
        group.add(row);
        self.rows.borrow_mut().push((group.clone(), row.clone().upcast()));
    }

    /// Envía un cambio y, al acabar, pinta lo que haya quedado. Si no sale bien, dice por qué.
    fn run<F>(self: &Rc<Self>, work: impl FnOnce(Arc<Library>) -> F + 'static)
    where
        F: Future<Output = Result<()>> + Send + 'static,
    {
        if self.busy.replace(true) {
            return;
        }
        let manager = Rc::clone(self);
        glib::spawn_future_local(async move {
            let result = manager.client.request(work).await;
            manager.busy.set(false);
            match result {
                Ok(()) => (manager.on_change)(),
                Err(Error::SignedOut) => return,
                Err(e) => manager.dialog.add_toast(adw::Toast::new(&glib::markup_escape_text(&explain(&e)))),
            }
            manager.fill();
        });
    }

    /// Pregunta por un nombre nuevo y sigue con `rename`.
    fn ask_for_name<F>(
        self: &Rc<Self>,
        heading: &str,
        before: &str,
        longest: i32,
        rename: impl FnOnce(Arc<Library>, String) -> F + 'static,
    ) where
        F: Future<Output = Result<()>> + Send + 'static,
    {
        let entry = gtk::Entry::builder().text(before).activates_default(true).max_length(longest).build();
        entry.update_property(&[gtk::accessible::Property::Label(&gettext("Name"))]);
        let dialog = adw::AlertDialog::new(Some(heading), None);
        dialog.set_extra_child(Some(&entry));
        dialog.add_responses(&[("cancel", &gettext("_Cancel")), ("rename", &gettext("_Rename"))]);
        dialog.set_response_appearance("rename", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("rename"));
        dialog.set_close_response("cancel");
        dialog.set_focus(Some(&entry));
        // Hasta que haya otro nombre no hay nada que cambiar
        dialog.set_response_enabled("rename", false);
        let (manager, before) = (Rc::clone(self), before.to_owned());
        entry.connect_changed(glib::clone!(
            #[weak]
            dialog,
            move |entry| {
                let text = entry.text();
                let name = text.trim();
                dialog.set_response_enabled("rename", !name.is_empty() && name != before);
            }
        ));
        glib::spawn_future_local(async move {
            if dialog.choose_future(Some(&manager.dialog)).await != "rename" {
                return;
            }
            let name = entry.text().trim().to_owned();
            manager.run(move |library| rename(library, name));
        });
    }

    /// El menú de una fila, con lo que se puede hacer con ella.
    fn row_menu(items: &[(String, &str, gio::SimpleAction)]) -> gtk::MenuButton {
        let (actions, menu) = (gio::SimpleActionGroup::new(), gio::Menu::new());
        for (label, name, action) in items {
            actions.add_action(action);
            menu.append(Some(label), Some(&format!("row.{name}")));
        }
        let button = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text(gettext("Row Menu"))
            .menu_model(&menu)
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        button.insert_action_group("row", Some(&actions));
        button
    }

    /// Una acción del menú de una fila.
    fn action(self: &Rc<Self>, name: &str, act: impl Fn(&Rc<Manager>) + 'static) -> gio::SimpleAction {
        let action = gio::SimpleAction::new(name, None);
        let manager = Rc::downgrade(self);
        action.connect_activate(move |_, _| {
            if let Some(manager) = manager.upgrade() {
                act(&manager);
            }
        });
        action
    }

    /// La fila en la que se escribe una categoría o una etiqueta nueva.
    fn new_row<F>(
        self: &Rc<Self>,
        title: &str,
        longest: i32,
        add: impl Fn(Arc<Library>, String) -> F + Clone + 'static,
    ) -> adw::EntryRow
    where
        F: Future<Output = Result<()>> + Send + 'static,
    {
        let row = adw::EntryRow::builder()
            .title(title)
            .use_underline(true)
            .show_apply_button(true)
            .max_length(longest)
            .build();
        let manager = Rc::downgrade(self);
        row.connect_apply(move |row| {
            let (Some(manager), name) = (manager.upgrade(), row.text().trim().to_owned()) else { return };
            if !name.is_empty() {
                let add = add.clone();
                manager.run(move |library| add(library, name));
            }
        });
        row
    }

    fn category_row(self: &Rc<Self>, category: &Category, index: usize, total: usize) -> adw::ActionRow {
        let (id, name) = (category.id.clone(), category.name.clone());
        let heading = gettext("Rename Category");
        let rename = glib::clone!(
            #[strong]
            id,
            #[strong]
            name,
            #[strong]
            heading,
            move |manager: &Rc<Manager>| {
                let id = id.clone();
                manager.ask_for_name(&heading, &name, MAX_CATEGORY, move |library, name| async move {
                    let change = CategoryChange { name: Some(name), ..CategoryChange::default() };
                    library.change_category(&id, &change).await
                });
            }
        );
        let moved = |to: Option<usize>| {
            let id = id.clone();
            move |manager: &Rc<Manager>| {
                if let Some(to) = to {
                    let id = id.clone();
                    manager.run(move |library| async move { library.move_category(&id, to).await });
                }
            }
        };
        let (up, down) = (index.checked_sub(1), Some(index + 1).filter(|to| *to < total));
        let count = category.recipes_count.unwrap_or(0);
        let consequence = match count {
            0 => gettext("No recipe has it"),
            _ => {
                // Translators: what happens to the recipes of a category that is deleted.
                let text = ngettext(
                    "The recipe that has it will be left without a category",
                    "The {n} recipes that have it will be left without a category",
                    count,
                );
                fill(&text, &[("n", &count.to_string())])
            }
        };
        let delete =
            glib::clone!(
                #[strong]
                id,
                #[strong]
                name,
                move |manager: &Rc<Manager>| {
                    let id = id.clone();
                    manager.ask_to_delete(&name, &consequence, move |library| async move {
                        library.delete_category(&id).await
                    });
                }
            );
        let actions = [
            (gettext("_Rename…"), "rename", self.action("rename", rename.clone())),
            (gettext("Move _Up"), "up", self.action("up", moved(up))),
            (gettext("Move _Down"), "down", self.action("down", moved(down))),
            (gettext("De_lete…"), "delete", self.action("delete", delete)),
        ];
        actions[1].2.set_enabled(up.is_some());
        actions[2].2.set_enabled(down.is_some());

        let row = adw::ActionRow::builder().title(&name).use_markup(false).activatable(true).build();
        let manager = Rc::downgrade(self);
        row.connect_activated(move |_| {
            if let Some(manager) = manager.upgrade() {
                rename(&manager);
            }
        });
        let handle = gtk::Image::builder()
            .icon_name("list-drag-handle-symbolic")
            .tooltip_text(gettext("Drag to Reorder"))
            .css_classes(["drag-handle", "dimmed"])
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        handle.set_cursor_from_name(Some("grab"));
        let icon = gtk::MenuButton::builder()
            .icon_name(category_icon(category.icon.as_deref()))
            .tooltip_text(gettext("Change the Icon"))
            .valign(gtk::Align::Center)
            .popover(&self.icon_chooser(&id, category.icon.as_deref()))
            .css_classes(["flat"])
            .build();
        // El último que se pone va delante: el asa, a la izquierda del todo
        row.add_prefix(&icon);
        row.add_prefix(&handle);
        row.add_suffix(&count_label(category.recipes_count));
        row.add_suffix(&Self::row_menu(&actions));

        // Lo que viaja es la fila, no un texto: un campo de texto lo escribiría
        let drag = gtk::DragSource::builder().actions(gdk::DragAction::MOVE).build();
        drag.connect_prepare(glib::clone!(
            #[weak]
            row,
            #[upgrade_or]
            None,
            move |_, _, _| Some(gdk::ContentProvider::for_value(&row.to_value()))
        ));
        drag.connect_drag_begin(glib::clone!(
            #[weak]
            row,
            move |drag, _| drag.set_icon(Some(&gtk::WidgetPaintable::new(Some(&row))), 0, 0)
        ));
        handle.add_controller(drag);
        let drop = gtk::DropTarget::new(adw::ActionRow::static_type(), gdk::DragAction::MOVE);
        let manager = Rc::downgrade(self);
        drop.connect_drop(move |_, value, _, _| {
            let (Some(manager), Ok(dragged)) = (manager.upgrade(), value.get::<adw::ActionRow>()) else { return false };
            let dragged = manager.order.borrow().iter().find(|(row, _)| *row == dragged).map(|(_, id)| id.clone());
            let Some(dragged) = dragged else { return false };
            manager.run(move |library| async move { library.move_category(&dragged, index).await });
            true
        });
        row.add_controller(drop);
        row.add_css_class("catalog-row");
        row
    }

    /// Los iconos que conocen todas las aplicaciones, y el de las que no tienen uno propio.
    fn icon_chooser(self: &Rc<Self>, id: &str, current: Option<&str>) -> gtk::Popover {
        let names = [
            gettext("Appetizers"),
            gettext("First Courses"),
            gettext("Meat"),
            gettext("Fish"),
            gettext("Desserts"),
            gettext("Drinks"),
            gettext("Sauces"),
            gettext("Side Dishes"),
            gettext("Other"),
        ];
        let icons = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .min_children_per_line(3)
            .max_children_per_line(3)
            .build();
        let popover = gtk::Popover::builder().child(&icons).build();
        let keys = CATEGORY_ICONS.iter().map(|key| Some(*key)).chain([None]);
        for (key, name) in keys.zip(names) {
            let chosen = key == current.filter(|icon| CATEGORY_ICONS.contains(icon));
            let button = gtk::ToggleButton::builder()
                .icon_name(category_icon(key))
                .tooltip_text(name)
                .active(chosen)
                .css_classes(["flat"])
                .build();
            let (manager, id) = (Rc::downgrade(self), id.to_owned());
            button.connect_clicked(glib::clone!(
                #[weak]
                popover,
                move |button| {
                    popover.popdown();
                    if chosen {
                        return button.set_active(true);
                    }
                    let Some(manager) = manager.upgrade() else { return };
                    let id = id.clone();
                    let change = CategoryChange { icon: Some(key.map(str::to_owned)), ..CategoryChange::default() };
                    manager.run(move |library| async move { library.change_category(&id, &change).await });
                }
            ));
            icons.append(&button);
        }
        popover
    }

    fn tag_row(self: &Rc<Self>, tag: &Tag) -> adw::ActionRow {
        let (id, name) = (tag.id.clone(), tag.name.clone());
        let heading = gettext("Rename Tag");
        let rename = glib::clone!(
            #[strong]
            id,
            #[strong]
            name,
            #[strong]
            heading,
            move |manager: &Rc<Manager>| {
                let id = id.clone();
                manager.ask_for_name(&heading, &name, MAX_TAG, move |library, name| async move {
                    library.rename_tag(&id, &name).await
                });
            }
        );
        let count = tag.recipes_count.unwrap_or(0);
        let consequence = match count {
            0 => gettext("No recipe has it"),
            _ => {
                // Translators: what happens to the recipes of a tag that is deleted.
                let text =
                    ngettext("The recipe that has it will lose it", "The {n} recipes that have it will lose it", count);
                fill(&text, &[("n", &count.to_string())])
            }
        };
        let delete = glib::clone!(
            #[strong]
            name,
            move |manager: &Rc<Manager>| {
                let id = id.clone();
                manager.ask_to_delete(&name, &consequence, move |library| async move { library.delete_tag(&id).await });
            }
        );
        let actions = [
            (gettext("_Rename…"), "rename", self.action("rename", rename.clone())),
            (gettext("De_lete…"), "delete", self.action("delete", delete)),
        ];
        let row = adw::ActionRow::builder().title(&name).use_markup(false).activatable(true).build();
        let manager = Rc::downgrade(self);
        row.connect_activated(move |_| {
            if let Some(manager) = manager.upgrade() {
                rename(&manager);
            }
        });
        row.add_suffix(&count_label(tag.recipes_count));
        row.add_suffix(&Self::row_menu(&actions));
        row
    }

    /// Pregunta antes de quitar algo que usan las recetas: no se puede deshacer.
    fn ask_to_delete<F>(
        self: &Rc<Self>,
        name: &str,
        consequence: &str,
        delete: impl FnOnce(Arc<Library>) -> F + 'static,
    ) where
        F: Future<Output = Result<()>> + Send + 'static,
    {
        let heading = fill(&gettext("Delete “{title}”?"), &[("title", name)]);
        let dialog = adw::AlertDialog::new(Some(&heading), Some(consequence));
        dialog.add_responses(&[("cancel", &gettext("_Cancel")), ("delete", &gettext("_Delete"))]);
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let manager = Rc::clone(self);
        glib::spawn_future_local(async move {
            if dialog.choose_future(Some(&manager.dialog)).await == "delete" {
                manager.run(delete);
            }
        });
    }
}

/// Cuántas recetas la usan, al final de la fila.
fn count_label(count: Option<u32>) -> gtk::Label {
    let text = count.map(|count| count.to_string()).unwrap_or_default();
    let label =
        gtk::Label::builder().label(&text).valign(gtk::Align::Center).css_classes(["dimmed", "numeric"]).build();
    if let Some(count) = count {
        let recipes = fill(&ngettext("{n} recipe", "{n} recipes", count), &[("n", &count.to_string())]);
        label.set_tooltip_text(Some(&recipes));
        label.update_property(&[gtk::accessible::Property::Label(&recipes)]);
    }
    label
}
