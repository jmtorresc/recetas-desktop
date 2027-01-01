//! La cocina: lo ya hecho de cada receta y los temporizadores, que cuentan, avisan y suenan se esté viendo
//! lo que se esté viendo. Señales: `progress-changed`, con la receta; `timers-changed`, si hay más, menos o
//! acaban a otra hora, y `tick`, cuando cambia alguna cuenta atrás.

use std::cell::{OnceCell, RefCell};
use std::collections::HashSet;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use gettextrs::gettext;
use glib::subclass::Signal;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};
use recetas_core::kitchen::{self as core, Progress, StepTimer, Timers, now};
use recetas_core::model::RecipeSummary;
use recetas_core::store::Store;

use crate::i18n::step_of_recipe;
use crate::inhibitor::Inhibitor;
use crate::ringer::Ringer;
use crate::watch::{text, watch};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Kitchen {
        pub saved: OnceCell<core::Kitchen>,
        pub timers: RefCell<Timers>,
        /// Los que ya han acabado y han avisado.
        pub ended: RefCell<HashSet<String>>,
        /// De esos, los que están sonando.
        pub ringing: RefCell<HashSet<String>>,
        pub clock: RefCell<Option<glib::JoinHandle<()>>>,
        pub ringer: Ringer,
        /// Un equipo suspendido no suena.
        pub awake: Inhibitor,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Kitchen {
        const NAME: &'static str = "RecetasKitchen";
        type Type = super::Kitchen;
    }

    impl ObjectImpl for Kitchen {
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| {
                vec![
                    Signal::builder("progress-changed").param_types([String::static_type()]).build(),
                    Signal::builder("timers-changed").build(),
                    Signal::builder("tick").build(),
                ]
            })
        }
    }
}

glib::wrapper! {
    pub struct Kitchen(ObjectSubclass<imp::Kitchen>);
}

impl Kitchen {
    pub fn open(store: Arc<Store>) -> Kitchen {
        let kitchen: Kitchen = glib::Object::new();
        let saved = core::Kitchen::new(store);
        let timers = saved.timers(now()).unwrap_or_else(|e| {
            tracing::warn!("could not read the timers: {e}");
            Timers::default()
        });
        // Los que acabaron con la aplicación cerrada se ven, pero ya no suenan
        let ended = timers.all().iter().filter(|timer| timer.left(now()) == 0).map(StepTimer::id);
        kitchen.imp().ended.replace(ended.collect());
        kitchen.imp().timers.replace(timers);
        assert!(kitchen.imp().saved.set(saved).is_ok(), "a kitchen is only opened once");
        kitchen.keep_time();
        kitchen
    }

    fn saved(&self) -> &core::Kitchen {
        self.imp().saved.get().expect("kitchens are only created by Kitchen::open")
    }

    // ---- Por dónde va cada receta ---------------------------------------------------------------

    pub fn progress(&self, recipe: &RecipeSummary) -> Progress {
        self.saved().progress(recipe, now()).unwrap_or_else(|e| {
            tracing::warn!("could not read the progress of a recipe: {e}");
            Progress::default()
        })
    }

    pub fn change_progress(&self, recipe: &RecipeSummary, change: impl FnOnce(&mut Progress)) {
        let mut progress = self.progress(recipe);
        change(&mut progress);
        if let Err(e) = self.saved().save_progress(recipe, &progress, now()) {
            tracing::warn!("could not save the progress of a recipe: {e}");
        }
        self.emit_by_name::<()>("progress-changed", &[&recipe.id]);
    }

    /// Marca como hecho un ingrediente o un paso, o deja de estarlo.
    pub fn toggle_done(&self, recipe: &RecipeSummary, id: &str) {
        self.change_progress(recipe, |progress| {
            if !progress.done.remove(id) {
                progress.done.insert(id.to_owned());
            }
        });
    }

    /// Llama a `f` cuando cambia lo hecho de esta receta, mientras exista `watcher`.
    pub fn connect_progress_changed<W: IsA<glib::Object>>(
        &self,
        recipe_id: &str,
        watcher: &W,
        f: impl Fn(&W) + 'static,
    ) {
        let recipe_id = recipe_id.to_owned();
        watch(self, "progress-changed", watcher, move |watcher, values| {
            if text(values) == recipe_id {
                f(watcher);
            }
        });
    }

    // ---- Los temporizadores ---------------------------------------------------------------------

    /// En el orden en que acaban.
    pub fn timers(&self) -> Vec<StepTimer> {
        self.imp().timers.borrow().all().to_vec()
    }

    pub fn timer(&self, id: &str) -> Option<StepTimer> {
        self.imp().timers.borrow().get(id).cloned()
    }

    /// Si queda alguno por sonar.
    pub fn any_running(&self) -> bool {
        self.imp().timers.borrow().any_running(now())
    }

