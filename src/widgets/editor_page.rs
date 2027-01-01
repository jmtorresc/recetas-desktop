//! El editor de una receta: una nueva, la que se cambia o una copia de otra. Lo que se escribe está
//! siempre en el formulario del núcleo (`RecipeForm`), y las listas se pintan desde él.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use glib::subclass::Signal;
use gtk::{gdk, gio, glib};
use recetas_core::changes::Change;
use recetas_core::form::{
    IngredientRow, MAX_DESCRIPTION, MAX_MINUTES, MAX_PHOTO_BYTES, MAX_PHOTOS, MAX_SERVINGS, MAX_SOURCE, MAX_TAG,
    MAX_TITLE, Outgoing, PHOTO_TYPES, PhotoRow, RecipeForm, Row, StepRow, fold, group_name, move_row, move_row_by,
    new_id, new_source, rows_of, split_lines, split_steps,
};
use recetas_core::library::Saved;
use recetas_core::model::{Category, Photo, Recipe, Source};
use recetas_core::{Error, Result};

use crate::client::Client;
use crate::i18n::{duration, explain, fill};
use crate::widgets::editor_rows::{Kind, Request, RowData, RowList};
use crate::widgets::photo_viewer::picture;
use crate::window::toast;

/// Con qué se abre el editor.
pub enum Start {
    New,
    Edit(Recipe),
    /// Otra receta con lo mismo que esta.
    Copy(Recipe),
}

/// Lo que mide la foto de cada fila.
const THUMBNAIL: (i32, i32) = (64, 48);

/// Las dificultades, en el orden en que se eligen.
const DIFFICULTIES: [&str; 3] = ["easy", "medium", "hard"];

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct EditorPage {
        pub client: OnceCell<Client>,
        /// El identificador de la receta. El de una nueva lo pone la aplicación: si se corta al guardar,
        /// repetirlo no la duplica.
        pub id: OnceCell<String>,
        /// Si se cambia una receta que ya existe.
        pub editing: Cell<bool>,
        /// La versión que se empezó a editar.
        pub version: Cell<u32>,
        pub form: RefCell<RecipeForm>,
        /// Lo que se enviaría sin tocar nada: si lo de ahora es distinto, hay cambios.
        pub original: RefCell<String>,
        /// Lo último que se ha enviado, para llevar cada error a su fila.
        pub sent: RefCell<Option<Outgoing>>,
        pub saving: Cell<bool>,
        pub asking: Cell<bool>,
        /// Se están poniendo los valores: nadie los ha cambiado.
        pub filling: Cell<bool>,
        pub categories: RefCell<Vec<Category>>,
        pub sources: RefCell<Vec<Source>>,
        pub tag_names: RefCell<Vec<String>>,
        pub save: gtk::Button,
        pub title: adw::EntryRow,
        pub description: gtk::TextView,
        pub category: adw::ComboRow,
        pub difficulty: adw::ComboRow,
        pub servings: adw::SpinRow,
        pub prep: adw::SpinRow,
        pub cook: adw::SpinRow,
        pub source: adw::ComboRow,
        pub tags: adw::WrapBox,
        pub tags_row: adw::PreferencesRow,
        pub tag_entry: adw::EntryRow,
        pub ingredients: OnceCell<Rc<RowList>>,
        pub steps: OnceCell<Rc<RowList>>,
        pub photos: OnceCell<Rc<RowList>>,
        /// Las fotos que se están subiendo.
        pub uploading: Cell<u32>,
        /// Las que tenía la receta al abrir el editor.
        pub original_photos: RefCell<Vec<String>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for EditorPage {
        const NAME: &'static str = "RecetasEditorPage";
        type Type = super::EditorPage;
        type ParentType = adw::NavigationPage;
    }

    impl ObjectImpl for EditorPage {
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| {
                vec![
                    // La receta, si es nueva y si espera a que haya conexión
                    Signal::builder("saved")
                        .param_types([String::static_type(), bool::static_type(), bool::static_type()])
                        .build(),
                    Signal::builder("closed").build(),
                ]
            })
        }
    }

    impl WidgetImpl for EditorPage {}

    impl NavigationPageImpl for EditorPage {
        fn shown(&self) {
            self.parent_shown();
            // Un texto de varias líneas no sabe lo que ocupa hasta que tiene su ancho, y se quedaba cortado
            self.description.queue_resize();
            // Se empieza por el título; el de una receta que ya existe no se selecciona, para no pisarlo
            // con la primera tecla
            if self.editing.get() {
                self.title.grab_focus_without_selecting();
                self.title.set_position(-1);
            } else {
                self.title.grab_focus();
            }
        }
    }
}

