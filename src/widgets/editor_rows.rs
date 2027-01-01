//! Una lista del editor, de ingredientes o de pasos: una fila por cada uno, que se escribe, se arrastra por
//! su asa y se mueve o se quita desde su menú o con el teclado. La lista no guarda nada: enseña las filas
//! que le dan y avisa de lo que se hace con cada una.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gettextrs::gettext;
use gtk::{gdk, gio, glib};
use recetas_core::form::{MAX_ALT, MAX_GROUP, MAX_LINE, MAX_STEP};

use crate::i18n::fill;

/// Lo que lleva una lista.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Ingredients,
    Steps,
    /// Las fotos: cada fila lleva la suya delante y se escribe qué se ve en ella.
    Photos,
}

/// Una fila, como hay que enseñarla.
pub struct RowData {
    pub key: String,
    pub text: String,
    /// El nombre de un grupo de ingredientes («Para la masa»).
    pub group: bool,
    /// Lo que va delante del texto: la foto, o que se está subiendo.
    pub prefix: Option<gtk::Widget>,
}

/// Lo que se ha hecho con una fila.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// Se ha escrito en ella.
    Text(String),
    /// Intro: hace falta otra debajo.
    Next,
    /// Retroceso en una fila vacía.
    Erase,
    /// El foco se ha ido a otro sitio.
    Done,
    /// Subirla o bajarla.
    MoveBy(isize),
    /// Se ha soltado sobre ella otra fila de la lista.
    Take(String),
    /// Varias líneas de golpe: pegadas en ella (`replace`) o soltadas encima.
    Paste {
        text: String,
        replace: bool,
    },
    Remove,
}

struct RowView {
    key: String,
    row: gtk::ListBoxRow,
    editor: Editor,
}

enum Editor {
    Line(gtk::Entry),
    Paragraph(gtk::TextView),
}

impl Editor {
    fn widget(&self) -> &gtk::Widget {
        match self {
            Editor::Line(entry) => entry.upcast_ref(),
            Editor::Paragraph(view) => view.upcast_ref(),
        }
    }

    /// Lleva el foco a la fila, con el cursor al final.
    fn focus(&self) {
        match self {
            Editor::Line(entry) => {
                entry.grab_focus_without_selecting();
                entry.set_position(-1);
            }
            Editor::Paragraph(view) => {
                view.grab_focus();
                view.buffer().place_cursor(&view.buffer().end_iter());
            }
        }
    }
}

/// Quien lleva el formulario: recibe la clave de la fila y lo que se ha hecho con ella.
type OnRequest = Box<dyn Fn(&str, Request)>;

pub struct RowList {
    kind: Kind,
    list: gtk::ListBox,
    rows: RefCell<Vec<RowView>>,
    /// La fila en la que se está escribiendo.
    focused: RefCell<Option<String>>,
    /// Se están poniendo las filas: nadie ha escrito nada.
    filling: Cell<bool>,
    on_request: OnRequest,
}

impl RowList {
    /// `on_request` recibe la clave de la fila y lo que se ha hecho con ella.
    pub fn new(kind: Kind, on_request: impl Fn(&str, Request) + 'static) -> Rc<RowList> {
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        list.add_css_class("editor-rows");
        Rc::new(RowList {
            kind,
            list,
            rows: RefCell::default(),
            focused: RefCell::default(),
            filling: Cell::default(),
            on_request: Box::new(on_request),
        })
    }

    /// La lista. Lo que se le añada por fuera va siempre detrás de las filas.
    pub fn widget(&self) -> &gtk::ListBox {
        &self.list
    }

    /// Enseña estas filas. El foco va a `focus` o, si no se dice, se queda en la fila que lo tenía.
    pub fn show(self: &Rc<Self>, rows: &[RowData], focus: Option<&str>) {
        let had_focus = self.list.focus_child().is_some();
        let keep = focus.map(str::to_owned).or_else(|| self.focused.borrow().clone().filter(|_| had_focus));
        self.filling.set(true);
        for view in self.rows.take() {
            self.list.remove(&view.row);
        }
        let mut number = 0;
        let views: Vec<RowView> = rows
            .iter()
            .zip(0..)
            .map(|(data, position)| {
                number += usize::from(!data.group);
                let view = self.build(data, number, rows.len());
                self.list.insert(&view.row, position);
                view
            })
            .collect();
        self.rows.replace(views);
        self.filling.set(false);
        if let Some(key) = keep {
            self.focus(&key);
        }
    }

    pub fn focus(&self, key: &str) {
        if let Some(view) = self.rows.borrow().iter().find(|view| view.key == key) {
            view.editor.focus();
        }
    }

    /// Señala una fila que la API no acepta, con el motivo. Dice si es de esta lista.
    pub fn set_error(&self, key: &str, message: &str) -> bool {
        let rows = self.rows.borrow();
        let Some(view) = rows.iter().find(|view| view.key == key) else { return false };
        view.row.add_css_class("error");
        view.editor.widget().set_tooltip_text(Some(message));
        true
    }