    pub fn start(&self, timer: StepTimer) {
        self.renew(&timer.id());
        self.change_timers(|timers| timers.start(timer));
    }

    /// Un minuto más.
    pub fn extend(&self, id: &str) {
        self.renew(id);
        self.change_timers(|timers| timers.extend(id, now()));
    }

    pub fn stop(&self, id: &str) {
        self.renew(id);
        self.change_timers(|timers| timers.stop(id));
    }

    fn change_timers(&self, change: impl FnOnce(&mut Timers)) {
        change(&mut self.imp().timers.borrow_mut());
        if let Err(e) = self.saved().save_timers(&self.imp().timers.borrow()) {
            tracing::warn!("could not save the timers: {e}");
        }
        self.keep_time();
        self.emit_by_name::<()>("timers-changed", &[]);
    }

    /// Alguien lo ha visto: se quita su aviso y, si no suena otro, el sonido.
    pub fn attend(&self, id: &str) {
        let imp = self.imp();
        if imp.ringing.borrow_mut().remove(id) {
            withdraw(id);
        }
        if imp.ringing.borrow().is_empty() {
            imp.ringer.stop();
        }
    }

    /// Si vuelve a acabar, tiene que avisar otra vez.
    fn renew(&self, id: &str) {
        self.attend(id);
        self.imp().ended.borrow_mut().remove(id);
    }

    /// Cuenta mientras haya algo que contar.
    fn keep_time(&self) {
        let imp = self.imp();
        if let Some(clock) = imp.clock.take() {
            clock.abort();
        }
        // Que no se quede sin avisar uno que acabe justo ahora
        self.ring_the_ended();
        if !self.any_running() {
            return imp.awake.release();
        }
        imp.awake.hold(gtk::ApplicationInhibitFlags::SUSPEND, &gettext("A timer is running"));
        let kitchen = self.downgrade();
        imp.clock.replace(Some(glib::spawn_future_local(async move {
            while let Some(wait) = kitchen.upgrade().and_then(|kitchen| kitchen.next_second()) {
                glib::timeout_future(wait).await;
                let Some(kitchen) = kitchen.upgrade() else { return };
                kitchen.ring_the_ended();
                kitchen.emit_by_name::<()>("tick", &[]);
            }
            if let Some(kitchen) = kitchen.upgrade() {
                kitchen.imp().awake.release();
            }
        })));
    }

    /// Lo que falta para que cambie alguna de las cuentas atrás; `None` si ya han acabado todas.
    fn next_second(&self) -> Option<Duration> {
        let now = now();
        let timers = self.imp().timers.borrow();
        let running = timers.all().iter().map(|timer| timer.ends_at - now).filter(|left| *left > 0);
        let wait = running.map(|left| (left - 1) % 1000 + 1).min()?;
        Some(Duration::from_millis(wait.unsigned_abs()))
    }

    fn ring_the_ended(&self) {
        let now = now();
        for timer in self.timers().iter().filter(|timer| timer.left(now) == 0) {
            if self.imp().ended.borrow_mut().insert(timer.id()) {
                self.imp().ringing.borrow_mut().insert(timer.id());
                announce(timer);
                self.imp().ringer.start();
            }
        }
    }

    /// Al cerrar la ventana o la sesión: no puede quedar nada contando ni sonando.
    pub fn close(&self) {
        let imp = self.imp();
        if let Some(clock) = imp.clock.take() {
            clock.abort();
        }
        imp.ringer.stop();
        imp.awake.release();
        imp.ringing.take().iter().for_each(|id| withdraw(id));
    }
}

// ---- Los avisos del escritorio ------------------------------------------------------------------

fn notification_id(timer_id: &str) -> String {
    format!("timer-{}", timer_id.replace('/', "-"))
}

fn announce(timer: &StepTimer) {
    let Some(app) = gio::Application::default() else { return };
    let id = timer.id().to_variant();
    let notification = gio::Notification::new(&gettext("Time’s Up!"));
    notification.set_body(Some(&step_of_recipe(timer.step, &timer.title)));
    // Se queda en la pantalla hasta que alguien lo atiende
    notification.set_priority(gio::NotificationPriority::Urgent);
    notification.set_default_action_and_target_value("app.show-timer", Some(&id));
    notification.add_button_with_target_value(&gettext("One More Minute"), "app.extend-timer", Some(&id));
    notification.add_button_with_target_value(&gettext("Stop"), "app.stop-timer", Some(&id));
    app.send_notification(Some(&notification_id(&timer.id())), &notification);
}

fn withdraw(timer_id: &str) {
    if let Some(app) = gio::Application::default() {
        app.withdraw_notification(&notification_id(timer_id));
    }
}
