//! Lo que se escribió de una receta y el servidor no ha querido: se pregunta qué hacer con ello, que no
//! se descarta nunca solo (docs/sincronizacion.md#conflictos).

use adw::prelude::*;
use gettextrs::gettext;
use gtk::glib;
use recetas_core::library::{Choice, TroubledRecipe};
use recetas_core::outbox::Reason;

use crate::i18n::fill;

/// Lo que se ha elegido.
pub enum Answer {
    Do(Choice),
    /// Volver a escribirla: algo no vale.
    Edit,
}

/// Un botón del diálogo.
type Response = (&'static str, String, adw::ResponseAppearance);

fn responses(recipe: &TroubledRecipe) -> Vec<Response> {
    use adw::ResponseAppearance::{Default, Destructive, Suggested};
    let discard = || ("theirs", gettext("_Discard My Changes"), Destructive);
    match recipe.trouble.reason {
        Reason::Changed => vec![
            ("theirs", gettext("Keep _Theirs"), Destructive),
            ("mine", gettext("Keep _Mine"), Destructive),
            ("both", gettext("Keep _Both"), Suggested),
        ],
        Reason::Gone => vec![discard(), ("both", gettext("Save as a _New Recipe"), Suggested)],
        // La que el servidor no ha tenido nunca no se queda en ningún sitio
        Reason::Refused if recipe.is_new => {
            vec![("theirs", gettext("_Discard Recipe"), Destructive), ("edit", gettext("_Edit"), Suggested)]
        }
        Reason::Refused => {
            vec![discard(), ("both", gettext("Save as a _New Recipe"), Default), ("edit", gettext("_Edit"), Suggested)]
        }
    }
}

/// Pregunta qué hacer. `None` si se deja para después.
pub async fn ask(recipe: &TroubledRecipe, parent: &impl IsA<gtk::Widget>) -> Option<Answer> {
    let titled = |text: &str| fill(text, &[("title", &recipe.title)]);
    let (heading, body) = match recipe.trouble.reason {
        // Translators: {title} is the title of a recipe.
        Reason::Changed => (
            gettext("Someone Has Changed This Recipe"),
            titled(&gettext(
                "“{title}” was changed by someone else before your changes were sent. If you keep both, yours is saved as another recipe.",
            )),
        ),
        Reason::Gone => (
            gettext("Someone Has Deleted This Recipe"),
            titled(&gettext("“{title}” was deleted by someone else before your changes were sent")),
        ),
        Reason::Refused => (
            gettext("Your Changes Have Not Been Saved"),
            match &recipe.trouble.detail {
                // Translators: {reason} is what the server says, for example "You cannot do that."
                Some(reason) => fill(
                    &gettext("The server has not accepted “{title}”: {reason}"),
                    &[("title", &recipe.title), ("reason", reason)],
                ),
                None => titled(&gettext("The server has not accepted “{title}”")),
            },
        ),
    };
    let dialog = adw::AlertDialog::new(Some(&heading), Some(&body));
    dialog.add_response("later", &gettext("Decide _Later"));
    for (id, label, appearance) in responses(recipe) {
        dialog.add_response(id, &label);
        dialog.set_response_appearance(id, appearance);
        if appearance == adw::ResponseAppearance::Suggested {
            dialog.set_default_response(Some(id));
        }
    }
    dialog.set_close_response("later");
    // Translators: the title of a recipe someone else has changed, when it is saved as another one.
    let copy = titled(&gettext("{title} (mine)"));
    let title = if recipe.trouble.reason == Reason::Changed { copy } else { recipe.title.clone() };
    let answer: glib::GString = dialog.choose_future(Some(parent)).await;
    match answer.as_str() {
        "mine" => Some(Answer::Do(Choice::Mine)),
        "theirs" => Some(Answer::Do(Choice::Theirs)),
        "both" => Some(Answer::Do(Choice::Both(title))),
        "edit" => Some(Answer::Edit),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use recetas_core::outbox::Trouble;

    use super::*;

    #[test]
    fn what_can_be_done_depends_on_what_happened() {
        let ids = |reason, is_new| {
            let trouble = Trouble { reason, detail: None };
            let recipe = TroubledRecipe { id: "a".into(), title: "Pan".into(), is_new, trouble };
            responses(&recipe).into_iter().map(|(id, _, _)| id).collect::<Vec<_>>()
        };
        assert_eq!(ids(Reason::Changed, false), ["theirs", "mine", "both"]);
        // No se puede guardar encima de lo que ya no está, ni dejar como estaba lo que nunca llegó
        assert_eq!(ids(Reason::Gone, false), ["theirs", "both"]);
        assert_eq!(ids(Reason::Refused, true), ["theirs", "edit"]);
        assert_eq!(ids(Reason::Refused, false), ["theirs", "both", "edit"]);
    }
}
