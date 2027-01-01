//! La ficha de una receta: portada, datos, ingredientes y pasos. Con sitio, los ingredientes van a un
//! lado; en una ventana estrecha, encima de los pasos.

use std::cell::{Cell, OnceCell, RefCell};

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use gtk::{gdk, gio, glib};
use recetas_core::model::{Photo, Recipe, RecipeDetail, RecipeSummary};
use recetas_core::outbox::Reason;
use recetas_core::scale::{is_one, list_text, people};

use crate::client::Client;
use crate::i18n::{cooking_time, decimal, difficulty, explain, servings, times};
use crate::widgets::cover::Cover;
use crate::widgets::ingredient_list::IngredientList;
use crate::widgets::personal_panel::PersonalPanel;
use crate::widgets::photo_viewer::{photo_name, picture};
use crate::widgets::preferences::open_in_browser;
use crate::widgets::step_list::StepList;
use crate::widgets::{on_breakpoint, paragraph, waiting};
use crate::window::{offer_undo, toast};

/// Lo que ocupan de ancho los ingredientes, como poco, al lado de los pasos.
const INGREDIENTS_WIDTH: i32 = 280;

/// Lo que mide cada foto de las que van bajo la portada.
const THUMBNAIL: (i32, i32) = (96, 72);

/// Lo que ocupa la portada de ancho, como mucho.
const COVER_WIDTH: u32 = 1000;

/// El alto de la portada, en una ventana ancha y en una estrecha. Una foto merece más sitio que un dibujo.
const PHOTO_HEIGHT: (i32, i32) = (320, 200);
const DRAWING_HEIGHT: (i32, i32) = (150, 110);

mod imp {
    use super::*;

    pub struct RecipePage {
        pub client: OnceCell<Client>,
        pub id: OnceCell<String>,
        pub header: adw::HeaderBar,
        pub favorite: gtk::ToggleButton,
        pub menu: gtk::MenuButton,
        pub print: gio::SimpleAction,
        pub export: gio::SimpleAction,
        pub copy_ingredients: gio::SimpleAction,
        pub edit: gio::SimpleAction,
        pub duplicate: gio::SimpleAction,
        pub delete: gio::SimpleAction,
        pub view_photos: gio::SimpleAction,
        pub report: gio::SimpleAction,
        /// Que lo escrito aquí no se ha podido guardar, y un botón para decidir qué hacer.
        pub banner: adw::Banner,
        /// Que algo de ella espera a que haya conexión.
        pub unsent: gtk::Box,
        /// Las fotos que siguen a la portada.
        pub gallery: gtk::ScrolledWindow,
        pub stack: gtk::Stack,
        pub scrolled: gtk::ScrolledWindow,
        pub error: adw::StatusPage,
        pub cover: Cover,
        pub title: gtk::Label,
        pub description: gtk::Label,
        pub facts: adw::WrapBox,
        pub cook: gtk::Button,
        pub personal: OnceCell<PersonalPanel>,
        pub columns: gtk::Box,
        pub narrow: Cell<bool>,
        /// Lo que se está enseñando, para no rehacerlo si no cambia.
        pub shown: RefCell<Option<Recipe>>,
        /// Se está borrando desde aquí: no hay que decir que ya no existe.
        pub leaving: Cell<bool>,
    }

