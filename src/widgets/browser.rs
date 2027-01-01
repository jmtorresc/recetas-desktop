//! Lo que se ve con la sesión abierta: la barra lateral y, al lado, el listado y las fichas. En una
//! ventana estrecha se ve una cosa cada vez. El modo cocina va encima de todo.

use std::cell::OnceCell;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use gtk::glib;
use recetas_core::Error;
use recetas_core::library::Choice;
use recetas_core::model::{PersonalChange, Recipe};

use crate::application::settings;
use crate::client::Client;
use crate::i18n::{explain, today};
use crate::watch::watch;
use crate::widgets::cook_page::CookPage;
use crate::widgets::editor_page::{EditorPage, Start};
use crate::widgets::photo_viewer::PhotoViewer;
use crate::widgets::recipe_list::RecipeList;
use crate::widgets::recipe_page::RecipePage;
use crate::widgets::sidebar::{Section, Sidebar};
use crate::widgets::timer_bar::TimerBar;
use crate::widgets::unsaved::{self, Answer};
use crate::window::{Target, offer_undo, show_toast, toast};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Browser {
        pub client: OnceCell<Client>,
        pub list: OnceCell<RecipeList>,
        /// Las recetas y, encima, el modo cocina o el editor.
        pub layers: adw::NavigationView,
        /// Los avisos, por encima de la barra de los temporizadores.
        pub toasts: adw::ToastOverlay,
        pub split: adw::NavigationSplitView,
        pub sidebar: Sidebar,
        pub navigation: adw::NavigationView,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Browser {
        const NAME: &'static str = "RecetasBrowser";
        type Type = super::Browser;
        type ParentType = adw::Bin;

        fn class_init(class: &mut Self::Class) {
            // Una receta por un paso, desde 1; con 0, por el primero sin hacer
            let kind = <(String, u32)>::static_variant_type();
            class.install_action("browser.cook", Some(&kind), |browser, _, target| {
                if let Some((id, step)) = target.and_then(<(String, u32)>::from_variant) {
                    browser.cook(&id, step);
                }
            });
            // Las fotos de una receta, desde una de ellas
            class.install_action("browser.photos", Some(&kind), |browser, _, target| {
                if let Some((id, index)) = target.and_then(<(String, u32)>::from_variant) {
                    browser.show_photos(&id, usize::try_from(index).unwrap_or(0));
                }
            });
            class.install_action("browser.new-recipe", None, |browser, _, _| browser.new_recipe());
            // Una receta y si lo que se quiere es otra igual
            let kind = <(String, bool)>::static_variant_type();
            class.install_action("browser.edit", Some(&kind), |browser, _, target| {
                if let Some((id, copy)) = target.and_then(<(String, bool)>::from_variant) {
                    browser.edit_recipe(&id, copy);
                }
            });
            class.install_action("browser.deleted", Some(glib::VariantTy::STRING), |browser, _, target| {
                if let Some(id) = target.and_then(glib::Variant::str) {
                    browser.deleted(id);
                }
            });
            class.install_action("browser.resolve", Some(glib::VariantTy::STRING), |browser, _, target| {
                if let Some(id) = target.and_then(glib::Variant::str) {
                    browser.resolve(id);
                }
            });
        }
    }

    impl ObjectImpl for Browser {}
    impl WidgetImpl for Browser {}
    impl BinImpl for Browser {}
}

