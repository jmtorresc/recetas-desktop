//! Lo que la cuenta tiene apuntado de una receta: su valoración, cuándo la ha cocinado y sus notas. Cada
//! cosa se guarda al momento; si el servidor no la acepta, vuelve a como estaba y se avisa.

use std::cell::{OnceCell, RefCell};

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::{gettext, ngettext};
use gtk::{gdk, glib};
use recetas_core::model::{MAX_NOTES, MAX_RATING, Personal, PersonalChange, RecipeSummary};

use crate::client::Client;
use crate::i18n::{explain, fill, long_date, rating_text, today};
use crate::widgets::paragraph;
use crate::window::toast;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct PersonalPanel {
        pub client: OnceCell<Client>,
        /// La receta que se está enseñando.
        pub shown: RefCell<Option<RecipeSummary>>,
        pub stars: RefCell<Vec<gtk::Button>>,
        pub average: gtk::Label,
        pub clear: gtk::Button,
        pub cooked: gtk::ToggleButton,
        pub cooked_mark: gtk::Image,
        pub cooked_text: gtk::Label,
        pub add_notes: gtk::Button,
        pub notes: gtk::Box,
        pub notes_text: gtk::Label,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PersonalPanel {
        const NAME: &'static str = "RecetasPersonalPanel";
        type Type = super::PersonalPanel;
        type ParentType = adw::Bin;
    }

    impl ObjectImpl for PersonalPanel {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().build();
        }
    }

    impl WidgetImpl for PersonalPanel {}
    impl BinImpl for PersonalPanel {}
}