glib::wrapper! {
    pub struct EditorPage(ObjectSubclass<imp::EditorPage>)
        @extends adw::NavigationPage, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl EditorPage {
    pub fn new(client: &Client, start: Start) -> Self {
        // Una que solo está aquí también se cambia, aunque no tenga versión
        let editing = matches!(start, Start::Edit(_));
        let (title, id, version, form, recipe) = match start {
            Start::New => (gettext("New Recipe"), new_id(), 0, RecipeForm::default(), None),
            Start::Edit(recipe) => {
                let form = RecipeForm::of(&recipe).unwrap_or_default();
                (gettext("Edit Recipe"), recipe.summary.id.clone(), recipe.summary.version, form, Some(recipe))
            }
            Start::Copy(recipe) => {
                // Translators: the title of the copy of a recipe.
                let name = fill(&gettext("{title} (copy)"), &[("title", &recipe.summary.title)]);
                let form = RecipeForm::of(&recipe).unwrap_or_default().as_copy(&name);
                (gettext("Duplicate Recipe"), new_id(), 0, form, Some(recipe))
            }
        };
        // Sin atrás ni Escape que valgan: salir pregunta antes si hay cambios
        let page: Self = glib::Object::builder().property("tag", "editor").property("can-pop", false).build();
        page.set_title(&title);
        let imp = page.imp();
        imp.editing.set(editing);
        imp.version.set(version);
        imp.original.replace(body_text(&form));
        imp.original_photos.replace(form.photos.iter().map(|photo| photo.key.clone()).collect());
        imp.form.replace(form);
        // Lo que tenía la receta se puede elegir aunque ya no esté en los catálogos
        if let Some(summary) = recipe.map(|recipe| recipe.summary) {
            imp.categories.replace(summary.category.into_iter().collect());
            imp.sources.replace(summary.source.into_iter().filter(|source| !source.id.is_empty()).collect());
        }
        assert!(imp.client.set(client.clone()).is_ok() && imp.id.set(id).is_ok(), "an editor is only started once");
        page.build();
        page.fill();
        page.update_save();
        page.load_catalogs();
        page
    }

    fn client(&self) -> &Client {
        self.imp().client.get().expect("EditorPage::new sets the client")
    }

    fn id(&self) -> &str {
        self.imp().id.get().expect("EditorPage::new sets the recipe")
    }

    fn list(&self, kind: Kind) -> &Rc<RowList> {
        let imp = self.imp();
        let list = match kind {
            Kind::Ingredients => &imp.ingredients,
            Kind::Steps => &imp.steps,
            Kind::Photos => &imp.photos,
        };
        list.get().expect("build creates the lists")
    }

    pub fn connect_saved(&self, f: impl Fn(&Self, &str, bool, bool) + 'static) {
        self.connect_closure(
            "saved",
            false,
            glib::closure_local!(move |page: &Self, id: &str, created: bool, waiting: bool| {
                f(page, id, created, waiting);
            }),
        );
    }

    pub fn connect_closed(&self, f: impl Fn(&Self) + 'static) {
        self.connect_closure("closed", false, glib::closure_local!(move |page: &Self| f(page)));
    }

    // ---- La página -----------------------------------------------------------------------------

    fn build(&self) {
        let imp = self.imp();
        let cancel = gtk::Button::builder().label(gettext("_Cancel")).use_underline(true).build();
        cancel.connect_clicked(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_| page.cancel()
        ));
        imp.save.set_label(&gettext("_Save"));
        imp.save.set_use_underline(true);
        imp.save.add_css_class("suggested-action");
        imp.save.connect_clicked(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_| page.save()
        ));
        let header = adw::HeaderBar::builder().show_back_button(false).build();
        header.pack_start(&cancel);
        header.pack_end(&imp.save);

        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(24).build();
        content.add_css_class("editor-page");
        content.append(&self.build_basics());
        content.append(&self.build_facts());
        content.append(&self.build_tags());
        let hint = gettext("The first one is the cover. You can also drop them here or paste them.");
        content.append(&self.build_list(Kind::Photos, &gettext("Photos"), Some(&hint)));
        let hint = gettext("One per row. A row like “For the dough:” starts a group.");
        content.append(&self.build_list(Kind::Ingredients, &gettext("Ingredients"), Some(&hint)));
        content.append(&self.build_list(Kind::Steps, &gettext("Preparation"), None));
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&adw::Clamp::builder().maximum_size(720).child(&content).build())
            .build();
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&scrolled));
        // En una ventana estrecha no caben los dos botones, el título y los de la ventana
        let bin = adw::BreakpointBin::builder().width_request(320).height_request(240).child(&view).build();
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            460.0,
            adw::LengthUnit::Sp,
        ));
        narrow.add_setter(&header, "show-title", Some(&false.to_value()));
        bin.add_breakpoint(narrow);
        // Y con la letra muy grande, tampoco los de la ventana: se sale con «Cancelar» o con «Guardar»
        let tight = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            250.0,
            adw::LengthUnit::Sp,
        ));
        tight.add_setter(&header, "show-title", Some(&false.to_value()));
        tight.add_setter(&header, "show-end-title-buttons", Some(&false.to_value()));
        bin.add_breakpoint(tight);
        self.set_child(Some(&bin));

        // Soltar fotos en cualquier parte de la página. Antes que los campos: uno de texto se quedaría con
        // los ficheros para escribir sus nombres
        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        drop.set_propagation_phase(gtk::PropagationPhase::Capture);
        drop.connect_drop(glib::clone!(
            #[weak(rename_to = page)]
            self,
            #[upgrade_or]
            false,
            move |_, value, _, _| {
                let files = value.get::<gdk::FileList>().map(|list| list.files()).unwrap_or_default();
                let any = !files.is_empty();
                page.add_files(files);
                any
            }
        ));
        self.add_controller(drop);
        // Y pegarlas: antes de que el campo que tenga el foco pegue un texto que no hay
        let paste = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        paste.connect_key_pressed(glib::clone!(
            #[weak(rename_to = page)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| {
                let control = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
                if control && matches!(key, gdk::Key::v | gdk::Key::V) && page.paste_photos() {
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
        ));
        self.add_controller(paste);

        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = page)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| {
                let control = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
                match key {
                    gdk::Key::Escape => page.cancel(),
                    gdk::Key::s | gdk::Key::S if control => page.save(),
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            }
        ));
        self.add_controller(keys);
    }

    fn build_basics(&self) -> adw::PreferencesGroup {
        let imp = self.imp();
        imp.title.set_title(&gettext("_Title"));
        imp.title.set_use_underline(true);
        imp.title.set_max_length(limit(MAX_TITLE));
        imp.title.connect_changed(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |row| {
                row.remove_css_class("error");
                page.change(|form| form.title = row.text().into());
                page.update_save();
            }
        ));
        let label = gettext("Descriptio_n");
        let name = label.replace('_', "");
        let label = gtk::Label::builder()
            .label(&label)
            .use_underline(true)
            .mnemonic_widget(&imp.description)
            .xalign(0.0)
            .css_classes(["caption", "dimmed"])
            .build();
        imp.description.set_wrap_mode(gtk::WrapMode::WordChar);
        imp.description.set_accepts_tab(false);
        imp.description.set_height_request(66);
        imp.description.update_property(&[gtk::accessible::Property::Label(&name)]);
        imp.description.buffer().connect_changed(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |buffer| {
                if buffer.char_count() > limit(MAX_DESCRIPTION) {
                    return buffer.delete(&mut buffer.iter_at_offset(limit(MAX_DESCRIPTION)), &mut buffer.end_iter());
                }
                let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
                page.change(|form| form.description = text.into());
            }
        ));
        let description = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(3).build();
        description.add_css_class("editor-description");
        description.append(&label);
        description.append(&imp.description);
        let description_row =
            adw::PreferencesRow::builder().title(&name).child(&description).activatable(false).focusable(false).build();
        let group = adw::PreferencesGroup::new();
        group.add(&imp.title);
        group.add(&description_row);
        group
    }

    fn build_facts(&self) -> adw::PreferencesGroup {
        let imp = self.imp();
        imp.category.set_title(&gettext("Categor_y"));
        imp.category.connect_selected_notify(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |row| {
                let chosen =
                    chosen(row).and_then(|index| page.imp().categories.borrow().get(index).map(|c| c.id.clone()));
                page.change(|form| form.category_id = chosen);
            }
        ));
        imp.difficulty.set_title(&gettext("_Difficulty"));
        let names = [gettext("Not set"), gettext("Easy"), gettext("Medium"), gettext("Hard")];
        imp.difficulty.set_model(Some(&gtk::StringList::new(&names.each_ref().map(String::as_str))));
        imp.difficulty.connect_selected_notify(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |row| {
                let chosen = chosen(row).and_then(|index| DIFFICULTIES.get(index)).map(|value| (*value).to_owned());
                page.change(|form| form.difficulty = chosen);
            }
        ));
        let amount = |row: &adw::SpinRow, title: String, most: u32, step: f64| {
            row.set_title(&title);
            row.set_adjustment(Some(&gtk::Adjustment::new(0.0, 0.0, f64::from(most), step, step * 5.0, 0.0)));
            // El cero es «sin indicar»
            row.connect_output(|row| {
                let empty = row.value() < 1.0;
                if empty {
                    row.set_text("—");
                }
                empty
            });
        };
        amount(&imp.servings, gettext("Se_rvings"), MAX_SERVINGS, 1.0);
        amount(&imp.prep, gettext("Preparation ti_me"), MAX_MINUTES, 5.0);
        amount(&imp.cook, gettext("C_ooking time"), MAX_MINUTES, 5.0);
        let unit = gettext("Minutes");
        let on_change = |row: &adw::SpinRow, set: fn(&mut RecipeForm, Option<u32>), minutes: bool| {
            row.connect_value_notify(glib::clone!(
                #[strong]
                unit,
                #[weak(rename_to = page)]
                self,
                move |row| {
                    let value = whole(row.value());
                    if minutes {
                        // «90» son «1 h 30 min»: se dice cuando pasa de una hora
                        let hint = value.filter(|minutes| *minutes >= 60).map(duration);
                        row.set_subtitle(&hint.unwrap_or_else(|| unit.clone()));
                    }
                    page.change(|form| set(form, value));
                }
            ));
        };
        on_change(&imp.servings, |form, value| form.servings = value, false);
        on_change(&imp.prep, |form, value| form.prep_minutes = value, true);
        on_change(&imp.cook, |form, value| form.cook_minutes = value, true);
        for row in [&imp.prep, &imp.cook] {
            row.set_subtitle(&unit);
        }

        imp.source.set_title(&gettext("So_urce"));
        imp.source.set_enable_search(true);
        // Por cualquier parte del nombre, no solo por el principio
        imp.source.set_search_match_mode(gtk::StringFilterMatchMode::Substring);
        let text = gtk::PropertyExpression::new(gtk::StringObject::static_type(), gtk::Expression::NONE, "string");
        imp.source.set_expression(Some(&text));
        imp.source.connect_selected_notify(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |row| {
                let chosen = chosen(row).and_then(|index| page.imp().sources.borrow().get(index).map(|s| s.id.clone()));
                page.change(|form| form.source_id = chosen);
            }
        ));
        let add_source = gtk::Button::builder()
            .icon_name("list-add-symbolic")
            .tooltip_text(gettext("New Source"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        add_source.connect_clicked(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_| page.ask_for_source()
        ));
        imp.source.add_suffix(&add_source);

        for row in [&imp.category, &imp.difficulty, &imp.source] {
            row.set_use_underline(true);
        }
        for row in [&imp.servings, &imp.prep, &imp.cook] {
            row.set_use_underline(true);
        }
        let group = adw::PreferencesGroup::new();
        group.add(&imp.category);
        group.add(&imp.difficulty);
        group.add(&imp.servings);
        group.add(&imp.prep);
        group.add(&imp.cook);
        group.add(&imp.source);
        group
    }

    fn build_tags(&self) -> adw::PreferencesGroup {
        let imp = self.imp();
        imp.tags.set_child_spacing(6);
        imp.tags.set_line_spacing(6);
        imp.tags.add_css_class("tag-chips");
        imp.tags_row.set_title(&gettext("Tags"));
        imp.tags_row.set_child(Some(&imp.tags));
        imp.tags_row.set_activatable(false);
        imp.tags_row.set_focusable(false);
        imp.tag_entry.set_title(&gettext("New T_ag"));
        imp.tag_entry.set_use_underline(true);
        imp.tag_entry.set_max_length(limit(MAX_TAG));
        imp.tag_entry.set_show_apply_button(true);
        imp.tag_entry.connect_apply(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |row| {
                let name = row.text().trim().to_owned();
                row.set_text("");
                page.add_tag(&name);
            }
        ));
        let group = adw::PreferencesGroup::builder().title(gettext("Tags")).build();
        group.add(&imp.tags_row);
        group.add(&imp.tag_entry);
        group
    }

    fn build_list(&self, kind: Kind, title: &str, hint: Option<&str>) -> adw::PreferencesGroup {
        let imp = self.imp();
        let page = self.downgrade();
        let list = RowList::new(kind, move |key, request| {
            if let Some(page) = page.upgrade() {
                page.on_row(kind, key, request);
            }
        });
        let add = |label: String, group: bool| {
            let row =
                adw::ButtonRow::builder().title(label).use_underline(true).start_icon_name("list-add-symbolic").build();
            row.connect_activated(glib::clone!(
                #[weak(rename_to = page)]
                self,
                move |_| page.add_row(kind, group)
            ));
            list.widget().append(&row);
        };
        let slot = match kind {
            Kind::Ingredients => {
                add(gettext("Add _Ingredient"), false);
                add(gettext("Add _Group"), true);
                &imp.ingredients
            }
            Kind::Steps => {
                add(gettext("Add St_ep"), false);
                &imp.steps
            }
            Kind::Photos => {
                add(gettext("Add _Photos…"), false);
                &imp.photos
            }
        };
        assert!(slot.set(Rc::clone(&list)).is_ok(), "the lists are only built once");
        let group = adw::PreferencesGroup::builder().title(title).build();
        if let Some(hint) = hint {
            group.set_description(Some(hint));
        }
        group.add(list.widget());
        group
    }

    // ---- Los valores ---------------------------------------------------------------------------

    /// Cambia el formulario, salvo mientras se están poniendo sus valores en los campos.
    fn change(&self, change: impl FnOnce(&mut RecipeForm)) {
        if !self.imp().filling.get() {
            change(&mut self.imp().form.borrow_mut());
        }
    }

    /// Pone en los campos lo que dice el formulario.
    fn fill(&self) {
        let imp = self.imp();
        let form = imp.form.borrow().clone();
        imp.filling.set(true);
        imp.title.set_text(&form.title);
        imp.description.buffer().set_text(&form.description);
        let known = form.difficulty.as_deref().and_then(|value| DIFFICULTIES.iter().position(|known| *known == value));
        imp.difficulty.set_selected(known.map_or(0, position));
        for (row, value) in
            [(&imp.servings, form.servings), (&imp.prep, form.prep_minutes), (&imp.cook, form.cook_minutes)]
        {
            row.set_value(f64::from(value.unwrap_or(0)));
        }
        imp.filling.set(false);
        self.fill_catalogs();
        for kind in [Kind::Photos, Kind::Ingredients, Kind::Steps] {
            self.show_rows(kind, None);
        }
    }

    /// Lo que se elige de una lista: la categoría, la fuente y las etiquetas.
    fn fill_catalogs(&self) {
        let imp = self.imp();
        let form = imp.form.borrow().clone();
        imp.filling.set(true);
        let fill = |row: &adw::ComboRow, none: String, names: Vec<String>, selected: Option<usize>| {
            let all: Vec<&str> = std::iter::once(none.as_str()).chain(names.iter().map(String::as_str)).collect();
            row.set_model(Some(&gtk::StringList::new(&all)));
            row.set_selected(selected.map_or(0, position));
        };
        let categories = imp.categories.borrow();
        let selected =
            form.category_id.as_ref().and_then(|id| categories.iter().position(|category| category.id == *id));
        fill(
            &imp.category,
            gettext("No category"),
            categories.iter().map(|category| category.name.clone()).collect(),
            selected,
        );
        let sources = imp.sources.borrow();
        let selected = form.source_id.as_ref().and_then(|id| sources.iter().position(|source| source.id == *id));
        fill(&imp.source, gettext("No source"), sources.iter().map(|source| source.name.clone()).collect(), selected);
        imp.filling.set(false);
        self.fill_tags();
    }

    /// Una pastilla por etiqueta: las del catálogo y las que tenga la receta.
    fn fill_tags(&self) {
        let imp = self.imp();
        let chosen = imp.form.borrow().all_tags();
        let mut names = imp.tag_names.borrow().clone();
        for tag in &chosen {
            if !names.iter().any(|name| fold(name) == fold(tag)) {
                names.push(tag.clone());
            }
        }
        while let Some(chip) = imp.tags.first_child() {
            imp.tags.remove(&chip);
        }
        for name in &names {
            let chip = gtk::ToggleButton::builder()
                .label(name.as_str())
                .active(chosen.iter().any(|tag| fold(tag) == fold(name)))
                .css_classes(["tag-chip"])
                .build();
            chip.connect_toggled(glib::clone!(
                #[weak(rename_to = page)]
                self,
                #[strong]
                name,
                move |chip| {
                    page.change(|form| {
                        form.tags.retain(|tag| fold(tag) != fold(&name));
                        if chip.is_active() {
                            form.tags.push(name.clone());
                        }
                    });
                }
            ));
            imp.tags.append(&chip);
        }
        imp.tags_row.set_visible(!names.is_empty());
    }

    fn add_tag(&self, name: &str) {
        if name.is_empty() {
            return;
        }
        self.change(|form| {
            if !form.tags.iter().any(|tag| fold(tag) == fold(name)) {
                form.tags.push(name.to_owned());
            }
        });
        self.fill_tags();
    }

    /// Lee de la copia lo que se puede elegir y pide lo que haya de nuevo.
    fn load_catalogs(&self) {
        self.read_catalogs();
        let (weak, client) = (self.downgrade(), self.client().clone());
        glib::spawn_future_local(async move {
            let result = client.request(|library| async move { library.refresh_catalogs().await }).await;
            let Some(page) = weak.upgrade() else { return };
            match result {
                Ok(true) => page.read_catalogs(),
                Ok(false) | Err(Error::SignedOut) => {}
                Err(e) => tracing::info!("could not refresh the catalogs: {e}"),
            }
        });
    }

    fn read_catalogs(&self) {
        let (imp, library) = (self.imp(), self.client().library());
        let warn = |e| tracing::warn!("could not read the local copy: {e}");
        if let Ok(categories) = library.categories().map_err(warn) {
            let known = imp.categories.take();
            imp.categories.replace(with_known(categories, known, |category| &category.id));
        }
        if let Ok(sources) = library.sources().map_err(warn) {
            let mut sources = with_known(sources, imp.sources.take(), |source| &source.id);
            sources.sort_by_key(|source| fold(&source.name));
            imp.sources.replace(sources);
        }
        if let Ok(tags) = library.tags().map_err(warn) {
            imp.tag_names.replace(tags.into_iter().map(|tag| tag.name).collect());
        }
        self.fill_catalogs();
    }

    /// Pregunta por una fuente nueva: una persona, un libro o la dirección de una página.
    fn ask_for_source(&self) {
        let entry = gtk::Entry::builder().activates_default(true).max_length(2048).build();
        entry.update_property(&[gtk::accessible::Property::Label(&gettext("Name or address"))]);
        let body = gettext("The name of a person or of a book, or the address of a web page");
        let dialog = adw::AlertDialog::new(Some(&gettext("New Source")), Some(&body));
        dialog.set_extra_child(Some(&entry));
        dialog.add_responses(&[("cancel", &gettext("_Cancel")), ("add", &gettext("_Add"))]);
        dialog.set_response_appearance("add", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("add"));
        dialog.set_close_response("cancel");
        dialog.set_focus(Some(&entry));
        dialog.set_response_enabled("add", false);
        entry.connect_changed(glib::clone!(
            #[weak]
            dialog,
            move |entry| dialog.set_response_enabled("add", !new_source(&entry.text()).name.is_empty())
        ));
        let weak = self.downgrade();
        glib::spawn_future_local(glib::clone!(
            #[strong(rename_to = parent)]
            self,
            async move {
                if dialog.choose_future(Some(&parent)).await != "add" {
                    return;
                }
                let Some(page) = weak.upgrade() else { return };
                let mut source = new_source(&entry.text());
                source.name = source.name.chars().take(MAX_SOURCE).collect();
                // Si ya está, no hace falta otra igual
                let same =
                    page.imp().sources.borrow().iter().find(|known| fold(&known.name) == fold(&source.name)).cloned();
                let added = match same {
                    Some(source) => Ok(source),
                    None => page.client().request(|library| async move { library.add_source(&source).await }).await,
                };
                match added {
                    Ok(source) => {
                        page.imp().form.borrow_mut().source_id = Some(source.id.clone());
                        page.imp().sources.borrow_mut().push(source);
                        page.read_catalogs();
                    }
                    Err(Error::SignedOut) => {}
                    Err(e) => toast(&page, &explain(&e)),
                }
            }
        ));
    }

    // ---- Las listas ----------------------------------------------------------------------------

    fn show_rows(&self, kind: Kind, focus: Option<&str>) {
        let form = self.imp().form.borrow();
        let rows: Vec<RowData> = match kind {
            Kind::Ingredients => {
                let data = |row: &IngredientRow| RowData {
                    key: row.key().to_owned(),
                    text: row.content().to_owned(),
                    group: row.is_group(),
                    prefix: None,
                };
                form.ingredients.iter().map(data).collect()
            }
            Kind::Steps => form
                .steps
                .iter()
                .map(|step| RowData { key: step.key.clone(), text: step.text.clone(), group: false, prefix: None })
                .collect(),
            Kind::Photos => form
                .photos
                .iter()
                .map(|photo| RowData {
                    key: photo.key.clone(),
                    text: photo.alt.clone(),
                    group: false,
                    prefix: Some(self.thumbnail(photo.image.as_ref())),
                })
                .collect(),
        };
        drop(form);
        self.list(kind).show(&rows, focus);
    }

    /// Las claves de las filas de una lista, en su orden.
    fn keys(&self, kind: Kind) -> Vec<String> {
        let form = self.imp().form.borrow();
        match kind {
            Kind::Ingredients => form.ingredients.iter().map(|row| row.key().to_owned()).collect(),
            Kind::Steps => form.steps.iter().map(|step| step.key.clone()).collect(),
            Kind::Photos => form.photos.iter().map(|photo| photo.key.clone()).collect(),
        }
    }

    /// Una fila en blanco al final, o un grupo, y el foco en ella.
    fn add_row(&self, kind: Kind, group: bool) {
        if kind == Kind::Photos {
            return self.choose_photos();
        }
        let key = {
            let mut form = self.imp().form.borrow_mut();
            match kind {
                Kind::Ingredients => {
                    form.ingredients.push(if group { IngredientRow::group("") } else { IngredientRow::line("") });
                    form.ingredients.last().map(|row| row.key().to_owned())
                }
                Kind::Steps | Kind::Photos => {
                    form.steps.push(StepRow::new(""));
                    form.steps.last().map(|step| step.key.clone())
                }
            }
        };
        self.show_rows(kind, key.as_deref());
    }

    // ---- Las fotos -----------------------------------------------------------------------------

    /// La foto de una fila, en pequeño; mientras se sube, que está de camino.
    fn thumbnail(&self, photo: Option<&Photo>) -> gtk::Widget {
        let frame =
            adw::Bin::builder().valign(gtk::Align::Center).css_classes(["photo-thumbnail", "editor-photo"]).build();
        frame.set_size_request(THUMBNAIL.0, THUMBNAIL.1);
        frame.set_overflow(gtk::Overflow::Hidden);
        match photo {
            Some(photo) => {
                let width = THUMBNAIL.0.unsigned_abs() * self.scale_factor().unsigned_abs();
                frame.set_child(Some(&picture(self.client(), photo, width, gtk::ContentFit::Cover)));
            }
            None => {
                let waiting = adw::Spinner::builder().halign(gtk::Align::Center).valign(gtk::Align::Center).build();
                waiting.set_size_request(24, 24);
                waiting.set_tooltip_text(Some(&gettext("Uploading…")));
                frame.set_child(Some(&waiting));
            }
        }
        frame.upcast()
    }

    fn on_photo_row(&self, key: &str, request: Request) {
        let imp = self.imp();
        let index = imp.form.borrow().photos.iter().position(|photo| photo.key == key);
        let Some(index) = index else { return };
        let changed = match request {
            Request::Text(text) => {
                imp.form.borrow_mut().photos[index].alt = text;
                false
            }
            // Un texto pegado con saltos de línea: es una sola descripción
            Request::Paste { text, .. } => {
                imp.form.borrow_mut().photos[index].alt = text.split_whitespace().collect::<Vec<_>>().join(" ");
                true
            }
            Request::Remove => {
                imp.form.borrow_mut().photos.remove(index);
                true
            }
            Request::MoveBy(by) => move_row_by(&mut imp.form.borrow_mut().photos, key, by),
            Request::Take(dragged) => move_row(&mut imp.form.borrow_mut().photos, &dragged, index),
            // Intro y Retroceso no añaden ni quitan fotos
            Request::Next | Request::Erase | Request::Done => false,
        };
        if changed {
            let focus = imp.form.borrow().photos.iter().any(|photo| photo.key == key).then_some(key);
            self.show_rows(Kind::Photos, focus);
        }
    }

    /// Abre el selector de ficheros del sistema para elegir fotos.
    fn choose_photos(&self) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some(&gettext("Photos")));
        for mime in PHOTO_TYPES {
            filter.add_mime_type(mime);
        }
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dialog = gtk::FileDialog::builder()
            .title(gettext("Add Photos"))
            .modal(true)
            .filters(&filters)
            .default_filter(&filter)
            .build();
        let window = self.root().and_downcast::<gtk::Window>();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = page)]
            self,
            async move {
                // Cerrar el selector sin elegir nada no es un error
                if let Ok(files) = dialog.open_multiple_future(window.as_ref()).await {
                    let files = files.iter::<gio::File>().flatten().collect();
                    page.add_files(files);
                }
            }
        ));
    }

    /// Añade los ficheros elegidos o soltados en la página.
    fn add_files(&self, files: Vec<gio::File>) {
        let unreadable = gettext("it could not be read");
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = page)]
            self,
            async move {
                for file in files {
                    let name = file.basename().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
                    match file.load_contents_future().await {
                        Ok((contents, _)) => page.add_photo(&name, None, contents.to_vec()),
                        Err(e) => {
                            tracing::info!("could not read a dropped file: {e}");
                            page.refuse(&name, &unreadable);
                        }
                    }
                }
            }
        ));
    }

    /// Añade lo que haya en el portapapeles, si son ficheros o una imagen. `false` si es otra cosa: un
    /// texto lo pega el campo en el que se esté.
    fn paste_photos(&self) -> bool {
        let clipboard = self.clipboard();
        // Lo copiado en otra aplicación solo anuncia tipos MIME: se traducen a los tipos de GDK
        let formats = clipboard.formats().union_deserialize_types();
        if formats.contains_type(gdk::FileList::static_type()) {
            glib::spawn_future_local(glib::clone!(
                #[weak(rename_to = page)]
                self,
                async move {
                    let kind = gdk::FileList::static_type();
                    let copied = clipboard.read_value_future(kind, glib::Priority::DEFAULT).await;
                    if let Some(list) = copied.ok().and_then(|value| value.get::<gdk::FileList>().ok()) {
                        page.add_files(list.files());
                    }
                }
            ));
            return true;
        }
        if !formats.contains_type(gdk::Texture::static_type()) || formats.contains_type(glib::Type::STRING) {
            return false;
        }
        let name = format!("{}.png", gettext("Pasted photo"));
        let failed = gettext("The image could not be pasted");
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = page)]
            self,
            async move {
                match clipboard.read_texture_future().await {
                    Ok(Some(texture)) => page.add_photo(&name, Some("image/png"), texture.save_to_png_bytes().to_vec()),
                    _ => toast(&page, &failed),
                }
            }
        ));
        true
    }

    /// Dice por qué no se añade una foto.
    fn refuse(&self, name: &str, reason: &str) {
        // Translators: {name} is a file name and {reason} why it was not added, for example "it is not a JPEG, PNG or WebP photo".
        toast(self, &fill(&gettext("“{name}” was not added: {reason}"), &[("name", name), ("reason", reason)]));
    }

    /// Pone una foto en la lista y la sube. Hasta que llega, su fila enseña que está de camino.
    fn add_photo(&self, name: &str, mime: Option<&str>, bytes: Vec<u8>) {
        let imp = self.imp();
        let mime = mime.map_or_else(
            || {
                let (kind, _) = gio::content_type_guess(Some(name), &bytes[..bytes.len().min(4096)]);
                gio::content_type_get_mime_type(&kind).map(String::from).unwrap_or_default()
            },
            str::to_owned,
        );
        if !PHOTO_TYPES.contains(&mime.as_str()) {
            return self.refuse(name, &gettext("it is not a JPEG, PNG or WebP photo"));
        }
        if bytes.len() > MAX_PHOTO_BYTES {
            return self.refuse(name, &gettext("it is larger than 25 MB"));
        }
        if imp.form.borrow().photos.len() >= MAX_PHOTOS {
            return self.refuse(name, &gettext("a recipe can have 20 photos at most"));
        }
        let row = PhotoRow::new();
        let key = row.key.clone();
        imp.form.borrow_mut().photos.push(row);
        imp.uploading.set(imp.uploading.get() + 1);
        self.update_save();
        self.show_rows(Kind::Photos, None);
        let (weak, client, name) = (self.downgrade(), self.client().clone(), name.to_owned());
        glib::spawn_future_local(async move {
            let (id, file) = (key.clone(), name.clone());
            let uploaded =
                client.request(|library| async move { library.upload_photo(&id, &file, &mime, &bytes).await }).await;
            let Some(page) = weak.upgrade() else { return };
            let imp = page.imp();
            imp.uploading.set(imp.uploading.get().saturating_sub(1));
            page.update_save();
            match uploaded {
                // Si la fila se ha quitado mientras subía, la foto se queda sin receta y la API la borra
                Ok(photo) => {
                    if let Some(row) = imp.form.borrow_mut().photos.iter_mut().find(|row| row.key == key) {
                        row.image = Some(photo);
                    }
                }
                Err(e) => {
                    imp.form.borrow_mut().photos.retain(|row| row.key != key);
                    match e {
                        Error::SignedOut => {}
                        Error::Network(_) => page.refuse(&name, &gettext("photos need a connection")),
                        e => page.refuse(&name, &explain(&e)),
                    }
                }
            }
            page.show_rows(Kind::Photos, None);
        });
    }

    fn on_row(&self, kind: Kind, key: &str, request: Request) {
        // Las fotos van aparte: de aquí en adelante solo quedan los ingredientes y los pasos
        if kind == Kind::Photos {
            return self.on_photo_row(key, request);
        }
        let keys = self.keys(kind);
        let Some(index) = keys.iter().position(|known| known == key) else { return };
        let neighbor = || keys.get(index.wrapping_sub(1)).or(keys.get(index + 1)).cloned();
        match request {
            Request::Text(text) => {
                let mut form = self.imp().form.borrow_mut();
                match kind {
                    Kind::Ingredients => form.ingredients[index].set_content(&text),
                    Kind::Steps | Kind::Photos => form.steps[index].text = text,
                }
            }
            Request::Next => {
                self.finish(kind, key);
                let new = {
                    let mut form = self.imp().form.borrow_mut();
                    match kind {
                        Kind::Ingredients => {
                            let row = IngredientRow::line("");
                            let new = row.key().to_owned();
                            form.ingredients.insert(index + 1, row);
                            new
                        }
                        Kind::Steps | Kind::Photos => {
                            let row = StepRow::new("");
                            let new = row.key.clone();
                            form.steps.insert(index + 1, row);
                            new
                        }
                    }
                };
                self.show_rows(kind, Some(&new));
            }
            // La última fila no se quita: se queda en blanco
            Request::Erase | Request::Remove if keys.len() == 1 => {
                {
                    let mut form = self.imp().form.borrow_mut();
                    match kind {
                        Kind::Ingredients => form.ingredients = vec![IngredientRow::line("")],
                        Kind::Steps | Kind::Photos => form.steps = vec![StepRow::new("")],
                    }
                }
                let key = self.keys(kind).into_iter().next();
                self.show_rows(kind, key.as_deref());
            }
            Request::Erase | Request::Remove => {
                {
                    let mut form = self.imp().form.borrow_mut();
                    match kind {
                        Kind::Ingredients => drop(form.ingredients.remove(index)),
                        Kind::Steps | Kind::Photos => drop(form.steps.remove(index)),
                    }
                }
                self.show_rows(kind, neighbor().as_deref());
            }
            Request::MoveBy(by) => {
                let moved = {
                    let mut form = self.imp().form.borrow_mut();
                    match kind {
                        Kind::Ingredients => move_row_by(&mut form.ingredients, key, by),
                        Kind::Steps | Kind::Photos => move_row_by(&mut form.steps, key, by),
                    }
                };
                if moved {
                    self.show_rows(kind, Some(key));
                }
            }
            Request::Take(dragged) => {
                let moved = {
                    let mut form = self.imp().form.borrow_mut();
                    match kind {
                        Kind::Ingredients => move_row(&mut form.ingredients, &dragged, index),
                        Kind::Steps | Kind::Photos => move_row(&mut form.steps, &dragged, index),
                    }
                };
                if moved {
                    self.show_rows(kind, None);
                }
            }
            Request::Paste { text, replace } => self.paste(kind, key, text, replace),
            Request::Done => {
                if self.finish(kind, key) {
                    self.show_rows(kind, None);
                }
            }
        }
    }

    /// Da por terminada una fila de ingredientes: «Para la masa:» es un grupo, y lo demás se intenta
    /// entender. Dice si la fila ha cambiado de clase.
    fn finish(&self, kind: Kind, key: &str) -> bool {
        if kind != Kind::Ingredients {
            return false;
        }
        let mut form = self.imp().form.borrow_mut();
        let Some(row) = form.ingredients.iter_mut().find(|row| row.key() == key) else { return false };
        let IngredientRow::Line(line) = row else { return false };
        if let Some(name) = group_name(&line.text) {
            let mut group = IngredientRow::group(&name);
            if let IngredientRow::Group(group) = &mut group {
                key.clone_into(&mut group.key);
            }
            *row = group;
            return true;
        }
        let text = line.text.trim().to_owned();
        if !line.needs_reading() {
            return false;
        }
        if text.is_empty() {
            line.set_reading("", None);
            return false;
        }
        drop(form);
        // Si no sale ahora, se entenderá al guardar o cuando haya conexión
        if self.client().is_offline() {
            return false;
        }
        let (weak, key) = (self.downgrade(), key.to_owned());
        glib::spawn_future_local(async move {
            let Some(page) = weak.upgrade() else { return };
            if let Err(e) = page.read_line(&key, text).await {
                tracing::info!("could not read an ingredient: {e}");
            }
        });
        false
    }

    /// Pregunta a la API la cantidad, la unidad y el ingrediente de una línea.
    async fn read_line(&self, key: &str, text: String) -> Result<()> {
        let asked = text.clone();
        let list = self.client().request(|library| async move { library.read_ingredients(&asked).await }).await?;
        let mut form = self.imp().form.borrow_mut();
        let line = form.ingredients.iter_mut().find_map(|row| match row {
            IngredientRow::Line(line) if line.key == key => Some(line),
            _ => None,
        });
        if let Some(line) = line {
            line.set_reading(&text, list.ingredients.first());
        }
        Ok(())
    }

    /// Varias líneas de golpe: cada una va a su fila.
    fn paste(&self, kind: Kind, key: &str, text: String, replace: bool) {
        let blank = |page: &Self| {
            let mut form = page.imp().form.borrow_mut();
            match kind {
                Kind::Ingredients => {
                    if let Some(row) = form.ingredients.iter_mut().find(|row| row.key() == key) {
                        row.set_content("");
                    }
                }
                Kind::Steps | Kind::Photos => {
                    if let Some(step) = form.steps.iter_mut().find(|step| step.key == key) {
                        step.text.clear();
                    }
                }
            }
        };
        if kind == Kind::Steps {
            let rows: Vec<StepRow> = split_steps(&text).iter().map(|step| StepRow::new(step)).collect();
            let Some(last) = rows.last().map(|row| row.key.clone()) else { return };
            if replace {
                blank(self);
            }
            self.imp().form.borrow_mut().add_steps(rows, Some(key));
            return self.show_rows(kind, Some(&last));
        }
        if replace {
            blank(self);
        }
        let (weak, key) = (self.downgrade(), key.to_owned());
        let client = self.client().clone();
        glib::spawn_future_local(async move {
            let asked = text.clone();
            let read = if client.is_offline() {
                Err(Error::Network("there is no connection".to_owned()))
            } else {
                client.request(|library| async move { library.read_ingredients(&asked).await }).await
            };
            let Some(page) = weak.upgrade() else { return };
            let (rows, servings, notes) = match read {
                Ok(list) => (rows_of(&list), list.servings, list.notes),
                // Sin la API, una por línea: se entenderán al enviarla
                Err(e) => {
                    tracing::info!("could not read the pasted list: {e}");
                    (split_lines(&text), None, Vec::new())
                }
            };
            let last = rows.last().map(|row| row.key().to_owned());
            page.imp().form.borrow_mut().add_ingredients(rows, Some(&key));
            page.show_rows(Kind::Ingredients, last.as_deref());
            page.found(servings, &notes);
        });
    }

    /// Lo que decía una lista pegada además de los ingredientes: para cuántos es y sus notas.
    fn found(&self, servings: Option<u32>, notes: &[String]) {
        let imp = self.imp();
        if let Some(servings) = servings.filter(|_| imp.form.borrow().servings.is_none()) {
            imp.servings.set_value(f64::from(servings));
        }
        if !notes.is_empty() {
            let before = imp.form.borrow().description.trim().to_owned();
            let all: Vec<&str> = std::iter::once(before.as_str()).chain(notes.iter().map(String::as_str)).collect();
            let text = all.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n");
            imp.description.buffer().set_text(&text);
        }
    }

    // ---- Guardar -------------------------------------------------------------------------------

    /// Si hay algo escrito que se perdería al salir.
    pub fn is_dirty(&self) -> bool {
        body_text(&self.imp().form.borrow()) != *self.imp().original.borrow()
    }

    fn clear_errors(&self) {
        self.imp().title.remove_css_class("error");
        for kind in [Kind::Ingredients, Kind::Steps, Kind::Photos] {
            self.list(kind).clear_errors();
        }
    }

    /// «Guardar» no se puede pulsar hasta que se pueda guardar. Con Ctrl + S se dice por qué no.
    fn update_save(&self) {
        let imp = self.imp();
        let ready = !imp.saving.get() && imp.uploading.get() == 0 && !imp.title.text().trim().is_empty();
        imp.save.set_sensitive(ready);
    }

    pub fn save(&self) {
        let imp = self.imp();
        if imp.saving.get() || imp.asking.get() {
            return;
        }
        // Una foto a medio subir se quedaría fuera de la receta
        if imp.uploading.get() > 0 {
            return toast(self, &gettext("Wait for the photos to finish uploading"));
        }
        self.clear_errors();
        if imp.form.borrow().title.trim().is_empty() {
            imp.title.add_css_class("error");
            imp.title.grab_focus();
            return toast(self, &gettext("Give the recipe a title"));
        }
        imp.saving.set(true);
        self.update_save();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = page)]
            self,
            async move {
                let result = page.send().await;
                page.imp().saving.set(false);
                page.update_save();
                match result {
                    Ok(Some(saved)) => {
                        let created = !page.imp().editing.get();
                        // Ya no hay nada que perder
                        let now = body_text(&page.imp().form.borrow());
                        page.imp().original.replace(now);
                        page.emit_by_name::<()>("saved", &[&page.id(), &created, &(saved == Saved::Waiting)]);
                    }
                    Ok(None) | Err(Error::SignedOut) => {}
                    Err(e) => page.show_error(&e),
                }
            }
        ));
    }

    /// Guarda la receta, en el servidor o, sin conexión, aquí. `None` si alguien la ha cambiado y se ha
    /// preferido no guardar encima.
    async fn send(&self) -> Result<Option<Saved>> {
        let imp = self.imp();
        let outgoing = imp.form.borrow().to_request();
        imp.sent.replace(Some(outgoing.clone()));
        let mut draft = outgoing.into_draft(imp.original_photos.borrow().clone());
        let (client, id) = (self.client(), self.id());
        if !imp.editing.get() {
            return client.save_recipe(id, Change::Create(draft)).await.map(Some);
        }
        draft.body.version = Some(imp.version.get());
        match client.save_recipe(id, Change::Update(draft.clone())).await {
            Err(e) if e.is_conflict() => {}
            other => return other.map(Some),
        }
        if !self.ask_to_overwrite().await {
            return Ok(None);
        }
        client.save_over(id, draft).await?;
        Ok(Some(Saved::Sent))
    }

    async fn ask_to_overwrite(&self) -> bool {
        let body = gettext("If you save, what they have changed will be lost");
        let dialog = adw::AlertDialog::new(Some(&gettext("Someone Has Changed This Recipe")), Some(&body));
        dialog.add_responses(&[("cancel", &gettext("_Cancel")), ("save", &gettext("_Save Anyway"))]);
        dialog.set_response_appearance("save", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        self.imp().asking.set(true);
        let answer = dialog.choose_future(Some(self)).await;
        self.imp().asking.set(false);
        answer == "save"
    }

    /// Lleva cada error a su campo o a su fila, y dice qué ha pasado.
    fn show_error(&self, error: &Error) {
        let imp = self.imp();
        let mut first = None;
        if let Some(sent) = imp.sent.borrow().as_ref() {
            for (path, messages) in error.field_errors() {
                let (field, message) = (sent.field_of(path), messages.join(" "));
                if field == "title" {
                    imp.title.add_css_class("error");
                    first.get_or_insert((None, String::new()));
                } else if self.list(Kind::Ingredients).set_error(&field, &message) {
                    first.get_or_insert((Some(Kind::Ingredients), field));
                } else if self.list(Kind::Steps).set_error(&field, &message) {
                    first.get_or_insert((Some(Kind::Steps), field));
                } else if self.list(Kind::Photos).set_error(&field, &message) {
                    first.get_or_insert((Some(Kind::Photos), field));
                }
            }
        }
        // El foco, a lo primero que hay que corregir
        match first {
            Some((Some(kind), key)) => self.list(kind).focus(&key),
            Some((None, _)) => drop(imp.title.grab_focus()),
            None => {}
        }
        toast(self, &explain(error));
    }

    // ---- Salir ---------------------------------------------------------------------------------

    /// Sale sin guardar; si hay cambios, pregunta antes.
    pub fn cancel(&self) {
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = page)]
            self,
            async move {
                if page.confirm_discard().await {
                    page.emit_by_name::<()>("closed", &[]);
                }
            }
        ));
    }

    /// Pregunta si se descarta lo escrito. `true` si no hay nada que perder o se acepta perderlo.
    pub async fn confirm_discard(&self) -> bool {
        let imp = self.imp();
        if imp.asking.get() || imp.saving.get() {
            return false;
        }
        if !self.is_dirty() {
            return true;
        }
        let body = gettext("What you have written will be lost");
        let dialog = adw::AlertDialog::new(Some(&gettext("Discard Changes?")), Some(&body));
        dialog.add_responses(&[("cancel", &gettext("_Keep Editing")), ("discard", &gettext("_Discard"))]);
        dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        imp.asking.set(true);
        let answer = dialog.choose_future(Some(self)).await;
        imp.asking.set(false);
        if answer == "discard" {
            // Para que nadie vuelva a preguntar mientras se cierra
            let now = body_text(&imp.form.borrow());
            imp.original.replace(now);
        }
        answer == "discard"
    }
}

