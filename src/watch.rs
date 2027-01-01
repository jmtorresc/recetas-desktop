//! Señales entre objetos que no duran lo mismo: quien escucha una puede irse antes que quien la da.

use std::cell::Cell;

use gtk::glib;
use gtk::prelude::*;

/// Llama a `f` con lo que lleva cada `signal` de `source`, mientras exista `watcher`.
pub fn watch<W: IsA<glib::Object>>(
    source: &impl IsA<glib::Object>,
    signal: &str,
    watcher: &W,
    f: impl Fn(&W, &[glib::Value]) + 'static,
) {
    let weak = watcher.downgrade();
    let handler = source.connect_local(signal, false, move |values| {
        if let Some(watcher) = weak.upgrade() {
            // El primero es siempre `source`
            f(&watcher, &values[1..]);
        }
        None
    });
    let (source, handler) = (source.downgrade(), Cell::new(Some(handler)));
    watcher.add_weak_ref_notify_local(move || {
        if let Some((source, handler)) = source.upgrade().zip(handler.take()) {
            source.disconnect(handler);
        }
    });
}

/// El texto que lleva una señal, por ejemplo de qué receta avisa.
pub fn text(values: &[glib::Value]) -> &str {
    values.first().and_then(|value| value.get().ok()).unwrap_or_default()
}
