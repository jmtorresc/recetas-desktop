//! El modo cocina: un paso cada vez, en grande, para leerlo desde la encimera, con los ingredientes al
//! lado. La pantalla no se apaga, y el paso que se deja atrás queda hecho.

use std::cell::{Cell, OnceCell, RefCell};
use std::sync::OnceLock;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use glib::subclass::Signal;
use gtk::{gdk, glib};
use recetas_core::model::{Recipe, Step};

use crate::application::settings;
use crate::client::Client;
use crate::i18n::fill;
use crate::inhibitor::Inhibitor;
use crate::watch::watch;
use crate::widgets::ingredient_list::IngredientList;
use crate::widgets::timer_bar::{CurrentStep, TimerBar};
use crate::widgets::{on_breakpoint, paragraph, reduced_motion};

/// Con más letras que estas, un paso va en letra algo más pequeña.
const LONG_STEP: usize = 220;

/// Lo que baja un paso largo con cada pulsación de las flechas.
const LINE: f64 = 60.0;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct CookPage {
        pub client: OnceCell<Client>,
        pub recipe: RefCell<Option<Recipe>>,
        /// El paso a la vista, desde 0.
        pub current: Cell<usize>,
        pub progress: gtk::LevelBar,
        pub split: adw::OverlaySplitView,
        pub ingredients: gtk::ToggleButton,
        pub fullscreen: gtk::Button,
        pub pane: gtk::ScrolledWindow,
        pub steps: gtk::Stack,
        pub timers: TimerBar,
        pub previous: gtk::Button,
        pub next: gtk::Button,
        pub awake: Inhibitor,
        /// Si la ventana ya estaba a pantalla completa, al salir se queda.
        pub was_fullscreen: Cell<bool>,
        /// Si ya está a la vista: lo que se anuncie antes no llega a oírse.
        pub visible: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for CookPage {
        const NAME: &'static str = "RecetasCookPage";
        type Type = super::CookPage;
        type ParentType = adw::NavigationPage;
    }

    impl ObjectImpl for CookPage {
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            // Se ha llegado al final de una receta
            SIGNALS.get_or_init(|| vec![Signal::builder("finished").param_types([String::static_type()]).build()])
        }

        fn constructed(&self) {
            self.parent_constructed();
            self.obj().build();
        }
    }

    impl WidgetImpl for CookPage {}

    impl NavigationPageImpl for CookPage {
        fn showing(&self) {
            self.parent_showing();
            let flags = gtk::ApplicationInhibitFlags::IDLE | gtk::ApplicationInhibitFlags::SUSPEND;
            self.awake.hold(flags, &gettext("Cooking a recipe"));
            if let Some(window) = self.obj().window() {
                self.was_fullscreen.set(window.is_fullscreen());
                if settings().boolean("cook-fullscreen") {
                    window.fullscreen();
                }
            }
        }

        fn shown(&self) {
            self.parent_shown();
            // Con la barra espaciadora o Intro se pasa de paso
            self.next.grab_focus();
            self.visible.set(true);
            self.obj().announce_step();
        }

        fn hiding(&self) {
            self.parent_hiding();
            self.visible.set(false);
            self.awake.release();
            if let Some(window) = self.obj().window()
                && !self.was_fullscreen.get()
            {
                window.unfullscreen();
            }
        }
    }
}

