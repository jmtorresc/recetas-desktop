//! Textos traducidos que dependen de los datos.

use gettextrs::{gettext, ngettext, pgettext};
use gtk::glib;
use recetas_core::Error;
use recetas_core::model::RecipeSummary;
use recetas_core::scale::format_quantity;

/// Pone los valores en los huecos `{nombre}` de un texto traducido.
pub fn fill(template: &str, args: &[(&str, &str)]) -> String {
    args.iter().fold(template.to_owned(), |text, (name, value)| text.replace(&format!("{{{name}}}"), value))
}

/// El idioma de la interfaz (`es` o `en`), para las páginas de acceso y los mensajes de la API.
pub fn language() -> &'static str {
    let names = glib::language_names();
    if names.first().is_some_and(|name| name.starts_with("es")) { "es" } else { "en" }
}

pub fn recipes_count(count: u32) -> String {
    fill(&ngettext("{n} recipe", "{n} recipes", count), &[("n", &count.to_string())])
}

pub fn servings(count: u32) -> String {
    fill(&ngettext("{n} serving", "{n} servings", count), &[("n", &count.to_string())])
}

/// «45 min», «2 h» o «1 h 20 min». Entre el número y su unidad va siempre un espacio fino que no se parte
/// (U+202F), escrito tal cual en el texto.
pub fn duration(minutes: u32) -> String {
    let (hours, rest) = ((minutes / 60).to_string(), (minutes % 60).to_string());
    let args = [("h", hours.as_str()), ("m", rest.as_str())];
    match (minutes / 60, minutes % 60) {
        // Translators: a duration in minutes, for example "45 min". The space is a narrow no-break one (U+202F).
        (0, _) => fill(&gettext("{m} min"), &args),
        // Translators: a duration in whole hours, for example "2 h".
        (_, 0) => fill(&gettext("{h} h"), &args),
        // Translators: a duration in hours and minutes, for example "1 h 20 min".
        _ => fill(&gettext("{h} h {m} min"), &args),
    }
}

/// Lo que se sabe de una receta, lo justo para una línea: «45 min», «4 raciones» y, si se pide, su
/// categoría. Dos cosas como mucho.
pub fn recipe_facts(recipe: &RecipeSummary, with_category: bool) -> Vec<String> {
    let parts = [
        recipe.total_minutes().map(duration),
        recipe.servings.map(servings),
        recipe.category.as_ref().filter(|_| with_category).map(|category| category.name.clone()),
    ];
    parts.into_iter().flatten().take(2).collect()
}

/// Lo que se tarda en hacer una receta, con la preparación y la cocción por separado si se saben.
pub fn cooking_time(recipe: &RecipeSummary) -> Option<String> {
    match (recipe.prep_minutes, recipe.cook_minutes) {
        // Translators: {prep} and {cook} are durations, for example "20 min".
        (Some(prep), Some(cook)) if prep > 0 && cook > 0 => Some(fill(
            &gettext("{prep} of preparation and {cook} of cooking"),
            &[("prep", &duration(prep)), ("cook", &duration(cook))],
        )),
        _ => recipe.total_minutes().map(duration),
    }
}

/// La duración de un temporizador: «30 s», «20 min» o «1:30».
pub fn timer_duration(seconds: u32) -> String {
    match (seconds / 60, seconds % 60) {
        // Translators: a duration in seconds, for example "30 s".
        (0, _) => fill(&gettext("{s} s"), &[("s", &seconds.to_string())]),
        (minutes, 0) => duration(minutes),
        _ => clock(seconds),
    }
}

/// Una cuenta atrás: «9:05» o «1:00:00».
pub fn clock(seconds: u32) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

/// Dónde se puso un temporizador: «Paso 2 · Arroz con leche».
pub fn step_of_recipe(step: u32, title: &str) -> String {
    // Translators: where a timer was set, for example "Step 2 · Rice pudding".
    fill(&gettext("Step {n} · {recipe}"), &[("n", &step.to_string()), ("recipe", title)])
}

/// Por cuánto se multiplican las cantidades: «× 1½».
pub fn times(factor: f64) -> String {
    format!("× {}", format_quantity(factor, None, decimal()))
}

/// Hoy, como `AAAA-MM-DD`, en la hora de quien cocina: es el día que se apunta al cocinar.
pub fn today() -> String {
    glib::DateTime::now_local().and_then(|now| now.format("%Y-%m-%d")).map(Into::into).unwrap_or_default()
}

/// Un día (`2026-12-03`) escrito entero, en el idioma de la aplicación: «3 de diciembre de 2026».
pub fn long_date(day: &str) -> Option<String> {
    let parsed = glib::DateTime::from_iso8601(&format!("{day}T00:00:00Z"), None).ok()?;
    // Translators: how a whole day is written, see `man strftime`. For example "%e de %B de %Y".
    let formatted = parsed.format(&gettext("%e %B %Y")).ok()?;
    Some(formatted.trim().to_owned())
}

/// Una valoración media, con un decimal como mucho: «4,3».
pub fn rating_text(average: f64) -> String {
    let rounded = (average * 10.0).round() / 10.0;
    let text = if rounded.fract() == 0.0 { format!("{rounded:.0}") } else { format!("{rounded:.1}") };
    text.replace('.', &decimal().to_string())
}

/// El separador de los decimales.
pub fn decimal() -> char {
    if language() == "es" { ',' } else { '.' }
}

/// `None` si es una dificultad que esta versión no conoce: como si no la tuviera.
pub fn difficulty(key: &str) -> Option<String> {
    match key {
        "easy" => Some(pgettext("difficulty", "Easy")),
        "medium" => Some(pgettext("difficulty", "Medium")),
        "hard" => Some(pgettext("difficulty", "Hard")),
        _ => None,
    }
}

/// Un fallo, contado a la persona.
pub fn explain(error: &Error) -> String {
    match error {
        Error::Network(_) => gettext("The server cannot be reached. Check your connection and try again."),
        Error::Certificate(_) => {
            gettext("The identity of the server could not be verified, so nothing has been sent to it")
        }
        // La explicación del servidor ya viene en el idioma de la aplicación
        Error::Api(problem) if problem.detail.is_some() => problem.to_string(),
        Error::Api(_) => gettext("The server is having problems. Try again later."),
        _ => gettext("Something went wrong. Try again."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_durations_without_empty_parts() {
        let texts = [45, 120, 80].map(duration);
        assert_eq!(texts, ["45 min", "2 h", "1 h 20 min"]);
    }

    #[test]
    fn writes_the_time_of_a_timer() {
        assert_eq!([30, 1200, 90].map(timer_duration), ["30 s", "20 min", "1:30"]);
        assert_eq!([0, 65, 3599, 3600].map(clock), ["0:00", "1:05", "59:59", "1:00:00"]);
    }
}