/// Un catálogo y, detrás, lo que ya se tenía y él no trae: lo que tenía la receta se puede seguir eligiendo.
fn with_known<T>(mut catalog: Vec<T>, known: Vec<T>, id: impl Fn(&T) -> &String) -> Vec<T> {
    let missing: Vec<T> = known.into_iter().filter(|item| !catalog.iter().any(|other| id(other) == id(item))).collect();
    catalog.extend(missing);
    catalog
}

/// Lo que se enviaría de un formulario, para saber si ha cambiado.
fn body_text(form: &RecipeForm) -> String {
    serde_json::to_string(&form.to_request().body).unwrap_or_default()
}

/// Lo elegido en una lista cuya primera línea es «ninguno».
fn chosen(row: &adw::ComboRow) -> Option<usize> {
    usize::try_from(row.selected()).ok()?.checked_sub(1)
}

/// La línea de una lista cuya primera es «ninguno».
fn position(index: usize) -> u32 {
    u32::try_from(index + 1).unwrap_or(0)
}

fn limit(length: usize) -> i32 {
    i32::try_from(length).unwrap_or(i32::MAX)
}

/// El valor de una fila numérica; el cero es «sin indicar».
fn whole(value: f64) -> Option<u32> {
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "entre cero y el máximo de la fila")]
    let value = value.round().max(0.0) as u32;
    Some(value).filter(|value| *value > 0)
}
