//! Los temporizadores en marcha, sean del paso que sean. En el modo cocina propone además los del paso que
//! se está viendo y deja poner cualquier otro.

use std::cell::{Cell, OnceCell, RefCell};

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use gtk::{gdk, glib};
use recetas_core::kitchen::{StepTimer, now};
use recetas_core::model::{RecipeSummary, Step};

use crate::i18n::{clock, duration, fill, step_of_recipe, timer_duration};
use crate::kitchen::Kitchen;
use crate::watch::watch;

/// En minutos: lo mismo que se acepta del texto de un paso.
const LONGEST: f64 = 12.0 * 60.0;

/// El paso que se está viendo.
#[derive(Clone)]
pub struct CurrentStep {
    pub recipe: RecipeSummary,
    /// Desde 1.
    pub number: u32,
    pub step: Step,
}

/// Un temporizador en marcha, o ya acabado.
pub struct Chip {
    id: String,
    root: gtk::Box,
    show: gtk::Button,
    time: gtk::Label,
    caption: gtk::Label,
    /// Lo último que se ha dicho a los lectores de pantalla: los minutos que quedan.
    told: Cell<Option<u32>>,
}

mod imp {
    use super::*;

    pub struct TimerBar {
        pub kitchen: OnceCell<Kitchen>,
        pub step: RefCell<Option<CurrentStep>>,
        pub wrap: adw::WrapBox,
        /// Qué son los tiempos que se proponen.
        pub heading: gtk::Label,
        pub suggestions: RefCell<Vec<gtk::Button>>,
        pub chips: RefCell<Vec<Chip>>,
        /// Para poner otro tiempo.
        pub other: gtk::MenuButton,
        pub minutes: gtk::SpinButton,
    }

