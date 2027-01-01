//! Una sección de la página de inicio: un título, un botón para verlas todas y unas cuantas recetas.

use std::cell::OnceCell;
use std::sync::OnceLock;

use gettextrs::gettext;
use glib::subclass::Signal;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};
use recetas_core::model::RecipeSummary;

use crate::client::Client;
use crate::i18n::fill;
use crate::recipe_object::{RecipeObject, update_model};
use crate::widgets::recipe_card::RecipeCard;

mod imp {
    use super::*;

    pub struct Shelf {
        pub model: gio::ListStore,
        pub title: gtk::Label,
        pub more: gtk::Button,
        pub cards: gtk::FlowBox,
        pub client: OnceCell<Client>,
    }

    impl Default for Shelf {
        fn default() -> Self {
            Shelf {
                model: gio::ListStore::new::<RecipeObject>(),
                title: gtk::Label::builder()
                    .xalign(0.0)
                    .hexpand(true)
                    .wrap(true)
                    .css_classes(["title-4"])
                    .accessible_role(gtk::AccessibleRole::Heading)
                    .build(),
                more: gtk::Button::builder().label(gettext("See All")).css_classes(["flat"]).build(),
                cards: gtk::FlowBox::builder()
                    .homogeneous(true)
                    .selection_mode(gtk::SelectionMode::None)
                    .max_children_per_line(8)
                    .css_classes(["recipes"])
                    .build(),
                client: OnceCell::new(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Shelf {
        const NAME: &'static str = "RecetasShelf";
        type Type = super::Shelf;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for Shelf {
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| {
                vec![
                    Signal::builder("opened").param_types([String::static_type()]).build(),
                    Signal::builder("all").build(),
                ]
            })
        }

        fn constructed(&self) {
            self.parent_constructed();
            let header = gtk::Box::builder().spacing(12).css_classes(["shelf-header"]).build();
            header.append(&self.title);
            header.append(&self.more);
            let shelf = self.obj();
            shelf.set_orientation(gtk::Orientation::Vertical);
            shelf.append(&header);
            shelf.append(&self.cards);
            shelf.set_visible(false);
        }
    }

    impl WidgetImpl for Shelf {}
    impl BoxImpl for Shelf {}
}

glib::wrapper! {
    pub struct Shelf(ObjectSubclass<imp::Shelf>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl Default for Shelf {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl Shelf {
    pub fn setup(&self, client: &Client, title: &str) {
        let imp = self.imp();
        imp.client.set(client.clone()).expect("setup is only called once");
        imp.title.set_label(title);
        // Translators: read by screen readers. {section} is “Favorites” or “Latest Recipes”.
        let more = fill(&gettext("See all: {section}"), &[("section", title)]);
        imp.more.update_property(&[gtk::accessible::Property::Label(&more)]);
        imp.cards.update_property(&[gtk::accessible::Property::Label(title)]);
        imp.cards.bind_model(
            Some(&imp.model),
            glib::clone!(
                #[weak]
                client,
                #[upgrade_or_panic]
                move |object| {
                    let object = object.downcast_ref::<RecipeObject>().expect("the model only has recipes");
                    let card = RecipeCard::default();
                    let slot = gtk::FlowBoxChild::builder().child(&card).build();
                    let weak = slot.downgrade();
                    card.bind(&client, object, true, move |text| {
                        if let Some(slot) = weak.upgrade() {
                            slot.update_property(&[gtk::accessible::Property::Label(text)]);
                        }
                    });
                    slot.upcast()
                }
            ),
        );
        imp.cards.connect_child_activated(glib::clone!(
            #[weak(rename_to = shelf)]
            self,
            move |_, slot| {
                let position = u32::try_from(slot.index()).unwrap_or(u32::MAX);
                if let Some(recipe) = shelf.imp().model.item(position).and_downcast::<RecipeObject>() {
                    shelf.emit_by_name::<()>("opened", &[&recipe.id()]);
                }
            }
        ));
        imp.more.connect_clicked(glib::clone!(
            #[weak(rename_to = shelf)]
            self,
            move |_| shelf.emit_by_name::<()>("all", &[])
        ));
    }

    /// Sin recetas, la sección no se ve.
    pub fn show_recipes(&self, recipes: Vec<RecipeSummary>) {
        self.set_visible(!recipes.is_empty());
        update_model(&self.imp().model, recipes);
    }

    pub fn set_narrow(&self, narrow: bool) {
        if narrow {
            self.imp().cards.add_css_class("narrow");
        } else {
            self.imp().cards.remove_css_class("narrow");
        }
    }

    pub fn connect_opened(&self, f: impl Fn(&str) + 'static) {
        self.connect_closure("opened", false, glib::closure_local!(move |_: &Self, id: &str| f(id)));
    }

    pub fn connect_all(&self, f: impl Fn() + 'static) {
        self.connect_closure("all", false, glib::closure_local!(move |_: &Self| f()));
    }
}