glib::wrapper! {
    pub struct PersonalPanel(ObjectSubclass<imp::PersonalPanel>)
        @extends adw::Bin, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl PersonalPanel {
    pub fn new(client: &Client) -> Self {
        let panel: Self = glib::Object::new();
        assert!(panel.imp().client.set(client.clone()).is_ok(), "the client is only set here");
        panel
    }

    fn client(&self) -> &Client {
        self.imp().client.get().expect("PersonalPanel::new sets the client")
    }

    fn build(&self) {
        let imp = self.imp();
        let first = adw::WrapBox::builder().child_spacing(36).line_spacing(18).align(0.0).build();
        first.append(&self.build_rating());
        first.append(&self.build_cooked());
        imp.add_notes.set_label(&gettext("Add a _Note"));
        imp.add_notes.set_use_underline(true);
        imp.add_notes.set_valign(gtk::Align::Center);
        imp.add_notes.add_css_class("flat");
        imp.add_notes.connect_clicked(glib::clone!(
            #[weak(rename_to = panel)]
            self,
            move |_| panel.edit_notes()
        ));
        first.append(&imp.add_notes);

        let name = gettext("Your Notes");
        let title = gtk::Label::builder().label(&name).xalign(0.0).css_classes(["caption-heading"]).build();
        let edit = gtk::Button::builder()
            .icon_name("document-edit-symbolic")
            .tooltip_text(gettext("Change Your Notes"))
            .css_classes(["flat", "circular"])
            .build();
        edit.connect_clicked(glib::clone!(
            #[weak(rename_to = panel)]
            self,
            move |_| panel.edit_notes()
        ));
        let heading = gtk::Box::builder().spacing(6).build();
        heading.append(&title);
        heading.append(&edit);
        imp.notes_text.set_xalign(0.0);
        imp.notes_text.set_wrap(true);
        imp.notes_text.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        imp.notes_text.set_selectable(true);
        imp.notes_text.add_css_class("recipe-description");
        imp.notes.set_orientation(gtk::Orientation::Vertical);
        imp.notes.append(&heading);
        imp.notes.append(&imp.notes_text);

        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
        content.add_css_class("card");
        content.add_css_class("personal-panel");
        content.append(&first);
        content.append(&imp.notes);
        self.set_child(Some(&content));
        self.set_accessible_role(gtk::AccessibleRole::Group);
        self.update_property(&[gtk::accessible::Property::Label(&gettext("What You Have Noted"))]);
    }

    fn build_rating(&self) -> gtk::Box {
        let imp = self.imp();
        let name = gettext("Your Rating");
        let title = gtk::Label::builder().label(&name).xalign(0.0).css_classes(["caption-heading"]).build();
        imp.average.add_css_class("caption");
        imp.average.add_css_class("dimmed");
        let heading = gtk::Box::builder().spacing(12).build();
        heading.append(&title);
        heading.append(&imp.average);

        let stars = gtk::Box::builder().accessible_role(gtk::AccessibleRole::Group).build();
        stars.update_property(&[gtk::accessible::Property::Label(&name)]);
        for value in 1..=MAX_RATING {
            let count = u32::from(value);
            let label = stars_text(count);
            let star = gtk::Button::builder().tooltip_text(&label).css_classes(["flat", "circular", "star"]).build();
            star.update_property(&[gtk::accessible::Property::Label(&label)]);
            star.connect_clicked(glib::clone!(
                #[weak(rename_to = panel)]
                self,
                move |_| panel.change(PersonalChange::Rating(Some(value)))
            ));
            stars.append(&star);
            imp.stars.borrow_mut().push(star);
        }
        imp.clear.set_label(&gettext("_Remove"));
        imp.clear.set_use_underline(true);
        imp.clear.set_valign(gtk::Align::Center);
        imp.clear.add_css_class("flat");
        imp.clear.connect_clicked(glib::clone!(
            #[weak(rename_to = panel)]
            self,
            move |_| panel.change(PersonalChange::Rating(None))
        ));
        let row = gtk::Box::builder().spacing(6).build();
        row.append(&stars);
        row.append(&imp.clear);

        let rating = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(3).build();
        rating.append(&heading);
        rating.append(&row);
        rating
    }

    fn build_cooked(&self) -> gtk::Box {
        let imp = self.imp();
        imp.cooked_mark.set_icon_name(Some("object-select-symbolic"));
        imp.cooked_mark.set_accessible_role(gtk::AccessibleRole::Presentation);
        let name = gtk::Label::builder().label(gettext("Coo_ked Today")).use_underline(true).build();
        name.set_mnemonic_widget(Some(&imp.cooked));
        let content = gtk::Box::builder().spacing(6).halign(gtk::Align::Center).build();
        content.append(&imp.cooked_mark);
        content.append(&name);
        imp.cooked.set_child(Some(&content));
        imp.cooked.set_valign(gtk::Align::Center);
        imp.cooked.add_css_class("cooked");
        imp.cooked.connect_clicked(glib::clone!(
            #[weak(rename_to = panel)]
            self,
            move |_| panel.toggle_cooked()
        ));
        imp.cooked_text.add_css_class("caption");
        imp.cooked_text.add_css_class("dimmed");
        imp.cooked_text.set_wrap(true);
        // Entero en una línea mientras quepa
        imp.cooked_text.set_natural_wrap_mode(gtk::NaturalWrapMode::None);
        imp.cooked_text.set_xalign(0.0);
        let cooked = gtk::Box::builder().spacing(12).valign(gtk::Align::Center).build();
        cooked.append(&imp.cooked);
        cooked.append(&imp.cooked_text);
        cooked
    }

    /// Enseña lo que la cuenta tiene apuntado de una receta.
    pub fn show(&self, recipe: &RecipeSummary) {
        let imp = self.imp();
        let personal = &recipe.personal;
        for (star, value) in imp.stars.borrow().iter().zip(1..) {
            let on = personal.rating.is_some_and(|rating| value <= rating);
            star.set_icon_name(if on { "starred-symbolic" } else { "non-starred-symbolic" });
            if on {
                star.add_css_class("on");
            } else {
                star.remove_css_class("on");
            }
            let chosen = personal.rating == Some(value);
            let pressed = if chosen { gtk::AccessibleTristate::True } else { gtk::AccessibleTristate::False };
            star.update_state(&[gtk::accessible::State::Pressed(pressed)]);
        }
        // Al llegar a las estrellas se oye cuántas tiene, sin recorrerlas para dar con la pulsada
        if let Some(group) = imp.stars.borrow().first().and_then(|star| star.parent()) {
            let name = gettext("Your Rating");
            let name = match personal.rating {
                Some(rating) => format!("{name}: {}", stars_text(u32::from(rating))),
                None => name,
            };
            group.update_property(&[gtk::accessible::Property::Label(&name)]);
        }
        imp.clear.set_visible(personal.rating.is_some());
        // La media solo dice algo si ha opinado alguien más
        let count = recipe.ratings_count;
        let average = recipe.average_rating.filter(|_| count > u32::from(personal.rating.is_some())).map(|average| {
            // Translators: {average} is a number like 4.3, and {n} how many accounts have rated the recipe.
            let text = ngettext("Average: {average} ({n} rating)", "Average: {average} ({n} ratings)", count);
            fill(&text, &[("average", &rating_text(average)), ("n", &count.to_string())])
        });
        imp.average.set_label(average.as_deref().unwrap_or_default());
        imp.average.set_visible(average.is_some());

        let cooked_today = personal.last_cooked_on.as_deref() == Some(today().as_str());
        imp.cooked.set_active(cooked_today);
        // Pulsado, que no se sepa solo por el color
        imp.cooked_mark.set_visible(cooked_today);
        imp.cooked_text.set_label(&cooked_text(personal, cooked_today));
        // Cuántas veces y cuándo, que van al lado del botón, se oyen con él
        imp.cooked.update_property(&[gtk::accessible::Property::Description(&imp.cooked_text.label())]);
        imp.cooked_text.set_visible(!imp.cooked_text.label().is_empty());

        let notes = personal.notes.as_deref().map(str::trim).filter(|notes| !notes.is_empty());
        imp.notes_text.set_label(notes.unwrap_or_default());
        imp.notes.set_visible(notes.is_some());
        imp.add_notes.set_visible(notes.is_none());
        imp.shown.replace(Some(recipe.clone()));
    }

    /// Guarda un cambio. La ficha lo enseña en cuanto se apunta en la copia local.
    fn change(&self, change: PersonalChange) {
        let Some(id) = self.imp().shown.borrow().as_ref().map(|recipe| recipe.id.clone()) else { return };
        if let Err(e) = self.client().annotate(&id, change) {
            toast(self, &explain(&e));
        }
    }

    fn toggle_cooked(&self) {
        // El día se mira al pulsar: la ficha puede llevar abierta desde ayer
        let day = today();
        let last = self.imp().shown.borrow().as_ref().map(|recipe| recipe.personal.last_cooked_on.clone());
        let Some(last) = last else { return };
        let cooked = last.as_deref() != Some(day.as_str());
        self.change(PersonalChange::Cooked { day, cooked });
    }

    /// Abre un diálogo para escribir las notas. Con cambios, cerrarlo pregunta antes.
    fn edit_notes(&self) {
        let Some(recipe) = self.imp().shown.borrow().clone() else { return };
        let before = recipe.personal.notes.clone().unwrap_or_default().trim().to_owned();
        let name = gettext("Your Notes");
        let text = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .accepts_tab(false)
            .top_margin(12)
            .bottom_margin(12)
            .left_margin(12)
            .right_margin(12)
            .build();
        text.buffer().set_text(&before);
        text.update_property(&[gtk::accessible::Property::Label(&name)]);
        let scrolled = gtk::ScrolledWindow::builder()
            .child(&text)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .min_content_height(180)
            .vexpand(true)
            .css_classes(["card", "notes-field"])
            .build();
        // Translators: {title} is the name of a recipe.
        let about = fill(&gettext("About “{title}”. Only you can see them."), &[("title", &recipe.title)]);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(9)
            .margin_top(6)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        content.append(&scrolled);
        content.append(&paragraph(&about, &["caption", "dimmed"]));
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&content));
        let cancel = gtk::Button::builder().label(gettext("_Cancel")).use_underline(true).build();
        let save = gtk::Button::builder().label(gettext("_Save")).use_underline(true).build();
        save.add_css_class("suggested-action");
        save.set_sensitive(false);
        let header = adw::HeaderBar::builder().show_start_title_buttons(false).show_end_title_buttons(false).build();
        header.pack_start(&cancel);
        header.pack_end(&save);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&toasts));
        let dialog = adw::Dialog::builder().title(&name).content_width(480).child(&view).build();
        dialog.set_focus(Some(&text));

        let written =
            |buffer: &gtk::TextBuffer| buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).trim().to_owned();
        text.buffer().connect_changed(glib::clone!(
            #[weak]
            dialog,
            #[weak]
            save,
            #[strong]
            before,
            move |buffer| {
                let longest = i32::try_from(MAX_NOTES).unwrap_or(i32::MAX);
                if buffer.char_count() > longest {
                    return buffer.delete(&mut buffer.iter_at_offset(longest), &mut buffer.end_iter());
                }
                // Con algo escrito, cerrar pregunta antes
                let changed = written(buffer) != before;
                dialog.set_can_close(!changed);
                save.set_sensitive(changed);
            }
        ));
        dialog.connect_close_attempt(|dialog| {
            let body = gettext("What you have written will be lost");
            let alert = adw::AlertDialog::new(Some(&gettext("Discard Changes?")), Some(&body));
            alert.add_responses(&[("cancel", &gettext("_Keep Editing")), ("discard", &gettext("_Discard"))]);
            alert.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
            alert.set_default_response(Some("cancel"));
            alert.set_close_response("cancel");
            let dialog = dialog.clone();
            glib::spawn_future_local(async move {
                if alert.choose_future(Some(&dialog)).await == "discard" {
                    dialog.force_close();
                }
            });
        });
        cancel.connect_clicked(glib::clone!(
            #[weak]
            dialog,
            move |_| {
                dialog.close();
            }
        ));
        let (client, id) = (self.client().clone(), recipe.id.clone());
        save.connect_clicked(glib::clone!(
            #[weak]
            dialog,
            #[weak]
            text,
            #[weak]
            toasts,
            move |_| {
                let notes = written(&text.buffer());
                if notes == before {
                    return dialog.force_close();
                }
                let change = PersonalChange::Notes(Some(notes).filter(|notes| !notes.is_empty()));
                match client.annotate(&id, change) {
                    Ok(()) => dialog.force_close(),
                    Err(e) => toasts.add_toast(adw::Toast::new(&glib::markup_escape_text(&explain(&e)))),
                }
            }
        ));
        // Ctrl + Intro guarda: Intro a secas es una línea más
        let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        keys.connect_key_pressed(glib::clone!(
            #[weak]
            save,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| {
                let enter = matches!(key, gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter);
                if enter && modifiers.contains(gdk::ModifierType::CONTROL_MASK) {
                    save.emit_clicked();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
        ));
        dialog.add_controller(keys);
        dialog.present(Some(self));
    }
}

fn stars_text(count: u32) -> String {
    fill(&ngettext("{n} star", "{n} stars", count), &[("n", &count.to_string())])
}

/// Cuándo se cocinó por última vez, si no fue hoy, y cuántas veces: «La última vez, el 3 de diciembre de
/// 2026 · 3 veces».
fn cooked_text(personal: &Personal, cooked_today: bool) -> String {
    let last = personal.last_cooked_on.as_deref().filter(|_| !cooked_today).and_then(long_date);
    // Translators: {date} is a day, for example "3 December 2026".
    let last = last.map(|date| fill(&gettext("Last time, on {date}"), &[("date", &date)]));
    let times = personal.times_cooked;
    let times = (times > 0).then(|| fill(&ngettext("{n} time", "{n} times", times), &[("n", &times.to_string())]));
    [last, times].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}