    impl Default for TimerBar {
        fn default() -> Self {
            TimerBar {
                kitchen: OnceCell::new(),
                step: RefCell::default(),
                wrap: adw::WrapBox::builder().child_spacing(9).line_spacing(9).align(0.5).build(),
                heading: gtk::Label::builder()
                    .label(gettext("Timer"))
                    .valign(gtk::Align::Center)
                    .css_classes(["dimmed"])
                    .visible(false)
                    .build(),
                suggestions: RefCell::default(),
                chips: RefCell::default(),
                other: gtk::MenuButton::builder()
                    .valign(gtk::Align::Center)
                    .direction(gtk::ArrowType::Up)
                    .tooltip_text(gettext("Set Another Timer"))
                    .visible(false)
                    .build(),
                minutes: gtk::SpinButton::builder()
                    .adjustment(&gtk::Adjustment::new(10.0, 1.0, LONGEST, 1.0, 5.0, 0.0))
                    .numeric(true)
                    .width_chars(4)
                    .xalign(1.0)
                    .build(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TimerBar {
        const NAME: &'static str = "RecetasTimerBar";
        type Type = super::TimerBar;
        type ParentType = adw::Bin;
    }

    impl ObjectImpl for TimerBar {
        fn constructed(&self) {
            self.parent_constructed();
            // Si no, al abrirse se llamaría como todo lo que tiene dentro
            self.other.update_property(&[gtk::accessible::Property::Label(&gettext("Set Another Timer"))]);
            self.other.set_popover(Some(&self.obj().choose_time()));
            self.wrap.append(&self.heading);
            self.wrap.append(&self.other);
            // El sitio es para la receta: con muchos en marcha, se desplaza
            let scrolled = gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .max_content_height(180)
                .child(&self.wrap)
                .build();
            self.obj().set_child(Some(&scrolled));
            self.obj().add_css_class("timer-bar");
        }
    }

    impl WidgetImpl for TimerBar {}
    impl BinImpl for TimerBar {}
}

glib::wrapper! {
    pub struct TimerBar(ObjectSubclass<imp::TimerBar>)
        @extends adw::Bin, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for TimerBar {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl TimerBar {
    pub fn set_kitchen(&self, kitchen: &Kitchen) {
        watch(kitchen, "timers-changed", self, |bar, _| bar.show_timers());
        watch(kitchen, "tick", self, |bar, _| bar.show_time());
        assert!(self.imp().kitchen.set(kitchen.clone()).is_ok(), "the kitchen is only set once");
        self.show_timers();
    }

    fn kitchen(&self) -> &Kitchen {
        self.imp().kitchen.get().expect("set_kitchen comes first")
    }

    /// El paso del que se proponen los tiempos.
    pub fn set_step(&self, step: CurrentStep) {
        self.imp().step.replace(Some(step));
        self.show_timers();
    }

    fn choose_time(&self) -> gtk::Popover {
        let minutes = &self.imp().minutes;
        minutes.update_property(&[gtk::accessible::Property::Label(&gettext("Minutes"))]);
        let start = gtk::Button::builder().label(gettext("_Start")).use_underline(true).build();
        let row = gtk::Box::builder().spacing(9).build();
        row.append(minutes);
        // Translators: short for minutes, after a number.
        row.append(&gtk::Label::new(Some(&gettext("min"))));
        row.append(&start);
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(9).build();
        content.append(&gtk::Label::builder().label(gettext("How Long?")).css_classes(["heading"]).build());
        content.append(&row);
        content.add_css_class("timer-chooser");
        let popover = gtk::Popover::builder().child(&content).build();
        start.connect_clicked(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |_| bar.start_chosen()
        ));
        // El campo se queda con el primer Intro para confirmar el número, y habría que pulsar dos veces
        let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter) {
                    bar.start_chosen();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
        ));
        minutes.add_controller(keys);
        popover
    }

    fn start_chosen(&self) {
        let imp = self.imp();
        imp.minutes.update();
        imp.other.popdown();
        self.start(imp.minutes.value_as_int().unsigned_abs() * 60);
    }

    fn start(&self, seconds: u32) {
        let Some(CurrentStep { recipe, number, step }) = self.imp().step.borrow().clone() else { return };
        self.kitchen().start(StepTimer {
            recipe_id: recipe.id,
            title: recipe.title,
            step_id: step.id,
            step: number,
            seconds,
            ends_at: now() + i64::from(seconds) * 1000,
        });
    }

    /// Lo que hay que enseñar: se conservan los que ya estaban, que alguno puede tener el foco.
    fn show_timers(&self) {
        let imp = self.imp();
        let timers = self.kitchen().timers();
        self.show_suggestions(&timers);
        imp.chips.borrow_mut().retain(|chip| {
            let keep = timers.iter().any(|timer| timer.id() == chip.id);
            if !keep {
                imp.wrap.remove(&chip.root);
            }
            keep
        });
        let mut previous = imp.other.clone().upcast::<gtk::Widget>();
        for timer in &timers {
            let mut chips = imp.chips.borrow_mut();
            let root = if let Some(chip) = chips.iter().find(|chip| chip.id == timer.id()) {
                imp.wrap.reorder_child_after(&chip.root, Some(&previous));
                chip.root.clone()
            } else {
                let chip = self.chip(timer);
                let root = chip.root.clone();
                imp.wrap.insert_child_after(&root, Some(&previous));
                chips.push(chip);
                root
            };
            previous = root.upcast();
        }
        self.show_time();
    }

    fn show_suggestions(&self, timers: &[StepTimer]) {
        let imp = self.imp();
        for button in imp.suggestions.take() {
            imp.wrap.remove(&button);
        }
        let step = imp.step.borrow();
        let Some(CurrentStep { step, .. }) = step.as_ref() else { return };
        // Los que ya están en marcha no se proponen otra vez
        let running = |seconds| timers.iter().any(|timer| timer.step_id == step.id && timer.seconds == seconds);
        let times: Vec<u32> = step.times().into_iter().filter(|seconds| !running(*seconds)).collect();
        for seconds in times.iter().rev() {
            let label = timer_duration(*seconds);
            let button = gtk::Button::builder().label(&label).valign(gtk::Align::Center).build();
            // Translators: {time} is a duration, for example "20 min".
            let tooltip = fill(&gettext("Set a Timer for {time}"), &[("time", &label)]);
            button.set_tooltip_text(Some(&tooltip));
            button.connect_clicked(glib::clone!(
                #[weak(rename_to = bar)]
                self,
                #[strong]
                seconds,
                move |_| bar.start(seconds)
            ));
            imp.wrap.insert_child_after(&button, Some(&imp.heading));
            imp.suggestions.borrow_mut().push(button);
        }
        imp.other.set_visible(true);
        imp.heading.set_visible(!times.is_empty());
        // Con otro al lado se entiende sin decir qué es
        if times.is_empty() && timers.is_empty() {
            imp.other.set_label(&gettext("_Timer"));
            imp.other.set_use_underline(true);
        } else {
            imp.other.set_icon_name("list-add-symbolic");
        }
    }

    fn show_time(&self) {
        let now = now();
        let imp = self.imp();
        let here = imp.step.borrow().as_ref().map(|current| current.recipe.id.clone());
        for chip in imp.chips.borrow().iter() {
            if let Some(timer) = self.kitchen().timer(&chip.id) {
                chip.show(&timer, now, here.as_deref() == Some(timer.recipe_id.as_str()));
            }
        }
    }

    fn chip(&self, timer: &StepTimer) -> Chip {
        let root = gtk::Box::builder().valign(gtk::Align::Center).css_classes(["timer"]).build();
        // Las cifras, todas del mismo ancho: que no baile al cambiar
        let time = gtk::Label::builder().xalign(0.0).css_classes(["title-2", "numeric"]).build();
        let caption = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(20)
            .css_classes(["caption"])
            .build();
        let texts = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        texts.append(&time);
        texts.append(&caption);
        let show = gtk::Button::builder()
            .child(&texts)
            .tooltip_text(gettext("Go to the Step"))
            .action_name("app.show-timer")
            .action_target(&timer.id().to_variant())
            .css_classes(["flat"])
            .build();
        let more = gtk::Button::builder()
            // Translators: adds a minute to a timer.
            .label(gettext("+1 min"))
            .tooltip_text(gettext("One More Minute"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let stop = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text(gettext("Stop"))
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular"])
            .build();
        let id = timer.id();
        more.connect_clicked(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            #[strong]
            id,
            move |_| bar.kitchen().extend(&id)
        ));
        stop.connect_clicked(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            #[strong]
            id,
            move |_| bar.kitchen().stop(&id)
        ));
        for button in [&show, &more, &stop] {
            root.append(button);
        }
        Chip { id, root, show, time, caption, told: Cell::default() }
    }
}

impl Chip {
    /// `here` si es de la receta que se está viendo: no hace falta decir cuál es.
    fn show(&self, timer: &StepTimer, now: i64, here: bool) {
        let left = timer.left(now);
        let place = step_of_recipe(timer.step, &timer.title);
        self.time.set_label(&if left > 0 { clock(left) } else { gettext("Time’s Up!") });
        let number = timer.step.to_string();
        self.caption.set_label(&if here { fill(&gettext("Step {n}"), &[("n", &number)]) } else { place.clone() });
        // Al minuto: que no se lea cada segundo
        let minutes = left.div_ceil(60);
        let told = self.told.replace(Some(minutes));
        if told == Some(minutes) {
            return;
        }
        let name = if left > 0 {
            self.root.remove_css_class("ended");
            // Translators: {step} is for example "Step 2 · Rice pudding" and {time}, "5 min".
            let name = fill(&gettext("{step}: {time} left"), &[("step", &place), ("time", &duration(minutes))]);
            if told.is_none() {
                // Recién puesto: quien no lo ve tiene que oír que está en marcha. Cuando ya esté a la
                // vista, que antes no se oiría
                let (root, name) = (self.root.downgrade(), name.clone());
                glib::idle_add_local_once(move || {
                    if let Some(root) = root.upgrade().filter(gtk::Box::is_mapped) {
                        root.announce(&name, gtk::AccessibleAnnouncementPriority::Medium);
                    }
                });
            }
            name
        } else {
            self.root.add_css_class("ended");
            let ended = format!("{} {place}", gettext("Time’s Up!"));
            self.root.announce(&ended, gtk::AccessibleAnnouncementPriority::High);
            ended
        };
        self.show.update_property(&[gtk::accessible::Property::Label(&name)]);
    }
}
