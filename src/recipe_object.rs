//! Una receta de un listado, como GObject: los `GListStore` solo guardan objetos. Al cambiar avisa con
//! la señal `changed` y la tarjeta que la enseña se repinta sin mover las demás.

use std::cell::RefCell;
use std::sync::OnceLock;

use glib::subclass::Signal;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use recetas_core::model::RecipeSummary;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct RecipeObject {
        pub summary: RefCell<Option<RecipeSummary>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RecipeObject {
        const NAME: &'static str = "RecetasRecipeObject";
        type Type = super::RecipeObject;
    }

    impl ObjectImpl for RecipeObject {
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| vec![Signal::builder("changed").build()])
        }
    }
}

glib::wrapper! {
    pub struct RecipeObject(ObjectSubclass<imp::RecipeObject>);
}

impl RecipeObject {
    pub fn new(summary: RecipeSummary) -> Self {
        let object: Self = glib::Object::new();
        object.imp().summary.replace(Some(summary));
        object
    }

    pub fn summary(&self) -> RecipeSummary {
        self.imp().summary.borrow().clone().expect("every recipe object is created with its recipe")
    }

    pub fn id(&self) -> String {
        self.summary().id
    }

    pub fn set_summary(&self, summary: RecipeSummary) {
        if self.imp().summary.borrow().as_ref() != Some(&summary) {
            self.imp().summary.replace(Some(summary));
            self.emit_by_name::<()>("changed", &[]);
        }
    }

    pub fn connect_changed(&self, f: impl Fn(&Self) + 'static) -> glib::SignalHandlerId {
        self.connect_closure("changed", false, glib::closure_local!(move |object: &Self| f(object)))
    }
}

/// Pone en la lista lo que hay ahora. Lo que sigue igual por delante y por detrás no se toca, así que no
/// se pierde ni la posición ni el foco cuando llega una receta nueva.
pub fn update_model(model: &gtk::gio::ListStore, mut recipes: Vec<RecipeSummary>) {
    let keep = |position: u32, recipe: &RecipeSummary| {
        let object = model.item(position).and_downcast::<RecipeObject>().filter(|object| object.id() == recipe.id);
        object.inspect(|object| object.set_summary(recipe.clone())).is_some()
    };
    let mut start = 0;
    while recipes.get(start as usize).is_some_and(|recipe| keep(start, recipe)) {
        start += 1;
    }
    let mut end = model.n_items();
    while end > start && recipes.len() > start as usize && recipes.last().is_some_and(|recipe| keep(end - 1, recipe)) {
        recipes.pop();
        end -= 1;
    }
    let new: Vec<_> = recipes.drain(start as usize..).map(RecipeObject::new).collect();
    if end > start || !new.is_empty() {
        model.splice(start, end - start, &new);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_touches_what_changes() {
        let recipes = |ids: &str| -> Vec<RecipeSummary> {
            let one = |id: char| {
                let json =
                    serde_json::json!({ "id": id.to_string(), "title": "x", "personal": { "is_favorite": false } });
                serde_json::from_value(json).unwrap()
            };
            ids.chars().map(one).collect()
        };
        let model = gtk::gio::ListStore::new::<RecipeObject>();
        let ids = || model.iter::<RecipeObject>().map(|object| object.unwrap().id()).collect::<String>();
        // Dónde se cambia, cuántas se quitan y cuántas se ponen
        let changes = std::rc::Rc::new(RefCell::new(Vec::new()));
        let log = std::rc::Rc::clone(&changes);
        model.connect_items_changed(move |_, position, removed, added| {
            log.borrow_mut().push((position, removed, added));
        });
        for after in ["abc", "abxc", "abc", "zabc", "abcd", "aad", "aaad", "", "ba"] {
            update_model(&model, recipes(after));
            assert_eq!(ids(), after);
        }
        assert_eq!(changes.borrow()[..4], [(0, 0, 3), (2, 0, 1), (2, 1, 0), (0, 0, 1)]);
        changes.borrow_mut().clear();
        update_model(&model, recipes("ba"));
        assert!(changes.borrow().is_empty());
    }
}
