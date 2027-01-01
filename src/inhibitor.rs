//! Para que el equipo no se suspenda ni apague la pantalla mientras hace falta.

use std::cell::Cell;

use gtk::gio;
use gtk::prelude::*;

/// Vale hasta [`Inhibitor::release`] o hasta que se destruye.
#[derive(Default)]
pub struct Inhibitor(Cell<u32>);

impl Inhibitor {
    /// `reason` se lo enseña el sistema a la persona.
    pub fn hold(&self, flags: gtk::ApplicationInhibitFlags, reason: &str) {
        if self.0.get() == 0
            && let Some(app) = application()
        {
            self.0.set(app.inhibit(app.active_window().as_ref(), flags, Some(reason)));
        }
    }

    pub fn release(&self) {
        let cookie = self.0.take();
        if cookie != 0
            && let Some(app) = application()
        {
            app.uninhibit(cookie);
        }
    }
}

impl Drop for Inhibitor {
    fn drop(&mut self) {
        self.release();
    }
}

fn application() -> Option<gtk::Application> {
    gio::Application::default().and_downcast()
}
