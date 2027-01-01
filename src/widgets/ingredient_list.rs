//! Los ingredientes de una receta para las raciones que se elijan, por apartados («Para la masa»). Cada
//! línea se marca al tenerla lista. Es la misma en la ficha y en el modo cocina.

use std::cell::{Cell, OnceCell};

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use gtk::glib;
use recetas_core::model::{IngredientLine, RecipeSummary};
use recetas_core::scale::{FACTORS, is_one, max_people, nearest_factor, people, read_quantity, scale_line};

use crate::i18n::{decimal, fill, servings, times};
use crate::kitchen::Kitchen;
use crate::widgets::{heading, paragraph};

pub struct Line {
    line: IngredientLine,
    row: gtk::ListBoxRow,
    check: gtk::CheckButton,
    text: gtk::Label,
    /// «× 2», si no se ha podido recalcular.
    times: gtk::Label,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct IngredientList {
        pub kitchen: OnceCell<Kitchen>,
        pub recipe: OnceCell<RecipeSummary>,
        pub amount: OnceCell<adw::SpinRow>,
        pub lines: OnceCell<Vec<Line>>,
        pub hint: OnceCell<gtk::Label>,
        /// Se está poniendo la cantidad guardada: no la ha cambiado nadie.
        pub filling: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for IngredientList {
        const NAME: &'static str = "RecetasIngredientList";
        type Type = super::IngredientList;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for IngredientList {}
    impl WidgetImpl for IngredientList {}
    impl BoxImpl for IngredientList {}
}

glib::wrapper! {
    pub struct IngredientList(ObjectSubclass<imp::IngredientList>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl IngredientList {
    pub fn new(kitchen: &Kitchen, recipe: &RecipeSummary, lines: &[IngredientLine]) -> Self {
        let list: Self = glib::Object::builder()
            .property("orientation", gtk::Orientation::Vertical)
            .property("spacing", 12)
            .property("valign", gtk::Align::Start)
            .build();
        list.add_css_class("ingredients");
        list.append(&heading(&gettext("Ingredients"), "title-3", 2));

        let amount = list.amount_row(recipe.servings.filter(|servings| *servings > 0));
        let group = boxed_list();
        group.append(&amount);
        list.append(&group);
        let lines = lines.chunk_by(|a, b| a.section == b.section).flat_map(|lines| list.add_group(lines)).collect();
        let hint = paragraph("", &["caption", "dimmed"]);
        list.append(&hint);

        let imp = list.imp();
        kitchen.connect_progress_changed(&recipe.id, &list, Self::show_progress);
        assert!(
            imp.kitchen.set(kitchen.clone()).is_ok()
                && imp.recipe.set(recipe.clone()).is_ok()
                && imp.amount.set(amount).is_ok()
                && imp.lines.set(lines).is_ok()
                && imp.hint.set(hint).is_ok(),
            "a list is only filled here"
        );
        list.show_progress();
        list
    }

    fn kitchen(&self) -> &Kitchen {
        self.imp().kitchen.get().expect("IngredientList::new sets the kitchen")
    }

    fn recipe(&self) -> &RecipeSummary {
        self.imp().recipe.get().expect("IngredientList::new sets the recipe")
    }

    /// Para cuántos se cocina o, si la receta no dice para cuántos es, por cuánto se multiplica.
    fn amount_row(&self, base: Option<u32>) -> adw::SpinRow {
        let last = base.map_or_else(|| index_value(FACTORS.len() - 1), |base| f64::from(max_people(base)));
        let first = if base.is_some() { 1.0 } else { 0.0 };
        let row = adw::SpinRow::builder()
            .title(if base.is_some() { gettext("Se_rvings") } else { gettext("_Amounts") })
            .use_underline(true)
            .adjustment(&gtk::Adjustment::new(first, first, last, 1.0, 5.0, 0.0))
            .build();
        if base.is_none() {
            row.connect_output(|row| {
                row.set_text(&times(factor_at(row.value())));
                true
            });
            row.connect_input(|row| {
                let text = row.text();
                let typed = read_quantity(text.trim_start_matches(['×', 'x', 'X', ' ']));
                Some(typed.map(|factor| index_value(nearest_factor(factor))).ok_or(()))
            });
        }
        row.connect_value_notify(glib::clone!(
            #[weak(rename_to = list)]
            self,
            move |row| {
                if !list.imp().filling.get() {
                    let factor = base.map_or_else(|| factor_at(row.value()), |base| row.value() / f64::from(base));
                    list.kitchen().change_progress(list.recipe(), |progress| progress.factor = factor);
                }
            }
        ));
        row
    }

    fn add_group(&self, lines: &[IngredientLine]) -> Vec<Line> {
        if let Some(section) = lines.first().and_then(|line| line.section.as_deref()) {
            self.append(&heading(section, "heading", 3));
        }
        let group = boxed_list();
        let lines: Vec<Line> = lines.iter().map(Line::new).collect();
        for line in &lines {
            group.append(&line.row);
        }
        group.connect_row_activated(glib::clone!(
            #[weak(rename_to = list)]
            self,
            move |_, row| {
                let lines = list.imp().lines.get().into_iter().flatten();
                if let Some(line) = lines.into_iter().find(|line| line.row == *row) {
                    list.kitchen().toggle_done(list.recipe(), &line.line.id);
                }
            }
        ));
        self.append(&group);
        lines
    }

    fn show_progress(&self) {
        let imp = self.imp();
        let progress = self.kitchen().progress(self.recipe());
        let (factor, original) = (progress.factor, is_one(progress.factor));
        if let Some(amount) = imp.amount.get() {
            let base = self.recipe().servings;
            let value = people(base, factor).map_or_else(|| index_value(nearest_factor(factor)), f64::from);
            imp.filling.set(true);
            amount.set_value(value);
            imp.filling.set(false);
            // Translators: {servings} is an amount of servings, for example "4 servings".
            let written = gettext("The recipe is for {servings}");
            let written = base.filter(|_| !original).map(|base| fill(&written, &[("servings", &servings(base))]));
            amount.set_subtitle(&written.unwrap_or_default());
        }
        let mut multiply = false;
        for line in imp.lines.get().into_iter().flatten() {
            multiply |= line.show(factor, progress.done.contains(&line.line.id));
        }
        if let Some(hint) = imp.hint.get() {
            // Translators: {times} is for example "× 2".
            let text = gettext("Lines with “{times}” could not be recalculated: multiply them yourself");
            hint.set_label(&fill(&text, &[("times", &times(factor))]));
            hint.set_visible(multiply);
        }
    }
}

impl Line {
    fn new(line: &IngredientLine) -> Line {
        let content = gtk::Box::builder().spacing(12).build();
        // La que se pulsa es la fila entera, y es ella la que dice si está marcada
        let check = gtk::CheckButton::builder()
            .valign(gtk::Align::Start)
            .can_focus(false)
            .can_target(false)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        let words = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(3)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let text = paragraph(&line.text, &["ingredient"]);
        // Que no le quiten el sitio a los pasos
        text.set_max_width_chars(28);
        words.append(&text);
        if let Some(note) = &line.note {
            let note = paragraph(note, &["caption", "dimmed"]);
            // Una nota larga tampoco ensancha la columna
            note.set_max_width_chars(34);
            words.append(&note);
        }
        let times = gtk::Label::builder().valign(gtk::Align::Center).css_classes(["times", "numeric"]).build();
        content.append(&check);
        content.append(&words);
        content.append(&times);
        let row = gtk::ListBoxRow::builder()
            .child(&content)
            .accessible_role(gtk::AccessibleRole::Checkbox)
            .css_classes(["ingredient-row"])
            .build();
        Line { line: line.clone(), row, check, text, times }
    }

    /// Dice si hay que multiplicarla a mano.
    fn show(&self, factor: f64, done: bool) -> bool {
        let scaled = scale_line(&self.line, factor, decimal());
        self.text.set_label(&scaled.text);
        self.times.set_label(&times(factor));
        self.times.set_visible(scaled.multiply);
        self.check.set_active(done);
        if done {
            self.row.add_css_class("done");
        } else {
            self.row.remove_css_class("done");
        }
        let mut name = scaled.text;
        if scaled.multiply {
            name = format!("{name}, {}", times(factor));
        }
        if let Some(note) = &self.line.note {
            name = format!("{name}. {note}");
        }
        self.row.update_property(&[gtk::accessible::Property::Label(&name)]);
        let checked = if done { gtk::AccessibleTristate::True } else { gtk::AccessibleTristate::False };
        self.row.update_state(&[gtk::accessible::State::Checked(checked)]);
        scaled.multiply
    }
}

fn boxed_list() -> gtk::ListBox {
    gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build()
}

/// El factor en la posición que marca la fila.
fn factor_at(value: f64) -> f64 {
    let position = (0..FACTORS.len()).find(|index| index_value(*index) >= value.round());
    FACTORS[position.unwrap_or(FACTORS.len() - 1)]
}

fn index_value(index: usize) -> f64 {
    u32::try_from(index).map_or(0.0, f64::from)
}