    impl Default for RecipePage {
        fn default() -> Self {
            RecipePage {
                client: OnceCell::new(),
                id: OnceCell::new(),
                // El título ya se lee en la ficha: en la cabecera sale cuando deja de verse
                header: adw::HeaderBar::builder().show_title(false).build(),
                favorite: gtk::ToggleButton::builder().action_name("recipe.favorite").build(),
                menu: gtk::MenuButton::builder()
                    .icon_name("view-more-symbolic")
                    .tooltip_text(gettext("Recipe Menu"))
                    .build(),
                print: gio::SimpleAction::new("print", None),
                export: gio::SimpleAction::new("export", None),
                copy_ingredients: gio::SimpleAction::new("copy-ingredients", None),
                edit: gio::SimpleAction::new("edit", None),
                duplicate: gio::SimpleAction::new("duplicate", None),
                delete: gio::SimpleAction::new("delete", None),
                view_photos: gio::SimpleAction::new("photos", None),
                report: gio::SimpleAction::new("report", None),
                banner: adw::Banner::builder().button_label(gettext("Re_view…")).build(),
                unsent: fact(
                    "network-offline-symbolic",
                    &gettext("No connection"),
                    &gettext("Your changes will be sent later"),
                ),
                gallery: gtk::ScrolledWindow::builder()
                    .vscrollbar_policy(gtk::PolicyType::Never)
                    .visible(false)
                    .build(),
                stack: gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).build(),
                scrolled: gtk::ScrolledWindow::builder()
                    .hscrollbar_policy(gtk::PolicyType::Never)
                    .focusable(true)
                    // Un panel de desplazamiento no puede llevar nombre ni descripción; un grupo, sí
                    .accessible_role(gtk::AccessibleRole::Group)
                    .build(),
                error: adw::StatusPage::new(),
                cover: Cover::banner(),
                title: gtk::Label::builder()
                    .xalign(0.0)
                    .wrap(true)
                    .wrap_mode(gtk::pango::WrapMode::WordChar)
                    .css_classes(["title-1"])
                    .accessible_role(gtk::AccessibleRole::Heading)
                    .build(),
                description: paragraph("", &["recipe-description"]),
                facts: adw::WrapBox::builder().child_spacing(18).line_spacing(6).build(),
                cook: gtk::Button::builder()
                    .halign(gtk::Align::Start)
                    .action_name("browser.cook")
                    .css_classes(["pill", "suggested-action"])
                    .margin_top(6)
                    .visible(false)
                    .build(),
                personal: OnceCell::new(),
                columns: gtk::Box::builder().spacing(36).build(),
                narrow: Cell::default(),
                shown: RefCell::default(),
                leaving: Cell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RecipePage {
        const NAME: &'static str = "RecetasRecipePage";
        type Type = super::RecipePage;
        type ParentType = adw::NavigationPage;
    }

    impl ObjectImpl for RecipePage {
        fn constructed(&self) {
            self.parent_constructed();
            // Con el atajo de la acción de la ventana que hace lo mismo (application.rs)
            let section = |items: &[(String, &str, &str)]| {
                let section = gio::Menu::new();
                for (label, action, keys) in items {
                    let item = gio::MenuItem::new(Some(label), Some(action));
                    if !keys.is_empty() {
                        item.set_attribute_value("accel", Some(&keys.to_variant()));
                    }
                    section.append_item(&item);
                }
                section
            };
            let menu = gio::Menu::new();
            let write =
                [(gettext("_Edit"), "recipe.edit", "<Control>e"), (gettext("_Duplicate"), "recipe.duplicate", "")];
            let take = [
                (gettext("_View Photos"), "recipe.photos", ""),
                (gettext("_Print…"), "recipe.print", "<Control>p"),
                (gettext("E_xport as PDF…"), "recipe.export", ""),
                (gettext("_Copy Ingredients"), "recipe.copy-ingredients", "<Control><Shift>c"),
            ];
            menu.append_section(None, &section(&write));
            menu.append_section(None, &section(&take));
            let remove = [(gettext("De_lete…"), "recipe.delete", ""), (gettext("_Report…"), "recipe.report", "")];
            menu.append_section(None, &section(&remove));
            self.menu.set_menu_model(Some(&menu));
            self.header.pack_end(&self.menu);
            self.header.pack_end(&self.favorite);

            let heading = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
            heading.append(&self.title);
            heading.append(&self.facts);
            self.unsent.set_visible(false);
            self.unsent.add_css_class("dimmed");
            heading.append(&self.unsent);
            heading.append(&self.description);
            self.cook.set_label(&gettext("_Cook"));
            self.cook.set_use_underline(true);
            heading.append(&self.cook);
            let content = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(24)
                .css_classes(["recipe-page"])
                .build();
            // La portada abre el visor, y debajo van las demás fotos
            let photos = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(9).build();
            photos.append(&self.cover);
            photos.append(&self.gallery);
            let click = gtk::GestureClick::new();
            click.connect_released(glib::clone!(
                #[weak(rename_to = page)]
                self.obj(),
                move |_, _, _, _| page.imp().view_photos.activate(None)
            ));
            self.cover.add_controller(click);
            content.append(&photos);
            content.append(&heading);
            content.append(&self.columns);
            self.scrolled.set_child(Some(&adw::Clamp::builder().maximum_size(980).child(&content).build()));

            self.stack.add_named(&self.scrolled, Some("recipe"));
            // Con el foco en el propio panel, el tabulador se saltaría la receta y daría la vuelta a la
            // ventana antes de llegar a «Cocinar»
            let keys = gtk::EventControllerKey::new();
            keys.connect_key_pressed(|keys, key, _, modifiers| {
                let plain = (modifiers & gtk::accelerator_get_default_mod_mask()).is_empty();
                let inside = keys.widget().filter(|scrolled| key == gdk::Key::Tab && plain && scrolled.is_focus());
                let moved = inside
                    .and_downcast::<gtk::ScrolledWindow>()
                    .and_then(|scrolled| scrolled.child())
                    .is_some_and(|content| content.child_focus(gtk::DirectionType::TabForward));
                if moved { glib::Propagation::Stop } else { glib::Propagation::Proceed }
            });
            self.scrolled.add_controller(keys);
            self.stack.add_named(&self.error, Some("error"));

            // Según lo que mida la ficha, no la ventana: la barra lateral puede estar o no
            let bin = adw::BreakpointBin::builder().width_request(300).height_request(150).child(&self.stack).build();
            let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
                adw::BreakpointConditionLengthType::MaxWidth,
                720.0,
                adw::LengthUnit::Sp,
            ));
            narrow.add_setter(&self.columns, "orientation", Some(&gtk::Orientation::Vertical.to_value()));
            narrow.add_setter(&self.columns, "spacing", Some(&24.to_value()));
            on_breakpoint(&narrow, &*self.obj(), |page, narrow| {
                page.imp().narrow.set(narrow);
                page.fit_cover();
            });
            bin.add_breakpoint(narrow);

            let view = adw::ToolbarView::new();
            view.add_top_bar(&self.header);
            view.add_top_bar(&self.banner);
            view.set_content(Some(&bin));
            self.obj().set_child(Some(&view));
        }
    }