    pub fn clear_errors(&self) {
        for view in self.rows.borrow().iter() {
            view.row.remove_css_class("error");
            view.editor.widget().set_tooltip_text(None);
        }
    }

    /// Avisa de lo que se ha hecho. Lo que cambia las filas espera a que acabe quien lo ha pedido, que
    /// puede ser una de ellas.
    fn request(self: &Rc<Self>, key: &str, request: Request) {
        if self.filling.get() {
            return;
        }
        if matches!(request, Request::Text(_)) {
            return (self.on_request)(key, request);
        }
        let (list, key) = (Rc::downgrade(self), key.to_owned());
        glib::idle_add_local_once(move || {
            if let Some(list) = list.upgrade() {
                (list.on_request)(&key, request);
            }
        });
    }

    fn build(self: &Rc<Self>, data: &RowData, number: usize, total: usize) -> RowView {
        let handle = gtk::Image::builder()
            .icon_name("list-drag-handle-symbolic")
            .tooltip_text(gettext("Drag to Reorder"))
            .valign(gtk::Align::Center)
            .css_classes(["drag-handle", "dimmed"])
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        handle.set_cursor_from_name(Some("grab"));
        let content = gtk::Box::builder().spacing(6).build();
        content.append(&handle);
        let number = number.to_string();
        let editor = match self.kind {
            Kind::Steps => {
                let label = gtk::Label::builder().label(format!("{number}.")).valign(gtk::Align::Start).build();
                label.add_css_class("step-order");
                label.add_css_class("numeric");
                content.append(&label);
                self.paragraph(data, &fill(&gettext("Step {n}"), &[("n", &number)]))
            }
            Kind::Ingredients if data.group => {
                self.line(data, &gettext("Group, like “For the dough”"), &gettext("Group of ingredients"), MAX_GROUP)
            }
            Kind::Ingredients => {
                let name = fill(&gettext("Ingredient {n}"), &[("n", &number)]);
                self.line(data, &gettext("An ingredient, like “200 g of flour”"), &name, MAX_LINE)
            }
            Kind::Photos => {
                if let Some(prefix) = &data.prefix {
                    content.append(prefix);
                }
                let name = fill(&gettext("What photo {n} shows"), &[("n", &number)]);
                self.line(data, &gettext("What it shows, like “Fresh out of the oven”"), &name, MAX_ALT)
            }
        };
        content.append(editor.widget());
        content.append(&self.menu(&data.key, total));
        let row = gtk::ListBoxRow::builder().child(&content).activatable(false).focusable(false).build();
        row.add_css_class("editor-row");
        if data.group {
            row.add_css_class("group");
        }
        Self::add_drag(&handle, &row);
        self.add_drop(&row, &data.key);
        self.add_keys(&editor, &data.key);
        RowView { key: data.key.clone(), row, editor }
    }

    /// Una fila de una sola línea: un ingrediente o el nombre de un grupo.
    fn line(self: &Rc<Self>, data: &RowData, hint: &str, name: &str, longest: usize) -> Editor {
        let entry = gtk::Entry::builder()
            .text(data.text.as_str())
            .placeholder_text(hint)
            .has_frame(false)
            .hexpand(true)
            .max_length(i32::try_from(longest).unwrap_or(0))
            .build();
        entry.update_property(&[gtk::accessible::Property::Label(name)]);
        let (list, key) = (Rc::downgrade(self), data.key.clone());
        entry.connect_changed(glib::clone!(
            #[strong]
            key,
            #[strong]
            list,
            move |entry| {
                let (Some(list), text) = (list.upgrade(), entry.text()) else { return };
                // Una lista pegada entera: cada línea va a su fila
                let request = if text.trim().contains('\n') {
                    Request::Paste { text: text.into(), replace: true }
                } else {
                    Request::Text(text.into())
                };
                list.request(&key, request);
            }
        ));
        entry.connect_activate(move |_| {
            if let Some(list) = list.upgrade() {
                list.request(&key, Request::Next);
            }
        });
        Editor::Line(entry)
    }

    /// Una fila que crece con lo que se escribe: un paso.
    fn paragraph(self: &Rc<Self>, data: &RowData, name: &str) -> Editor {
        let view = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .accepts_tab(false)
            .hexpand(true)
            .top_margin(13)
            .bottom_margin(13)
            .build();
        view.buffer().set_text(&data.text);
        view.update_property(&[gtk::accessible::Property::Label(name)]);
        let (list, key) = (Rc::downgrade(self), data.key.clone());
        view.buffer().connect_changed(move |buffer| {
            let Some(list) = list.upgrade() else { return };
            // Lo que no cabe en un paso no se llega a escribir
            let longest = i32::try_from(MAX_STEP).unwrap_or(i32::MAX);
            if buffer.char_count() > longest {
                return buffer.delete(&mut buffer.iter_at_offset(longest), &mut buffer.end_iter());
            }
            let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
            let request = if text.trim().contains('\n') {
                Request::Paste { text: text.into(), replace: true }
            } else {
                Request::Text(text.into())
            };
            list.request(&key, request);
        });
        Editor::Paragraph(view)
    }