glib::wrapper! {
    pub struct Browser(ObjectSubclass<imp::Browser>)
        @extends adw::Bin, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Browser {
    pub fn new(client: &Client) -> Self {
        let browser: Self = glib::Object::new();
        browser.setup(client);
        browser.open_section(Section::from_key(&settings().string("section")));
        browser
    }

    fn setup(&self, client: &Client) {
        let imp = self.imp();
        let list = RecipeList::new(client);
        imp.navigation.add(&list);
        // El título de lo que se esté viendo es también el de la ventana
        let content = adw::NavigationPage::builder().title(gettext("Recipes")).child(&imp.navigation).build();
        imp.split.set_sidebar(Some(&imp.sidebar));
        imp.split.set_content(Some(&content));
        imp.split.set_min_sidebar_width(220.0);
        imp.split.set_max_sidebar_width(280.0);

        // En la ventana más pequeña (window.rs) tiene que caber también la barra de los temporizadores
        let bin = adw::BreakpointBin::builder().width_request(360).height_request(200).child(&imp.split).build();
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            640.0,
            adw::LengthUnit::Sp,
        ));
        narrow.add_setter(&imp.split, "collapsed", Some(&true.to_value()));
        bin.add_breakpoint(narrow);

        // Los temporizadores siguen a la vista fuera del modo cocina
        let timers = TimerBar::default();
        timers.set_kitchen(client.kitchen());
        imp.toasts.set_child(Some(&bin));
        let recipes = adw::ToolbarView::builder()
            .content(&imp.toasts)
            .bottom_bar_style(adw::ToolbarStyle::RaisedBorder)
            .reveal_bottom_bars(!client.kitchen().timers().is_empty())
            .build();
        recipes.add_bottom_bar(&timers);
        let kitchen = client.kitchen().downgrade();
        watch(client.kitchen(), "timers-changed", &recipes, move |recipes, _| {
            recipes.set_reveal_bottom_bars(kitchen.upgrade().is_some_and(|kitchen| !kitchen.timers().is_empty()));
        });
        imp.layers
            .add(&adw::NavigationPage::builder().title(gettext("Recipes")).tag("recipes").child(&recipes).build());
        imp.layers.connect_visible_page_notify(glib::clone!(
            #[weak(rename_to = browser)]
            self,
            move |_| browser.listen_to_search()
        ));
        self.set_child(Some(&imp.layers));

        imp.split.connect_collapsed_notify(glib::clone!(
            #[weak(rename_to = browser)]
            self,
            move |split| {
                browser.imp().sidebar.set_page_mode(split.is_collapsed());
                browser.list().set_narrow(split.is_collapsed());
                browser.listen_to_search();
            }
        ));
        imp.split.connect_show_content_notify(glib::clone!(
            #[weak(rename_to = browser)]
            self,
            move |_| browser.listen_to_search()
        ));
        imp.navigation.connect_visible_page_notify(glib::clone!(
            #[weak(rename_to = browser)]
            self,
            move |_| browser.listen_to_search()
        ));
        imp.sidebar.connect_chosen(glib::clone!(
            #[weak(rename_to = browser)]
            self,
            move |sidebar| browser.open_section(sidebar.selected())
        ));
        list.connect_opened(glib::clone!(
            #[weak(rename_to = browser)]
            self,
            move |_, id| browser.open_recipe(id)
        ));
        list.connect_section(glib::clone!(
            #[weak(rename_to = browser)]
            self,
            move |_, section| browser.open_section(section)
        ));
        imp.client.set(client.clone()).expect("setup is only called once");
        imp.list.set(list).expect("setup is only called once");
        self.listen_to_search();
        self.fill_sidebar();
        client.connect_synced(self, Self::sections_changed);
        // Lo que se cambia aquí también cambia cuántas hay de cada cosa
        client.connect_recipe_changed(self, |browser, _| browser.sections_changed());
        client.connect_refused(self, |browser, text| toast(browser.notices(), text));
    }

    /// Con el listado a la vista, escribir busca, aunque el foco esté en la barra lateral.
    fn listen_to_search(&self) {
        let imp = self.imp();
        let in_list = imp.navigation.visible_page().is_some_and(|page| page.is::<RecipeList>());
        let visible = in_list && !self.is_covered() && (!imp.split.is_collapsed() || imp.split.shows_content());
        self.list().search_from(visible.then_some(self.upcast_ref()));
    }

    fn client(&self) -> &Client {
        self.imp().client.get().expect("setup sets the client")
    }

    fn list(&self) -> &RecipeList {
        self.imp().list.get().expect("setup sets the list")
    }

    fn open_section(&self, section: Section) {
        self.show_section(section, false);
        self.imp().split.set_show_content(true);
    }

    fn show_section(&self, section: Section, keep_search: bool) {
        let imp = self.imp();
        if let Err(e) = settings().set_string("section", &section.key()) {
            tracing::warn!("could not remember the section: {e}");
        }
        imp.sidebar.select(&section);
        let name = imp.sidebar.title_of(&section).unwrap_or_default();
        imp.navigation.pop_to_tag("list");
        self.list().set_section(section, &name, keep_search);
    }

    /// Abre una receta. Sin identificador, la misma búsqueda en todas las recetas.
    fn open_recipe(&self, id: &str) {
        if id.is_empty() {
            self.show_section(Section::All, true);
        } else {
            self.imp().navigation.push(&RecipePage::new(self.client(), id));
        }
    }

    fn fill_sidebar(&self) {
        let library = self.client().library();
        match library.categories().and_then(|categories| Ok((categories, library.tags()?))) {
            Ok((categories, tags)) => self.imp().sidebar.fill(&categories, &tags),
            Err(e) => tracing::warn!("could not read the local copy: {e}"),
        }
    }

    fn sections_changed(&self) {
        self.fill_sidebar();
        let sidebar = &self.imp().sidebar;
        match sidebar.title_of(&sidebar.selected()) {
            Some(name) => self.list().set_name(&name),
            // La categoría que se recordaba ya no existe
            None => self.show_section(Section::All, false),
        }
    }

    /// Han cambiado las categorías o las etiquetas: la barra lateral las enseña ya, y las recetas, que
    /// llevan dentro sus nombres, se vuelven a pedir.
    pub fn catalogs_changed(&self) {
        self.sections_changed();
        self.client().sync(true);
    }

    /// Al abrir, para que el teclado sirva sin tener que tocar antes la ventana.
    pub fn focus(&self) {
        self.imp().sidebar.focus_list();
    }

    /// Mira si hay algo nuevo y manda lo que falte.
    pub fn refresh(&self) {
        self.client().sync(true);
    }

    /// El modo cocina, si está abierto.
    fn cooking(&self) -> Option<CookPage> {
        self.imp().layers.visible_page().and_downcast()
    }

    /// Cocina una receta desde un paso.
    pub fn cook(&self, id: &str, step: u32) {
        let recipe = self.client().library().recipe(id).unwrap_or_else(|e| {
            tracing::warn!("could not read the local copy: {e}");
            None
        });
        let ready = |recipe: &Recipe| recipe.detail.as_ref().is_some_and(|detail| !detail.steps.is_empty());
        let Some(recipe) = recipe.filter(ready) else {
            // Se ha borrado, o ya no tiene pasos: la ficha lo cuenta, salvo que se esté escribiendo otra
            if self.cooking().is_some() {
                self.imp().layers.pop();
            }
            if !self.is_covered() {
                self.open_recipe(id);
            }
            return;
        };
        if let Some(page) = self.cooking() {
            page.open(recipe, step);
        } else {
            let page = CookPage::new(self.client());
            page.open(recipe, step);
            page.connect_finished(glib::clone!(
                #[weak(rename_to = browser)]
                self,
                move |_, id| browser.offer_cooked(id)
            ));
            self.imp().layers.push(&page);
        }
    }

    /// Abre el visor con las fotos de una receta.
    fn show_photos(&self, id: &str, index: usize) {
        if self.is_covered() {
            return;
        }
        let recipe = self.client().library().recipe(id).ok().flatten();
        let photos = recipe.as_ref().and_then(|recipe| recipe.detail.as_ref()).map(|detail| detail.images.clone());
        if let Some((recipe, photos)) = recipe.zip(photos.filter(|photos| !photos.is_empty())) {
            let viewer = PhotoViewer::new(self.client(), &recipe.summary.title, photos, index);
            self.imp().layers.push(&viewer);
        }
    }

    /// Al acabar de cocinar: que aproveche y, si hoy no se había apuntado, un botón para apuntarlo.
    fn offer_cooked(&self, id: &str) {
        let day = today();
        let last =
            self.client().library().recipe(id).ok().flatten().map(|recipe| recipe.summary.personal.last_cooked_on);
        let notice = adw::Toast::builder().title(gettext("Enjoy your meal!")).timeout(10).build();
        if last.is_some_and(|last| last.as_deref() != Some(day.as_str())) {
            notice.set_button_label(Some(&gettext("_Note It as Cooked")));
            let (weak, client, id) = (self.downgrade(), self.client().clone(), id.to_owned());
            notice.connect_button_clicked(move |_| {
                // El día se mira al pulsar: puede haber pasado la medianoche
                let change = PersonalChange::Cooked { day: today(), cooked: true };
                if let Err(e) = client.annotate(&id, change)
                    && let Some(browser) = weak.upgrade()
                {
                    toast(browser.notices(), &explain(&e));
                }
            });
        }
        show_toast(self.notices(), notice);
    }

    /// Cocina la receta que se está viendo.
    pub fn cook_visible(&self) {
        if let Some(page) = self.visible_recipe() {
            page.cook();
        }
    }

    /// Si el modo cocina o el editor tapan las recetas.
    pub fn is_covered(&self) -> bool {
        self.imp().layers.visible_page().and_then(|page| page.tag()).is_some_and(|tag| tag != "recipes")
    }

    // ---- Escribir ------------------------------------------------------------------------------

    /// El editor, si está abierto: puede estar debajo del modo cocina.
    fn editor(&self) -> Option<EditorPage> {
        self.imp().layers.find_page("editor").and_downcast()
    }

    /// Si hay una receta a medio escribir.
    pub fn has_unsaved(&self) -> bool {
        self.editor().is_some_and(|editor| editor.is_dirty())
    }

    /// Pregunta si se descarta lo que se está escribiendo. `true` si no hay nada o se acepta perderlo.
    pub async fn confirm_leaving(&self) -> bool {
        match self.editor() {
            Some(editor) => editor.confirm_discard().await,
            None => true,
        }
    }

    pub fn new_recipe(&self) {
        self.edit(Start::New);
    }

    /// Cambia la receta que se está viendo.
    pub fn edit_visible(&self) {
        if let Some(page) = self.visible_recipe() {
            page.activate_edit();
        }
    }

    fn edit_recipe(&self, id: &str, copy: bool) {
        match self.client().library().recipe(id) {
            Ok(Some(recipe)) if recipe.detail.is_some() => {
                self.edit(if copy { Start::Copy(recipe) } else { Start::Edit(recipe) });
            }
            Ok(_) => {}
            Err(e) => tracing::warn!("could not read the local copy: {e}"),
        }
    }

    fn edit(&self, start: Start) {
        if self.is_covered() {
            return;
        }
        let page = EditorPage::new(self.client(), start);
        page.connect_closed(glib::clone!(
            #[weak(rename_to = browser)]
            self,
            move |page| {
                browser.imp().layers.pop_to_tag("recipes");
                browser.imp().layers.remove(page);
            }
        ));
        let (created_text, saved_text) = (gettext("Recipe created"), gettext("Recipe saved"));
        let waiting_text = gettext("Saved: it will be sent later");
        page.connect_saved(glib::clone!(
            #[weak(rename_to = browser)]
            self,
            move |page, id, created, waiting| {
                let imp = browser.imp();
                imp.layers.pop_to_tag("recipes");
                imp.layers.remove(page);
                if created {
                    imp.navigation.pop_to_tag("list");
                    browser.open_recipe(id);
                    imp.split.set_show_content(true);
                }
                let text = match (waiting, created) {
                    (true, _) => &waiting_text,
                    (false, true) => &created_text,
                    (false, false) => &saved_text,
                };
                toast(browser.notices(), text);
            }
        ));
        self.imp().layers.push(&page);
    }

    /// Una receta se ha borrado: deja de verse, y se puede recuperar.
    fn deleted(&self, id: &str) {
        self.imp().navigation.pop_to_tag("list");
        let (weak, client, id) = (self.downgrade(), self.client().clone(), id.to_owned());
        // Con más tiempo que un aviso cualquiera: es la única ocasión de arrepentirse
        offer_undo(self.notices(), &gettext("Recipe deleted"), Some(10), move || {
            let (weak, client, id) = (weak.clone(), client.clone(), id.clone());
            glib::spawn_future_local(async move {
                match (client.restore_recipe(&id).await, weak.upgrade()) {
                    (Err(e), Some(browser)) if !matches!(e, Error::SignedOut) => {
                        toast(browser.notices(), &explain(&e));
                    }
                    _ => {}
                }
            });
        });
    }

    /// Pregunta qué hacer con lo que se escribió de una receta y el servidor no quiso guardar.
    fn resolve(&self, id: &str) {
        let troubles = self.client().status().waiting.troubles;
        let Some(recipe) = troubles.into_iter().find(|recipe| recipe.id == id) else { return };
        let new_text = gettext("Saved as another recipe");
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = browser)]
            self,
            async move {
                let choice = match unsaved::ask(&recipe, &browser).await {
                    None => return,
                    Some(Answer::Edit) => return browser.edit_recipe(&recipe.id, false),
                    Some(Answer::Do(choice)) => choice,
                };
                let both = matches!(choice, Choice::Both(_));
                match browser.client().resolve(&recipe.id, choice).await {
                    Ok(()) if both => toast(browser.notices(), &new_text),
                    Ok(()) | Err(Error::SignedOut) => {}
                    Err(e) => toast(browser.notices(), &explain(&e)),
                }
            }
        ));
    }

    /// Dónde salen los avisos: con las recetas o, si las tapa el editor o el modo cocina, encima de él.
    fn notices(&self) -> &gtk::Widget {
        if self.is_covered() { self.upcast_ref() } else { self.imp().split.upcast_ref() }
    }

    fn visible_recipe(&self) -> Option<RecipePage> {
        if self.is_covered() {
            return None;
        }
        self.imp().navigation.visible_page().and_downcast()
    }

    /// Desde cualquier sitio, va al listado con el buscador abierto.
    pub fn search(&self) {
        if self.is_covered() {
            return;
        }
        self.imp().navigation.pop_to_tag("list");
        self.imp().split.set_show_content(true);
        self.list().start_search();
    }

    /// Enseña lo que se pide desde fuera, como la búsqueda de GNOME. Con el editor o el modo cocina
    /// delante no se mueve nada: se perdería lo que se está haciendo.
    pub fn show_target(&self, target: &Target) {
        let imp = self.imp();
        if imp.layers.visible_page().and_then(|page| page.tag()).is_some_and(|tag| tag == "photos") {
            imp.layers.pop_to_tag("recipes");
        }
        if self.is_covered() {
            toast(self, &gettext("Finish what you are doing to open another recipe"));
            return;
        }
        imp.navigation.pop_to_tag("list");
        match target {
            Target::Recipe(id) => self.open_recipe(id),
            Target::Search(text) => {
                self.show_section(Section::All, true);
                self.list().search_for(text);
            }
        }
        imp.split.set_show_content(true);
    }

    /// Imprime la receta que se está viendo.
    pub fn print(&self) {
        if let Some(page) = self.visible_recipe() {
            page.activate_print();
        }
    }

    /// Copia los ingredientes de la receta que se está viendo.
    pub fn copy_ingredients(&self) {
        if let Some(page) = self.visible_recipe() {
            page.activate_copy_ingredients();
        }
    }

    /// Marca o desmarca la receta que se está viendo.
    pub fn toggle_favorite(&self) {
        if let Some(page) = self.visible_recipe() {
            let _ = page.activate_action("recipe.favorite", None);
        }
    }
}
