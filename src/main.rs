/* main.rs
 *
 * Copyright 2026 Jaime Torres de la Cruz
 *
 * This program is free software: you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation, either version 3 of the License, or
 * (at your option) any later version.
 *
 * This program is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 * GNU General Public License for more details.
 *
 * You should have received a copy of the GNU General Public License
 * along with this program.  If not, see <https://www.gnu.org/licenses/>.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

mod application;
mod client;
mod config;
mod i18n;
mod inhibitor;
mod keyring;
mod kitchen;
mod photos;
mod print;
mod recipe_object;
mod release_notes;
mod ringer;
mod runtime;
mod search_provider;
mod watch;
mod widgets;
mod window;

use gettextrs::{bind_textdomain_codeset, bindtextdomain, textdomain};
use gtk::prelude::*;
use gtk::{gio, glib};

use self::application::RecetasApplication;
use self::config::{GETTEXT_PACKAGE, locale_dir};

fn main() -> glib::ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "recetas=info,recetas_core=info".into()),
        )
        .init();

    // GTK fija el idioma al iniciarse; aquí solo se enlazan las traducciones
    bindtextdomain(GETTEXT_PACKAGE, locale_dir()).expect("Unable to bind the text domain");
    bind_textdomain_codeset(GETTEXT_PACKAGE, "UTF-8").expect("Unable to set the text domain encoding");
    textdomain(GETTEXT_PACKAGE).expect("Unable to switch to the text domain");

    gio::resources_register_include!("recetas.gresource").expect("Failed to register resources");
    glib::set_application_name("Coquus");

    RecetasApplication::default().run()
}
