//! El sonido de un temporizador que ha acabado. Suena hasta que alguien lo atiende.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gettextrs::gettext;
use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::config::RESOURCE_BASE;
use crate::inhibitor::Inhibitor;

/// Si no hay nadie, se calla; el aviso se queda a la vista.
const GIVE_UP: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
pub struct Ringer(RefCell<Option<Ringing>>);

struct Ringing {
    sound: gtk::MediaFile,
    /// Sin nadie delante, el equipo se suspendería en cuanto empezase a sonar.
    _awake: Rc<Inhibitor>,
    give_up: glib::JoinHandle<()>,
}

impl Ringer {
    /// Empieza a sonar, o vuelve a contar los diez minutos si ya sonaba.
    pub fn start(&self) {
        self.stop();
        let sound = gtk::MediaFile::for_resource(&format!("{RESOURCE_BASE}/timer.wav"));
        // «loop» no sirve: con GStreamer se queda parado al llegar al final
        sound.connect_ended_notify(|sound| {
            if sound.is_ended() {
                sound.play();
            }
        });
        sound.connect_error_notify(|sound| {
            if let Some(e) = sound.error() {
                tracing::warn!("could not play the sound of the timer: {e}");
                if let Some(display) = gdk::Display::default() {
                    display.beep();
                }
            }
        });
        sound.play();
        let awake = Rc::new(Inhibitor::default());
        awake.hold(gtk::ApplicationInhibitFlags::SUSPEND, &gettext("A timer is ringing"));
        let (playing, held) = (sound.downgrade(), Rc::clone(&awake));
        let give_up = glib::spawn_future_local(async move {
            glib::timeout_future(GIVE_UP).await;
            if let Some(sound) = playing.upgrade() {
                sound.pause();
            }
            held.release();
        });
        self.0.replace(Some(Ringing { sound, _awake: awake, give_up }));
    }

    pub fn stop(&self) {
        if let Some(Ringing { sound, give_up, .. }) = self.0.take() {
            give_up.abort();
            sound.pause();
        }
    }
}

impl Drop for Ringer {
    fn drop(&mut self) {
        self.stop();
    }
}