glib::wrapper! {
    pub struct CookPage(ObjectSubclass<imp::CookPage>)
        @extends adw::NavigationPage, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl CookPage {
    pub fn new(client: &Client) -> Self {
        let page: Self = glib::Object::builder().property("tag", "cook").build();
        page.imp().timers.set_kitchen(client.kitchen());
        client.connect_recipe_changed(&page, |page, id| page.reload(id));
        client.connect_synced(&page, |page| {
            let shown = page.imp().recipe.borrow().as_ref().map(|recipe| recipe.summary.id.clone());
            if let Some(id) = shown {
                page.reload(&id);
            }
        });
        watch(client.kitchen(), "timers-changed", &page, |page, _| page.keep_focus());
        page.imp().client.set(client.clone()).expect("the client is only set here");
        page
    }

    fn client(&self) -> &Client {
        self.imp().client.get().expect("CookPage::new sets the client")
    }

    fn window(&self) -> Option<gtk::Window> {
        self.root().and_downcast()
    }

    fn build(&self) {
        let imp = self.imp();
        self.add_css_class("cook-page");
        imp.ingredients.set_icon_name("recetas-ingredients-symbolic");
        imp.ingredients.set_tooltip_text(Some(&gettext("Ingredients")));
        imp.split.bind_property("show-sidebar", &imp.ingredients, "active").bidirectional().sync_create().build();
        imp.fullscreen.set_action_name(Some("win.toggle-fullscreen"));
        let header = adw::HeaderBar::new();
        header.pack_start(&imp.ingredients);
        header.pack_end(&imp.fullscreen);
        self.connect_root_notify(Self::follow_fullscreen);

        imp.progress.set_mode(gtk::LevelBarMode::Discrete);
        // Los colores de la barra son para llenados: aquí va siempre en el de acento
        for offset in ["low", "high", "full"] {
            imp.progress.remove_offset_value(Some(offset));
        }
        imp.progress.add_css_class("cook-progress");
        imp.progress.set_accessible_role(gtk::AccessibleRole::Presentation);

        imp.pane.set_hscrollbar_policy(gtk::PolicyType::Never);
        imp.steps.set_vexpand(true);
        let content = adw::ToolbarView::new();
        content.set_content(Some(&imp.steps));
        content.add_bottom_bar(&adw::Clamp::builder().maximum_size(880).child(&imp.timers).build());
        content.add_bottom_bar(&self.navigation_buttons());
        imp.split.set_sidebar(Some(&imp.pane));
        imp.split.set_content(Some(&content));
        imp.split.set_min_sidebar_width(280.0);
        imp.split.set_max_sidebar_width(400.0);
        imp.split.set_sidebar_width_fraction(0.32);

        let bin = adw::BreakpointBin::builder().width_request(320).height_request(240).child(&imp.split).build();
        let width = |kind, value| adw::BreakpointCondition::new_length(kind, value, adw::LengthUnit::Sp);
        let large = adw::Breakpoint::new(width(adw::BreakpointConditionLengthType::MinWidth, 1200.0));
        on_breakpoint(&large, &imp.split, |split, on| toggle_class(split, "large", on));
        let medium = adw::Breakpoint::new(width(adw::BreakpointConditionLengthType::MaxWidth, 860.0));
        // Solo se aplica uno: el último que se cumple
        let small = adw::Breakpoint::new(width(adw::BreakpointConditionLengthType::MaxWidth, 600.0));
        for breakpoint in [&medium, &small] {
            breakpoint.add_setter(&imp.split, "collapsed", Some(&true.to_value()));
            // En «sp», con letra grande los ingredientes no cabrían
            breakpoint.add_setter(&imp.split, "sidebar-width-unit", Some(&adw::LengthUnit::Px.to_value()));
        }
        on_breakpoint(&small, &imp.split, |split, on| toggle_class(split, "small", on));
        for breakpoint in [large, medium, small] {
            bin.add_breakpoint(breakpoint);
        }

        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.add_top_bar(&imp.progress);
        view.set_content(Some(&bin));
        self.set_child(Some(&view));

        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = page)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| page.key_pressed(key, modifiers)
        ));
        self.add_controller(keys);
    }

    fn navigation_buttons(&self) -> gtk::Widget {
        let imp = self.imp();
        for button in [&imp.previous, &imp.next] {
            button.set_use_underline(true);
            // Con letra muy grande tienen que seguir cabiendo los dos
            button.set_can_shrink(true);
            button.add_css_class("pill");
        }
        imp.previous.set_label(&gettext("_Previous"));
        imp.next.add_css_class("suggested-action");
        imp.previous.connect_clicked(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_| page.go_back()
        ));
        imp.next.connect_clicked(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_| page.go_on()
        ));
        let buttons = gtk::Box::builder().spacing(12).homogeneous(true).css_classes(["cook-navigation"]).build();
        buttons.append(&imp.previous);
        buttons.append(&imp.next);
        adw::Clamp::builder().maximum_size(880).child(&buttons).build().upcast()
    }

    /// Enseña una receta por el paso que se diga, desde 1. Con 0, por el primero sin hacer.
    pub fn open(&self, recipe: Recipe, step: u32) {
        let imp = self.imp();
        let progress = self.client().kitchen().progress(&recipe.summary);
        let same = imp.recipe.borrow().as_ref() == Some(&recipe);
        let Some(detail) = &recipe.detail else { return };
        let wanted = usize::try_from(step).unwrap_or(0).checked_sub(1);
        // Si están todos hechos, desde el principio
        let next = || detail.steps.iter().position(|step| !progress.done.contains(&step.id)).unwrap_or(0);
        let index = wanted.unwrap_or_else(next).min(detail.steps.len().saturating_sub(1));
        if same {
            return self.show_step(index);
        }
        self.set_title(&recipe.summary.title);
        let kitchen = self.client().kitchen();
        let has_ingredients = !detail.ingredients.is_empty();
        let list = has_ingredients.then(|| IngredientList::new(kitchen, &recipe.summary, &detail.ingredients));
        imp.pane.set_child(list.as_ref());
        imp.ingredients.set_visible(has_ingredients);
        imp.split.set_show_sidebar(has_ingredients && !imp.split.is_collapsed());
        while let Some(child) = imp.steps.first_child() {
            imp.steps.remove(&child);
        }
        let total = detail.steps.len();
        for (index, step) in detail.steps.iter().enumerate() {
            imp.steps.add_named(&step_page(step, index, total), Some(&index.to_string()));
        }
        imp.progress.set_max_value(u32::try_from(total).map_or(1.0, f64::from));
        imp.progress.set_visible(total > 1);
        imp.recipe.replace(Some(recipe));
        self.show_step(index);
    }

    /// La receta ha cambiado mientras se cocinaba.
    fn reload(&self, id: &str) {
        let shown =
            self.imp().recipe.borrow().as_ref().map(|recipe| (recipe.summary.id.clone(), recipe.summary.version));
        if let Some((shown, version)) = shown
            && shown == id
            && let Ok(Some(recipe)) = self.client().library().recipe(id)
            && recipe.summary.version != version
            && recipe.detail.as_ref().is_some_and(|detail| !detail.steps.is_empty())
        {
            let step = u32::try_from(self.imp().current.get() + 1).unwrap_or(1);
            self.open(recipe, step);
        }
    }

    fn total(&self) -> usize {
        self.with_steps(<[Step]>::len)
    }

    fn with_steps<T>(&self, f: impl FnOnce(&[Step]) -> T) -> T {
        let recipe = self.imp().recipe.borrow();
        f(recipe.as_ref().and_then(|recipe| recipe.detail.as_ref()).map_or(&[], |detail| &detail.steps))
    }

    fn show_step(&self, index: usize) {
        let imp = self.imp();
        let before = imp.current.replace(index);
        let transition = match index.cmp(&before) {
            std::cmp::Ordering::Equal => gtk::StackTransitionType::None,
            // Un paso se funde con el siguiente en lugar de cruzar la pantalla
            _ if reduced_motion() => gtk::StackTransitionType::Crossfade,
            std::cmp::Ordering::Greater => gtk::StackTransitionType::SlideLeft,
            std::cmp::Ordering::Less => gtk::StackTransitionType::SlideRight,
        };
        imp.steps.set_visible_child_full(&index.to_string(), transition);
        let total = self.total();
        let number = u32::try_from(index + 1).unwrap_or(1);
        imp.progress.set_value(f64::from(number));
        imp.previous.set_sensitive(index > 0);
        let last = index + 1 == total;
        imp.next.set_label(&if last { gettext("_Finish") } else { gettext("_Next") });
        let current = imp.recipe.borrow().as_ref().and_then(|recipe| {
            let step = recipe.detail.as_ref()?.steps.get(index)?.clone();
            Some(CurrentStep { recipe: recipe.summary.clone(), number, step })
        });
        if let Some(current) = current {
            imp.timers.set_step(current);
        }
        if imp.visible.get() {
            self.announce_step();
        }
    }

    /// Dice el paso que se ve, para quien usa un lector de pantalla.
    fn announce_step(&self) {
        let index = self.imp().current.get();
        if let Some(text) = self.with_steps(|steps| steps.get(index).map(|step| step.text.clone())) {
            let spoken = format!("{}. {text}", step_count(index, self.total()));
            self.announce(&spoken, gtk::AccessibleAnnouncementPriority::Medium);
        }
    }

    /// Llama a `f` con la receta cuando se termina su último paso.
    pub fn connect_finished(&self, f: impl Fn(&Self, &str) + 'static) {
        self.connect_closure("finished", false, glib::closure_local!(move |page: &Self, id: &str| f(page, id)));
    }

    fn go_back(&self) {
        if let Some(index) = self.imp().current.get().checked_sub(1) {
            self.show_step(index);
            // Al llegar al primero, el botón que se ha pulsado deja de servir
            self.keep_focus();
        }
    }

    fn go_on(&self) {
        let index = self.imp().current.get();
        let recipe = self.imp().recipe.borrow().as_ref().map(|recipe| recipe.summary.clone());
        if let Some((recipe, id)) = recipe.zip(self.with_steps(|steps| steps.get(index).map(|step| step.id.clone()))) {
            self.client().kitchen().change_progress(&recipe, |progress| {
                progress.done.insert(id);
            });
        }
        if index + 1 < self.total() {
            self.show_step(index + 1);
        } else {
            let id = self.imp().recipe.borrow().as_ref().map(|recipe| recipe.summary.id.clone());
            let _ = self.activate_action("navigation.pop", None);
            if let Some(id) = id {
                self.emit_by_name::<()>("finished", &[&id]);
            }
        }
    }

    fn key_pressed(&self, key: gdk::Key, modifiers: gdk::ModifierType) -> glib::Propagation {
        if modifiers.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK) {
            return glib::Propagation::Proceed;
        }
        match key {
            // Los ingredientes están por encima del paso: es lo primero que se quita
            gdk::Key::Escape if self.imp().split.is_collapsed() && self.imp().split.shows_sidebar() => {
                self.imp().split.set_show_sidebar(false);
            }
            gdk::Key::F9 if self.imp().ingredients.is_visible() => {
                self.imp().split.set_show_sidebar(!self.imp().split.shows_sidebar());
            }
            // Con la flecha no se sale sin querer al llegar al último
            gdk::Key::Right | gdk::Key::Page_Down if self.imp().current.get() + 1 < self.total() => self.go_on(),
            gdk::Key::Left | gdk::Key::Page_Up => self.go_back(),
            gdk::Key::Down => return self.scroll(LINE),
            gdk::Key::Up => return self.scroll(-LINE),
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }

    /// Un paso que no cabe se baja con las flechas. Si cabe, sirven para lo de siempre.
    fn scroll(&self, distance: f64) -> glib::Propagation {
        let page = self.imp().steps.visible_child().and_downcast::<gtk::ScrolledWindow>();
        let Some(adjustment) = page.map(|page| page.vadjustment()) else { return glib::Propagation::Proceed };
        if adjustment.upper() <= adjustment.page_size() {
            return glib::Propagation::Proceed;
        }
        adjustment.set_value(adjustment.value() + distance);
        glib::Propagation::Stop
    }

    /// Si desaparece lo que tenía el foco, el teclado tiene que seguir sirviendo.
    fn keep_focus(&self) {
        glib::idle_add_local_once(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move || {
                let focus = page.root().and_then(|root| root.focus());
                if page.is_mapped() && focus.is_none_or(|focus| !focus.is_sensitive() || !focus.is_mapped()) {
                    page.imp().next.grab_focus();
                }
            }
        ));
    }

    fn follow_fullscreen(&self) {
        let Some(window) = self.window() else { return };
        self.show_fullscreen(&window);
        watch(&window, "notify::fullscreened", self, |page, _| {
            if let Some(window) = page.window() {
                page.show_fullscreen(&window);
            }
        });
    }

    fn show_fullscreen(&self, window: &gtk::Window) {
        let button = &self.imp().fullscreen;
        if window.is_fullscreen() {
            button.set_icon_name("view-restore-symbolic");
            button.set_tooltip_text(Some(&gettext("Leave Full Screen")));
        } else {
            button.set_icon_name("view-fullscreen-symbolic");
            button.set_tooltip_text(Some(&gettext("Full Screen")));
        }
    }
}

fn step_count(index: usize, total: usize) -> String {
    fill(&gettext("Step {n} of {total}"), &[("n", &(index + 1).to_string()), ("total", &total.to_string())])
}

/// Un paso: centrado si cabe y, si no, se desplaza.
fn step_page(step: &Step, index: usize, total: usize) -> gtk::ScrolledWindow {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .valign(gtk::Align::Center)
        .css_classes(["cook-step"])
        .build();
    if total > 1 {
        content.append(&paragraph(&step_count(index, total), &["title-4", "accent"]));
    }
    let text = paragraph(&step.text, &["cook-text"]);
    if step.text.chars().count() > LONG_STEP {
        text.add_css_class("long");
    }
    content.append(&text);
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&adw::Clamp::builder().maximum_size(880).child(&content).build())
        .build()
}

fn toggle_class(widget: &impl IsA<gtk::Widget>, class: &str, on: bool) {
    if on {
        widget.add_css_class(class);
    } else {
        widget.remove_css_class(class);
    }
}