    /// Subir, bajar y quitar: lo mismo que se hace arrastrando o con el teclado.
    fn menu(self: &Rc<Self>, key: &str, total: usize) -> gtk::MenuButton {
        let actions = gio::SimpleActionGroup::new();
        let requests = [("up", Request::MoveBy(-1)), ("down", Request::MoveBy(1)), ("remove", Request::Remove)];
        for (name, request) in requests {
            let action = gio::SimpleAction::new(name, None);
            let (list, key) = (Rc::downgrade(self), key.to_owned());
            action.connect_activate(move |_, _| {
                if let Some(list) = list.upgrade() {
                    list.request(&key, request.clone());
                }
            });
            actions.add_action(&action);
        }
        let menu = gio::Menu::new();
        if total > 1 {
            menu.append(Some(&gettext("Move _Up")), Some("row.up"));
            menu.append(Some(&gettext("Move _Down")), Some("row.down"));
        }
        menu.append(Some(&gettext("_Remove")), Some("row.remove"));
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

    /// La fila se lleva por su asa, y lo que se ve al arrastrarla es ella misma. Lo que viaja es la fila,
    /// no un texto: así no la acepta el campo de otra fila, que la escribiría.
    fn add_drag(handle: &gtk::Image, row: &gtk::ListBoxRow) {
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
            move |drag, _| {
                drag.set_icon(Some(&gtk::WidgetPaintable::new(Some(&row))), 0, 0);
                row.add_css_class("dragged");
            }
        ));
        drag.connect_drag_end(glib::clone!(
            #[weak]
            row,
            move |_, _, _| row.remove_css_class("dragged")
        ));
        handle.add_controller(drag);
    }

    /// Sobre una fila se suelta otra de su lista, que ocupa su sitio, o un texto traído de otra aplicación.
    fn add_drop(self: &Rc<Self>, row: &gtk::ListBoxRow, key: &str) {
        let drop = gtk::DropTarget::new(glib::Type::INVALID, gdk::DragAction::MOVE | gdk::DragAction::COPY);
        drop.set_types(&[gtk::ListBoxRow::static_type(), glib::Type::STRING]);
        let (list, key) = (Rc::downgrade(self), key.to_owned());
        drop.connect_drop(move |_, value, _, _| {
            let Some(list) = list.upgrade() else { return false };
            let request = if let Ok(dragged) = value.get::<gtk::ListBoxRow>() {
                // Una fila de la otra lista no pinta nada aquí
                let dragged = list.rows.borrow().iter().find(|view| view.row == dragged).map(|view| view.key.clone());
                let Some(dragged) = dragged else { return false };
                Request::Take(dragged)
            } else {
                match value.get::<String>() {
                    Ok(text) if !text.trim().is_empty() => Request::Paste { text, replace: false },
                    _ => return false,
                }
            };
            list.request(&key, request);
            true
        });
        row.add_controller(drop);
    }

    fn add_keys(self: &Rc<Self>, editor: &Editor, key: &str) {
        let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        let (list, row) = (Rc::downgrade(self), key.to_owned());
        // El campo no se captura: lo da quien avisa. Si no, se sujetaría a sí mismo y no se liberaría nunca
        keys.connect_key_pressed(move |keys, pressed, _, modifiers| {
            let (Some(list), Some(widget)) = (list.upgrade(), keys.widget()) else { return glib::Propagation::Proceed };
            let alt = modifiers.contains(gdk::ModifierType::ALT_MASK);
            let paragraph = widget.downcast_ref::<gtk::TextView>();
            let empty = match paragraph {
                Some(view) => view.buffer().char_count() == 0,
                None => widget.downcast_ref::<gtk::Entry>().is_some_and(|entry| entry.text().is_empty()),
            };
            let request = match pressed {
                gdk::Key::Up if alt => Request::MoveBy(-1),
                gdk::Key::Down if alt => Request::MoveBy(1),
                gdk::Key::BackSpace if empty => Request::Erase,
                // En un paso, Intro no parte la línea: empieza el siguiente
                gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter if paragraph.is_some() => Request::Next,
                _ => return glib::Propagation::Proceed,
            };
            list.request(&row, request);
            glib::Propagation::Stop
        });
        editor.widget().add_controller(keys);

        let focus = gtk::EventControllerFocus::new();
        let (list, row) = (Rc::downgrade(self), key.to_owned());
        focus.connect_enter(glib::clone!(
            #[strong]
            list,
            #[strong]
            row,
            move |_| {
                if let Some(list) = list.upgrade() {
                    list.focused.replace(Some(row.clone()));
                }
            }
        ));
        focus.connect_leave(move |_| {
            if let Some(list) = list.upgrade() {
                list.request(&row, Request::Done);
            }
        });
        editor.widget().add_controller(focus);
    }
}
