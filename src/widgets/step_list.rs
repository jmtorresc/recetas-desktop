//! Los pasos de una receta en su ficha. Al pulsar el número, el paso queda hecho.

use std::cell::OnceCell;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use gtk::glib;
use recetas_core::model::{RecipeSummary, Step};
use recetas_core::scale::is_one;

use crate::i18n::fill;
use crate::kitchen::Kitchen;
use crate::widgets::{heading, paragraph};

pub struct Row {
    id: String,
    root: gtk::Box,
    number: Option<gtk::ToggleButton>,
    label: String,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct StepList {
        pub kitchen: OnceCell<Kitchen>,
        pub recipe: OnceCell<RecipeSummary>,
        pub rows: OnceCell<Vec<Row>>,
        pub clear: OnceCell<gtk::Button>,
        pub hint: OnceCell<gtk::Label>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for StepList {
        const NAME: &'static str = "RecetasStepList";
        type Type = super::StepList;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for StepList {}
    impl WidgetImpl for StepList {}
    impl BoxImpl for StepList {}
}

glib::wrapper! {
    pub struct StepList(ObjectSubclass<imp::StepList>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl StepList {
    pub fn new(kitchen: &Kitchen, recipe: &RecipeSummary, steps: &[Step]) -> Self {
        let list: Self = glib::Object::builder()
            .property("orientation", gtk::Orientation::Vertical)
            .property("spacing", 18)
            .property("hexpand", true)
            .build();
        let title = heading(&gettext("Preparation"), "title-3", 2);
        let clear = gtk::Button::builder()
            .label(gettext("_Uncheck All"))
            .use_underline(true)
            .valign(gtk::Align::Center)
            .css_classes(["flat", "uncheck-all"])
            .build();
        clear.connect_clicked(glib::clone!(
            #[weak]
            list,
            move |_| list.kitchen().change_progress(list.recipe(), |progress| progress.done.clear())
        ));
        // Uno en cada extremo; con la letra muy grande, el botón debajo
        let top = adw::WrapBox::builder()
            .child_spacing(12)
            .line_spacing(12)
            .justify(adw::JustifyMode::Spread)
            .justify_last_line(true)
            .build();
        top.append(&title);
        top.append(&clear);
        list.append(&top);
        let hint =
            paragraph(&gettext("Any amounts mentioned in the steps are those of the original recipe"), &["dimmed"]);
        list.append(&hint);
        let rows = steps.iter().zip(1..).map(|(step, number)| list.add_step(step, number, steps.len())).collect();

        let imp = list.imp();
        kitchen.connect_progress_changed(&recipe.id, &list, Self::show_progress);
        assert!(
            imp.kitchen.set(kitchen.clone()).is_ok()
                && imp.recipe.set(recipe.clone()).is_ok()
                && imp.rows.set(rows).is_ok()
                && imp.clear.set(clear).is_ok()
                && imp.hint.set(hint).is_ok(),
            "a list is only filled here"
        );
        list.show_progress();
        list
    }

    fn kitchen(&self) -> &Kitchen {
        self.imp().kitchen.get().expect("StepList::new sets the kitchen")
    }

    fn recipe(&self) -> &RecipeSummary {
        self.imp().recipe.get().expect("StepList::new sets the recipe")
    }

    fn add_step(&self, step: &Step, number: usize, total: usize) -> Row {
        let root = gtk::Box::builder().spacing(12).build();
        let label = number.to_string();
        // Uno solo no necesita número
        let toggle = (total > 1).then(|| {
            let name = fill(&gettext("Step {n} done"), &[("n", &label)]);
            let toggle = gtk::ToggleButton::builder()
                .valign(gtk::Align::Start)
                .tooltip_text(gettext("Mark as Done"))
                .css_classes(["step-number", "numeric"])
                .build();
            // El texto del paso no recibe el foco: va con su botón, para que un lector de pantalla lo lea
            // al pasar por él
            toggle.update_property(&[
                gtk::accessible::Property::Label(&name),
                gtk::accessible::Property::Description(&step.text),
            ]);
            let id = step.id.clone();
            toggle.connect_clicked(glib::clone!(
                #[weak(rename_to = list)]
                self,
                move |_| list.kitchen().toggle_done(list.recipe(), &id)
            ));
            root.append(&toggle);
            toggle
        });
        let text = paragraph(&step.text, &["step"]);
        text.set_hexpand(true);
        root.append(&text);
        self.append(&root);
        Row { id: step.id.clone(), root, number: toggle, label }
    }

    fn show_progress(&self) {
        let imp = self.imp();
        let progress = self.kitchen().progress(self.recipe());
        for row in imp.rows.get().into_iter().flatten() {
            let done = progress.done.contains(&row.id);
            if done {
                row.root.add_css_class("done");
            } else {
                row.root.remove_css_class("done");
            }
            if let Some(number) = &row.number {
                number.set_active(done);
                if done {
                    number.set_icon_name("object-select-symbolic");
                } else {
                    number.set_label(&row.label);
                }
                // Al ponerle un texto pasa a llamarse así, y tiene que llamarse como el paso
                number.reset_relation(gtk::AccessibleRelation::LabelledBy);
            }
        }
        if let Some((clear, hint)) = imp.clear.get().zip(imp.hint.get()) {
            clear.set_visible(!progress.done.is_empty());
            hint.set_visible(!is_one(progress.factor));
        }
    }
}
