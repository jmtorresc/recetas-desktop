//! Las piezas de la interfaz. Se construyen en código (Desktop/README.md).

pub mod browser;
pub mod catalogs_dialog;
pub mod cook_page;
pub mod cover;
pub mod editor_page;
pub mod editor_rows;
pub mod ingredient_list;
pub mod login_page;
pub mod personal_panel;
pub mod photo_viewer;
pub mod preferences;
pub mod recipe_card;
pub mod recipe_list;
pub mod recipe_page;
pub mod shelf;
pub mod sidebar;
pub mod step_list;
pub mod timer_bar;
pub mod unsaved;
pub mod zoom_picture;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;

/// Lo que tarda en salir la rueda de una espera.
const PATIENCE: Duration = Duration::from_secs(1);

/// Si se ha pedido reducir el movimiento, en Configuración → Accesibilidad. GTK y libadwaita ya lo
/// tienen en cuenta en lo suyo; aquí se mira donde es la aplicación la que elige que algo se deslice.
pub fn reduced_motion() -> bool {
    gtk::Settings::default()
        .is_some_and(|settings| settings.gtk_interface_reduced_motion() == gtk::ReducedMotion::Reduce)
}

/// La rueda de una espera. No sale hasta que la espera se nota: lo que llega enseguida no parpadea.
pub fn waiting() -> gtk::Revealer {
    let spinner = adw::Spinner::builder().width_request(32).height_request(32).build();
    let revealer = gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::Crossfade)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .child(&spinner)
        .build();
    let count: Rc<RefCell<Option<glib::JoinHandle<()>>>> = Rc::default();
    revealer.connect_map(glib::clone!(
        #[strong]
        count,
        move |revealer| {
            let revealer = revealer.downgrade();
            let wait = glib::spawn_future_local(async move {
                glib::timeout_future(PATIENCE).await;
                if let Some(revealer) = revealer.upgrade() {
                    revealer.set_reveal_child(true);
                }
            });
            if let Some(before) = count.replace(Some(wait)) {
                before.abort();
            }
        }
    ));
    revealer.connect_unmap(move |revealer| {
        if let Some(wait) = count.take() {
            wait.abort();
        }
        revealer.set_reveal_child(false);
    });
    revealer
}

/// Un texto que ocupa las líneas que haga falta.
pub fn paragraph(text: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .yalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .natural_wrap_mode(gtk::NaturalWrapMode::None)
        .css_classes(classes)
        .build()
}

pub fn heading(text: &str, class: &str, level: i32) -> gtk::Label {
    let label = paragraph(text, &[class]);
    label.set_accessible_role(gtk::AccessibleRole::Heading);
    label.update_property(&[gtk::accessible::Property::Level(level)]);
    label
}

/// Llama a `f` al empezar a cumplirse el ancho de `breakpoint` y al dejar de cumplirse.
pub fn on_breakpoint<W: IsA<gtk::Widget>>(
    breakpoint: &adw::Breakpoint,
    widget: &W,
    f: impl Fn(&W, bool) + Clone + 'static,
) {
    let (weak, apply) = (widget.downgrade(), f.clone());
    breakpoint.connect_apply(move |_| {
        if let Some(widget) = weak.upgrade() {
            apply(&widget, true);
        }
    });
    let weak: glib::WeakRef<W> = widget.downgrade();
    breakpoint.connect_unapply(move |_| {
        if let Some(widget) = weak.upgrade() {
            f(&widget, false);
        }
    });
}
