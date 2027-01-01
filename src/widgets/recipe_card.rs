//! La tarjeta de una receta en la rejilla: portada, título y lo que se tarda.

use std::cell::{OnceCell, RefCell};

use gettextrs::gettext;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use recetas_core::model::RecipeSummary;

use crate::client::Client;
use crate::i18n::{fill, rating_text, recipe_facts};
use crate::recipe_object::RecipeObject;
use crate::widgets::cover::Cover;

/// Lo que mide de ancho una tarjeta, más o menos: solo para elegir el tamaño de la foto.
const WIDTH: u32 = 280;

/// Lo que mide de ancho la foto en la lista compacta.
const ROW_COVER: i32 = 72;

mod imp {
    use super::*;

    pub struct RecipeCard {
        pub cover: Cover,
        pub heart: gtk::Image,
        pub title: gtk::Label,
        pub details: gtk::Label,
        pub texts: gtk::Box,
        pub overlay: OnceCell<gtk::Overlay>,
        pub bound: RefCell<Option<(RecipeObject, glib::SignalHandlerId)>>,
    }

    impl Default for RecipeCard {
        fn default() -> Self {
            RecipeCard {
                cover: Cover::card(),
                heart: gtk::Image::builder()
                    .icon_name("recetas-favorite-symbolic")
                    .halign(gtk::Align::End)
                    .valign(gtk::Align::Start)
                    .css_classes(["recipe-heart"])
                    .accessible_role(gtk::AccessibleRole::Presentation)
                    .build(),
                // Siempre dos líneas: las tarjetas de una fila quedan alineadas. Los textos no piden ancho:
                // en Inicio, las columnas salen de lo que piden las tarjetas
                title: gtk::Label::builder()
                    .xalign(0.0)
                    .yalign(0.0)
                    .wrap(true)
                    .wrap_mode(gtk::pango::WrapMode::WordChar)
                    .lines(2)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .max_width_chars(1)
                    .css_classes(["heading"])
                    .build(),
                details: gtk::Label::builder()
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .max_width_chars(1)
                    .css_classes(["caption", "dimmed"])
                    .build(),
                texts: gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(3).build(),
                overlay: OnceCell::new(),
                bound: RefCell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RecipeCard {
        const NAME: &'static str = "RecetasRecipeCard";
        type Type = super::RecipeCard;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for RecipeCard {
        fn constructed(&self) {
            self.parent_constructed();
            let overlay = gtk::Overlay::builder().child(&self.cover).build();
            overlay.add_overlay(&self.heart);
            self.overlay.set(overlay.clone()).expect("only built once");
            self.texts.append(&self.title);
            self.texts.append(&self.details);
            let card = self.obj();
            card.set_orientation(gtk::Orientation::Vertical);
            card.set_spacing(9);
            card.set_valign(gtk::Align::Start);
            card.add_css_class("recipe-card");
            card.append(&overlay);
            card.append(&self.texts);
        }
    }

    impl WidgetImpl for RecipeCard {}
    impl BoxImpl for RecipeCard {}
}

glib::wrapper! {
    pub struct RecipeCard(ObjectSubclass<imp::RecipeCard>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

/// La media de las valoraciones de todas las cuentas, como en la web: «★ 4,3».
fn rating(recipe: &RecipeSummary) -> Option<String> {
    recipe.average_rating.map(|average| format!("★ {}", rating_text(average)))
}

/// Lo que lee de la tarjeta un lector de pantalla.
fn description(recipe: &RecipeSummary, details: &[String]) -> String {
    let mut text = recipe.title.clone();
    if recipe.personal.is_favorite {
        // Translators: read by screen readers. {title} is the name of a recipe.
        text = fill(&gettext("{title}, favorite"), &[("title", &text)]);
    }
    // Translators: read by screen readers. {rating} is an average like 4.3.
    let rated = recipe
        .average_rating
        .map(|average| fill(&gettext("rated {rating} out of 5"), &[("rating", &rating_text(average))]));
    std::iter::once(text).chain(details.iter().cloned()).chain(rated).collect::<Vec<_>>().join(", ")
}

impl RecipeCard {
    /// La de la lista compacta: una fila, con la foto pequeña a un lado y el corazón al otro.
    pub fn row() -> Self {
        let card = Self::default();
        let imp = card.imp();
        card.set_orientation(gtk::Orientation::Horizontal);
        card.set_spacing(12);
        card.add_css_class("compact");
        imp.title.set_lines(1);
        imp.texts.set_hexpand(true);
        imp.texts.set_valign(gtk::Align::Center);
        imp.cover.set_width_request(ROW_COVER);
        if let Some(overlay) = imp.overlay.get() {
            overlay.remove_overlay(&imp.heart);
        }
        imp.heart.set_valign(gtk::Align::Center);
        card.append(&imp.heart);
        card
    }

    /// Enseña una receta y se repinta cuando cambia. Lo que lee un lector de pantalla va a `describe`: lo
    /// lleva el hueco de la lista en el que está la tarjeta, que es quien tiene el foco.
    pub fn bind(&self, client: &Client, object: &RecipeObject, with_category: bool, describe: impl Fn(&str) + 'static) {
        describe(&self.show(client, &object.summary(), with_category));
        let handler = object.connect_changed(glib::clone!(
            #[weak(rename_to = card)]
            self,
            #[weak]
            client,
            move |object| describe(&card.show(&client, &object.summary(), with_category))
        ));
        self.imp().bound.replace(Some((object.clone(), handler)));
    }

    pub fn unbind(&self) {
        if let Some((object, handler)) = self.imp().bound.take() {
            object.disconnect(handler);
        }
        self.imp().cover.clear();
    }

    fn show(&self, client: &Client, recipe: &RecipeSummary, with_category: bool) -> String {
        // Al ver una categoría sobra decir cuál es
        let details = recipe_facts(recipe, with_category);
        let imp = self.imp();
        imp.cover.show(client, recipe, WIDTH);
        imp.heart.set_visible(recipe.personal.is_favorite);
        imp.title.set_label(&recipe.title);
        let line: Vec<String> = details.iter().cloned().chain(rating(recipe)).collect();
        imp.details.set_label(&line.join(" · "));
        description(recipe, &details)
    }
}

impl Default for RecipeCard {
    fn default() -> Self {
        glib::Object::new()
    }
}