    impl WidgetImpl for RecipePage {
        /// Al abrirse, el foco va a la receta entera y no al primer botón que haya: desde ahí se baja
        /// con las flechas, y un lector de pantalla dice lo que se sabe de ella.
        fn grab_focus(&self) -> bool {
            self.scrolled.grab_focus() || self.parent_grab_focus()
        }
    }

    impl NavigationPageImpl for RecipePage {
        fn shown(&self) {
            self.parent_shown();
            // Para bajar por la receta con el teclado nada más abrirla
            self.scrolled.grab_focus();
        }
    }
}

glib::wrapper! {
    pub struct RecipePage(ObjectSubclass<imp::RecipePage>)
        @extends adw::NavigationPage, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl RecipePage {
    pub fn new(client: &Client, id: &str) -> Self {
        let page: Self = glib::Object::new();
        page.imp().client.set(client.clone()).expect("the client is only set here");
        // Lo de la cuenta, entre lo que se sabe de la receta y cómo se hace: como en la web
        let personal = PersonalPanel::new(client);
        personal.insert_before(
            &page.imp().columns.parent().expect("constructed puts the columns in the page"),
            Some(&page.imp().columns),
        );
        assert!(page.imp().personal.set(personal).is_ok(), "the panel is only set here");
        page.imp().id.set(id.to_owned()).expect("the recipe is only set here");
        // Por el primer paso sin hacer
        page.imp().cook.set_action_target_value(Some(&(id, 0u32).to_variant()));
        page.imp().banner.set_detailed_action_name(&format!("browser.resolve::{id}"));
        page.setup();
        // Hasta que se sepa cómo se llama: abierta desde fuera puede no estar en la copia local
        page.set_title(&gettext("Recipes"));
        page.reload();
        page.show_status();
        page
    }

    fn client(&self) -> &Client {
        self.imp().client.get().expect("RecipePage::new sets the client")
    }

    fn id(&self) -> &str {
        self.imp().id.get().expect("RecipePage::new sets the recipe")
    }

    fn setup(&self) {
        let favorite = gio::ActionEntry::builder("favorite")
            .state(false.to_variant())
            .activate(glib::clone!(
                #[weak(rename_to = page)]
                self,
                move |_, _, _| page.toggle_favorite()
            ))
            .build();
        let actions = gio::SimpleActionGroup::new();
        actions.add_action_entries([favorite]);
        let imp = self.imp();
        imp.print.connect_activate(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_, _| page.print()
        ));
        imp.export.connect_activate(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_, _| page.export()
        ));
        imp.copy_ingredients.connect_activate(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_, _| page.copy_ingredients()
        ));
        let open_editor = |action: &gio::SimpleAction, copy: bool| {
            action.connect_activate(glib::clone!(
                #[weak(rename_to = page)]
                self,
                move |_, _| {
                    let _ = page.activate_action("browser.edit", Some(&(page.id(), copy).to_variant()));
                }
            ));
        };
        open_editor(&imp.edit, false);
        open_editor(&imp.duplicate, true);
        imp.delete.connect_activate(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_, _| page.ask_to_delete()
        ));
        // Se explica en una página del servidor, que también dice lo que no se admite
        imp.report.connect_activate(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_, _| {
                let address = page.client().page_url(&format!("/denunciar/{}", page.id()));
                open_in_browser(&address, page.root().and_downcast::<gtk::Window>().as_ref());
            }
        ));
        imp.view_photos.connect_activate(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_, _| page.open_photo(0)
        ));
        for action in [
            &imp.print,
            &imp.export,
            &imp.copy_ingredients,
            &imp.edit,
            &imp.duplicate,
            &imp.delete,
            &imp.view_photos,
            &imp.report,
        ] {
            // Hasta que no se sepa qué lleva la receta
            action.set_enabled(false);
            actions.add_action(action);
        }
        self.insert_action_group("recipe", Some(&actions));
        self.client().connect_recipe_changed(self, |page, id| {
            if page.id() == id {
                page.reload();
            }
        });
        self.client().connect_synced(self, Self::reload);
        self.client().connect_status_changed(self, Self::show_status);
        self.imp().scrolled.vadjustment().connect_value_changed(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |adjustment| {
                let title = &page.imp().title;
                let bottom = title.compute_bounds(&page.imp().scrolled).map_or(0.0, |b| b.y() + b.height());
                page.imp().header.set_show_title(adjustment.value() > 0.0 && bottom < 0.0);
            }
        ));
    }

    fn toggle_favorite(&self) {
        let favorite = !self.imp().favorite.is_active();
        match self.client().set_favorite(self.id(), favorite) {
            Ok(()) if !favorite => self.offer_undo(),
            Ok(()) => {}
            Err(e) => toast(self, &explain(&e)),
        }
    }

    fn offer_undo(&self) {
        let (client, id, window) = (self.client().clone(), self.id().to_owned(), self.root());
        let window = window.map(|window| window.downgrade());
        offer_undo(self, &gettext("Removed from favorites"), None, move || {
            // La ficha puede haberse cerrado ya; la ventana, no
            if let Err(e) = client.set_favorite(&id, true)
                && let Some(window) = window.as_ref().and_then(glib::WeakRef::upgrade)
            {
                toast(&window, &explain(&e));
            }
        });
    }

    /// La receta que se está viendo y por cuánto se multiplican sus cantidades.
    fn shown(&self) -> Option<(Recipe, f64)> {
        let recipe = self.imp().shown.borrow().clone()?;
        let factor = self.client().kitchen().progress(&recipe.summary).factor;
        Some((recipe, factor))
    }

    /// Abre el diálogo de impresión, del que también sale un PDF.
    fn print(&self) {
        let Some((recipe, factor)) = self.shown() else { return };
        let window = self.root().and_downcast::<gtk::Window>();
        let failed = gettext("The recipe could not be printed");
        let page = self.downgrade();
        crate::print::print(&recipe, factor, window.as_ref(), move |e| {
            tracing::warn!("could not print the recipe: {e}");
            if let Some(page) = page.upgrade() {
                toast(&page, &failed);
            }
        });
    }

    /// Guarda la ficha en PDF que compone el servidor, con las cantidades que se están viendo. Primero se
    /// pide, que es lo que puede fallar, y después se pregunta dónde dejarla.
    fn export(&self) {
        let Some((recipe, factor)) = self.shown() else { return };
        let title = recipe.summary.title;
        let name = crate::print::file_name(&title);
        let filter = gtk::FileFilter::new();
        filter.set_name(Some(&gettext("PDF Documents")));
        filter.add_mime_type("application/pdf");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dialog = gtk::FileDialog::builder()
            .title(gettext("Export as PDF"))
            .modal(true)
            .initial_name(format!("{name}.pdf"))
            .filters(&filters)
            .default_filter(&filter)
            .build();
        let window = self.root().and_downcast::<gtk::Window>();
        let id = self.id().to_owned();
        // Fuera de la macro: `xgettext` no ve los textos que van dentro
        let (exported, failed) = (gettext("Recipe exported"), gettext("The file could not be saved"));
        self.imp().export.set_enabled(false);
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = page)]
            self,
            async move {
                let sheet = page.client().request(|library| async move { library.sheet(&id, factor).await }).await;
                page.imp().export.set_enabled(page.imp().shown.borrow().is_some());
                let sheet = match sheet {
                    Ok(sheet) => sheet,
                    Err(e) => return toast(&page, &explain(&e)),
                };
                // Cerrar el selector sin elegir nada no es un error
                let Ok(file) = dialog.save_future(window.as_ref()).await else { return };
                let saved = file.replace_contents_future(sheet, None, false, gio::FileCreateFlags::REPLACE_DESTINATION);
                match saved.await {
                    Ok(_) => toast(&page, &exported),
                    Err((_, e)) => {
                        tracing::warn!("could not save the sheet: {e}");
                        toast(&page, &failed);
                    }
                }
            }
        ));
    }

    /// Deja en el portapapeles los ingredientes, con las cantidades que se están viendo.
    fn copy_ingredients(&self) {
        let Some((recipe, factor)) = self.shown() else { return };
        let Some(detail) = recipe.detail.as_ref().filter(|detail| !detail.ingredients.is_empty()) else { return };
        let times = times(factor);
        let list = list_text(&detail.ingredients, factor, decimal(), &times);
        // Para cuántos son, o por cuánto se han multiplicado
        let amount = people(recipe.summary.servings, factor).map(servings).or((!is_one(factor)).then_some(times));
        let head = [Some(recipe.summary.title.clone()), amount].into_iter().flatten().collect::<Vec<_>>().join("\n");
        self.clipboard().set_text(&format!("{head}\n\n{list}"));
        toast(self, &gettext("Ingredients copied"));
    }

    /// Abre el editor con la receta, si la cuenta puede cambiarla.
    pub fn activate_edit(&self) {
        self.imp().edit.activate(None);
    }

    /// Borra la receta, después de preguntar. Se puede deshacer desde el aviso que sale después.
    fn ask_to_delete(&self) {
        let Some((recipe, _)) = self.shown() else { return };
        // Translators: {title} is the title of a recipe.
        let heading = crate::i18n::fill(&gettext("Delete “{title}”?"), &[("title", &recipe.summary.title)]);
        let dialog = adw::AlertDialog::new(Some(&heading), Some(&gettext("You can undo it right afterwards")));
        dialog.add_responses(&[("cancel", &gettext("_Cancel")), ("delete", &gettext("_Delete"))]);
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        glib::spawn_future_local(glib::clone!(
            #[strong(rename_to = page)]
            self,
            async move {
                if dialog.choose_future(Some(&page)).await != "delete" {
                    return;
                }
                page.imp().leaving.set(true);
                match page.client().delete_recipe(page.id()) {
                    Ok(()) => drop(page.activate_action("browser.deleted", Some(&page.id().to_variant()))),
                    Err(e) => {
                        page.imp().leaving.set(false);
                        toast(&page, &explain(&e));
                    }
                }
            }
        ));
    }

    /// Abre el visor por una foto.
    fn open_photo(&self, index: usize) {
        let target = (self.id(), u32::try_from(index).unwrap_or(0)).to_variant();
        let _ = self.activate_action("browser.photos", Some(&target));
    }

    /// Las fotos de la receta: la portada se puede pulsar, y las demás van debajo, en pequeño.
    fn show_gallery(&self, photos: &[Photo]) {
        let imp = self.imp();
        imp.view_photos.set_enabled(!photos.is_empty());
        imp.cover.set_cursor_from_name(if photos.is_empty() { None } else { Some("pointer") });
        let scale = self.scale_factor().unsigned_abs();
        let strip = gtk::Box::builder().spacing(9).build();
        for (index, photo) in photos.iter().enumerate().skip(1) {
            let thumbnail = picture(self.client(), photo, THUMBNAIL.0.unsigned_abs() * scale, gtk::ContentFit::Cover);
            thumbnail.set_size_request(THUMBNAIL.0, THUMBNAIL.1);
            let name = photo_name(photo, index, photos.len());
            let button =
                gtk::Button::builder().child(&thumbnail).tooltip_text(&name).css_classes(["photo-thumbnail"]).build();
            button.set_overflow(gtk::Overflow::Hidden);
            button.update_property(&[gtk::accessible::Property::Label(&name)]);
            button.connect_clicked(glib::clone!(
                #[weak(rename_to = page)]
                self,
                move |_| page.open_photo(index)
            ));
            strip.append(&button);
        }
        imp.gallery.set_child(Some(&strip));
        imp.gallery.set_visible(photos.len() > 1);
    }

    /// Imprime la receta, si ya se ha cargado.
    pub fn activate_print(&self) {
        self.imp().print.activate(None);
    }

    /// Copia los ingredientes, si los hay.
    pub fn activate_copy_ingredients(&self) {
        self.imp().copy_ingredients.activate(None);
    }

    /// Abre el modo cocina, si hay pasos que seguir.
    pub fn cook(&self) {
        let button = &self.imp().cook;
        if button.is_visible() {
            button.emit_clicked();
        }
    }

    /// Vuelve a leer la copia local.
    fn reload(&self) {
        if self.imp().leaving.get() {
            return;
        }
        match self.client().library().recipe(self.id()) {
            Ok(Some(recipe)) => self.show_recipe(recipe),
            Ok(None) => self.show_missing(),
            Err(e) => tracing::warn!("could not read the local copy: {e}"),
        }
    }

    /// No está en la copia: ya no existe o, si aún no han llegado todas, puede que falte por llegar.
    fn show_missing(&self) {
        let imp = self.imp();
        let complete = self.client().library().is_complete();
        let status = self.client().status();
        self.show_loading();
        imp.favorite.set_visible(false);
        imp.menu.set_visible(false);
        imp.shown.take();
        let page = match status.offline {
            _ if complete => {
                imp.error.set_icon_name(Some("user-trash-symbolic"));
                imp.error.set_title(&gettext("This Recipe No Longer Exists"));
                imp.error.set_description(None);
                imp.error.set_child(gtk::Widget::NONE);
                "error"
            }
            Some(reason) => {
                imp.error.set_icon_name(Some("network-offline-symbolic"));
                imp.error.set_title(&gettext("Could Not Load the Recipe"));
                imp.error.set_description(Some(&glib::markup_escape_text(&reason)));
                let retry = gtk::Button::builder()
                    .label(gettext("_Try Again"))
                    .use_underline(true)
                    .halign(gtk::Align::Center)
                    .action_name("win.refresh")
                    .build();
                retry.add_css_class("pill");
                imp.error.set_child(Some(&retry));
                "error"
            }
            None => "recipe",
        };
        imp.stack.set_visible_child_name(page);
    }

    /// Lo que falta por mandar de esta receta, y si hay que decidir algo.
    fn show_status(&self) {
        let imp = self.imp();
        if imp.shown.borrow().is_none() {
            self.reload();
        }
        let status = self.client().status();
        imp.unsent.set_visible(status.offline.is_some() && status.waiting.recipes.contains(self.id()));
        let trouble = status.waiting.troubles.iter().find(|recipe| recipe.id == self.id());
        if let Some(recipe) = trouble {
            imp.banner.set_title(&match recipe.trouble.reason {
                Reason::Changed => gettext("Someone else has also changed this recipe"),
                Reason::Gone => gettext("Someone has deleted this recipe, which you had changed"),
                Reason::Refused => gettext("Your changes to this recipe have not been saved"),
            });
        }
        // Para decidir hace falta conexión
        imp.banner.set_revealed(trouble.is_some() && status.offline.is_none());
    }

    fn fill_columns(&self, widgets: impl IntoIterator<Item = gtk::Widget>) {
        let columns = &self.imp().columns;
        while let Some(child) = columns.first_child() {
            columns.remove(&child);
        }
        for widget in widgets {
            columns.append(&widget);
        }
    }

    fn show_recipe(&self, recipe: Recipe) {
        let imp = self.imp();
        imp.favorite.set_visible(true);
        imp.menu.set_visible(true);
        self.show_favorite(recipe.summary.personal.is_favorite);
        let before = imp.shown.replace(Some(recipe.clone()));
        if let Some(personal) = imp.personal.get() {
            personal.show(&recipe.summary);
        }
        let same = before.is_some_and(|mut before| {
            // Lo de la cuenta y la media cambian sin que cambie la receta: los enseña su panel
            before.summary.personal = recipe.summary.personal.clone();
            before.summary.average_rating = recipe.summary.average_rating;
            before.summary.ratings_count = recipe.summary.ratings_count;
            before == recipe
        });
        if same {
            return;
        }
        let summary = &recipe.summary;
        self.set_title(&summary.title);
        imp.title.set_label(&summary.title);
        imp.cover.show(self.client(), summary, COVER_WIDTH);
        self.fit_cover();
        let description = summary.description.as_deref().unwrap_or_default().trim();
        imp.description.set_label(description);
        imp.description.set_visible(!description.is_empty());
        self.show_facts(summary, recipe.detail.as_ref());
        self.show_detail(&recipe);
        imp.stack.set_visible_child_name("recipe");
    }

    fn fit_cover(&self) {
        let imp = self.imp();
        let photo = imp.shown.borrow().as_ref().is_some_and(|recipe| recipe.summary.cover.is_some());
        let (wide, narrow) = if photo { PHOTO_HEIGHT } else { DRAWING_HEIGHT };
        imp.cover.set_height_request(if imp.narrow.get() { narrow } else { wide });
    }

    fn show_favorite(&self, favorite: bool) {
        let imp = self.imp();
        if imp.favorite.is_active() != favorite || imp.favorite.icon_name().is_none() {
            let (icon, tooltip) = if favorite {
                ("recetas-favorite-symbolic", gettext("Remove from Favorites"))
            } else {
                ("recetas-favorite-outline-symbolic", gettext("Add to Favorites"))
            };
            imp.favorite.set_active(favorite);
            imp.favorite.set_icon_name(icon);
            imp.favorite.set_tooltip_text(Some(&tooltip));
        }
    }

    /// Lo que se sabe de la receta, cada cosa con su icono.
    fn show_facts(&self, recipe: &RecipeSummary, detail: Option<&RecipeDetail>) {
        let imp = self.imp();
        while let Some(child) = imp.facts.first_child() {
            imp.facts.remove(&child);
        }
        let tags = detail.map(|detail| detail.tags.iter().map(|tag| tag.name.as_str()).collect::<Vec<_>>().join(", "));
        let facts = [
            ("recetas-clock-symbolic", gettext("Time"), cooking_time(recipe)),
            ("recetas-servings-symbolic", gettext("Servings"), recipe.servings.map(servings)),
            ("recetas-difficulty-symbolic", gettext("Difficulty"), recipe.difficulty.as_deref().and_then(difficulty)),
            (
                crate::widgets::cover::category_icon(recipe.icon()),
                gettext("Category"),
                recipe.category.as_ref().map(|category| category.name.clone()),
            ),
            ("recetas-source-symbolic", gettext("Source"), recipe.source.as_ref().map(|source| source.name.clone())),
            ("recetas-tag-symbolic", gettext("Tags"), tags.filter(|tags| !tags.is_empty())),
        ];
        let facts: Vec<_> = facts.into_iter().filter_map(|(icon, name, value)| Some((icon, name, value?))).collect();
        for (icon, name, value) in &facts {
            imp.facts.append(&fact(icon, name, value));
        }
        imp.facts.set_visible(!facts.is_empty());
        // Lo que recibe el foco al abrir la receta cuenta lo que se sabe de ella: un lector de pantalla
        // lo dice de una vez, sin tener que buscarlo por la ventana. Cómo se llama ya lo dice la página
        let description = recipe.description.as_deref().map(str::trim).filter(|text| !text.is_empty());
        let known = facts.iter().map(|(_, name, value)| format!("{name}: {value}"));
        let spoken: Vec<_> = description.map(str::to_owned).into_iter().chain(known).collect();
        imp.scrolled.update_property(&[
            gtk::accessible::Property::Label(&gettext("Recipe")),
            gtk::accessible::Property::Description(&spoken.join(". ")),
        ]);
    }

    fn show_detail(&self, recipe: &Recipe) {
        let Some(detail) = &recipe.detail else { return self.show_loading() };
        let imp = self.imp();
        imp.cook.set_visible(!detail.steps.is_empty());
        imp.print.set_enabled(true);
        imp.export.set_enabled(true);
        imp.copy_ingredients.set_enabled(!detail.ingredients.is_empty());
        imp.duplicate.set_enabled(true);
        // La de otra persona no se puede cambiar, pero sí duplicar
        imp.edit.set_enabled(detail.can_edit);
        self.show_gallery(&detail.images);
        imp.delete.set_enabled(detail.can_edit);
        imp.report.set_enabled(!detail.can_edit);
        if detail.ingredients.is_empty() && detail.steps.is_empty() {
            let nothing = paragraph(&gettext("This recipe has no ingredients or steps yet"), &["dimmed"]);
            return self.fill_columns([nothing.upcast()]);
        }
        let (kitchen, summary) = (self.client().kitchen(), &recipe.summary);
        let ingredients = (!detail.ingredients.is_empty()).then(|| {
            let list = IngredientList::new(kitchen, summary, &detail.ingredients);
            // Un paso largo pediría todo el ancho y los arrinconaría
            list.set_width_request(INGREDIENTS_WIDTH);
            list.upcast()
        });
        let steps = (!detail.steps.is_empty()).then(|| StepList::new(kitchen, summary, &detail.steps).upcast());
        self.fill_columns(ingredients.into_iter().chain(steps));
    }

    fn show_loading(&self) {
        let loading = waiting();
        loading.set_hexpand(true);
        loading.set_margin_top(24);
        let imp = self.imp();
        imp.cook.set_visible(false);
        for action in [
            &imp.print,
            &imp.export,
            &imp.copy_ingredients,
            &imp.edit,
            &imp.duplicate,
            &imp.delete,
            &imp.view_photos,
            &imp.report,
        ] {
            action.set_enabled(false);
        }
        self.show_gallery(&[]);
        self.fill_columns([loading.upcast()]);
    }
}

fn fact(icon: &str, name: &str, value: &str) -> gtk::Box {
    let fact = gtk::Box::builder().spacing(6).tooltip_text(name).css_classes(["recipe-fact"]).build();
    fact.append(&gtk::Image::builder().icon_name(icon).accessible_role(gtk::AccessibleRole::Presentation).build());
    let text = gtk::Label::builder().label(value).wrap(true).xalign(0.0).build();
    text.update_property(&[gtk::accessible::Property::Label(&format!("{name}: {value}"))]);
    fact.append(&text);
    fact
}
