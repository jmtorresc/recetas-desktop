//! Una receta en papel, o en PDF desde el mismo diálogo. Arriba van el título y los datos y, debajo, los
//! ingredientes a un lado y los pasos al otro, con las cantidades que se estén viendo.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gettextrs::gettext;
use gtk::prelude::*;
use gtk::{cairo, glib, pango};
use recetas_core::model::Recipe;
use recetas_core::scale::{is_one, people, scale_line};

use crate::i18n::{cooking_time, decimal, difficulty, fill, servings, times};

/// Con menos ancho que este, en puntos, los ingredientes van encima de los pasos: una ficha, un A6.
const TWO_COLUMNS: f64 = 380.0;

/// Lo que ocupan los ingredientes del ancho, como en la web.
const INGREDIENTS: f64 = 0.38;

/// Entre los ingredientes y los pasos, en puntos.
const BETWEEN_COLUMNS: f64 = 24.0;

/// Lo que entran las líneas de un ingrediente que no cabe en una.
const HANGING: f64 = 10.0;

/// El alto de una línea, en veces el de la letra.
const LINE_SPACING: f32 = 1.3;

/// El gris de lo secundario y el de la raya.
const GRAY: f64 = 0.35;
const RULE: f64 = 0.7;

thread_local! {
    /// La impresora y el papel de la última vez, mientras la aplicación siga abierta.
    static SETTINGS: RefCell<Option<gtk::PrintSettings>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy, PartialEq)]
enum Style {
    Title,
    Facts,
    Heading,
    Section,
    Body,
    /// El número de un paso.
    Number,
    Note,
}

impl Style {
    /// El tamaño de la letra, en puntos, y si va en negrita.
    fn font(self) -> (f64, bool) {
        match self {
            Style::Title => (22.0, true),
            Style::Heading => (13.0, true),
            Style::Section | Style::Number => (11.0, true),
            Style::Body => (11.0, false),
            Style::Facts => (10.0, false),
            Style::Note => (9.0, false),
        }
    }

    fn is_gray(self) -> bool {
        matches!(self, Style::Facts | Style::Note)
    }

    /// Un título no se queda solo al final de una página.
    fn is_heading(self) -> bool {
        matches!(self, Style::Heading | Style::Section)
    }
}

struct Paragraph {
    /// Con marcado de Pango.
    markup: String,
    style: Style,
    /// Lo que lo separa del anterior, en puntos.
    gap: f64,
    /// Lo que lleva delante: el número de un paso.
    label: Option<String>,
    /// Lo que entran las líneas siguientes a la primera, en puntos: así se ve dónde acaba un ingrediente.
    hanging: f64,
    /// Lo que entra el párrafo entero: la nota de un ingrediente.
    inset: f64,
}

impl Paragraph {
    fn new(text: &str, style: Style, gap: f64) -> Paragraph {
        Paragraph { markup: glib::markup_escape_text(text).into(), style, gap, label: None, hanging: 0.0, inset: 0.0 }
    }
}

/// Lo que se imprime de una receta.
struct Sheet {
    title: String,
    head: Vec<Paragraph>,
    ingredients: Vec<Paragraph>,
    steps: Vec<Paragraph>,
}

impl Sheet {
    fn new(recipe: &Recipe, factor: f64) -> Sheet {
        let summary = &recipe.summary;
        let times = times(factor);
        // Translators: {times} is for example "× 2".
        let amounts = fill(&gettext("Amounts {times}"), &[("times", &times)]);
        let chosen = people(summary.servings, factor).map(servings).or_else(|| (!is_one(factor)).then_some(amounts));
        let facts = [
            cooking_time(summary),
            chosen,
            summary.difficulty.as_deref().and_then(difficulty),
            summary.category.as_ref().map(|category| category.name.clone()),
            summary.source.as_ref().map(|source| source.name.clone()),
        ];
        let facts = facts.into_iter().flatten().collect::<Vec<_>>().join(" · ");
        let description = summary.description.as_deref().unwrap_or_default().trim();
        let mut head = vec![Paragraph::new(&summary.title, Style::Title, 0.0)];
        if !facts.is_empty() {
            head.push(Paragraph::new(&facts, Style::Facts, 4.0));
        }
        if !description.is_empty() {
            head.push(Paragraph::new(description, Style::Body, 10.0));
        }
        // Las notas de la cuenta van con la receta: suelen decir cómo hacerla mejor
        let notes = summary.personal.notes.as_deref().map(str::trim).filter(|notes| !notes.is_empty());
        if let Some(notes) = notes {
            head.push(Paragraph::new(&gettext("Your Notes"), Style::Section, 10.0));
            head.push(Paragraph::new(notes, Style::Body, 3.0));
        }
        let detail = recipe.detail.as_ref();
        let (mut ingredients, mut steps) = (Vec::new(), Vec::new());
        let lines = detail.map_or(&[][..], |detail| &detail.ingredients);
        let mut multiply = false;
        for group in lines.chunk_by(|a, b| a.section == b.section) {
            if ingredients.is_empty() {
                ingredients.push(Paragraph::new(&gettext("Ingredients"), Style::Heading, 0.0));
            }
            if let Some(section) = group.first().and_then(|line| line.section.as_deref()) {
                ingredients.push(Paragraph::new(section, Style::Section, 10.0));
            }
            for line in group {
                let scaled = scale_line(line, factor, decimal());
                let mut paragraph = Paragraph::new(&scaled.text, Style::Body, 5.0);
                paragraph.hanging = HANGING;
                if scaled.multiply {
                    multiply = true;
                    paragraph.markup.push_str(&format!("  <b>{}</b>", glib::markup_escape_text(&times)));
                }
                ingredients.push(paragraph);
                if let Some(note) = &line.note {
                    let mut note = Paragraph::new(note, Style::Note, 1.0);
                    note.inset = HANGING;
                    ingredients.push(note);
                }
            }
        }
        if multiply {
            let text = gettext("Lines with “{times}” could not be recalculated: multiply them yourself");
            ingredients.push(Paragraph::new(&fill(&text, &[("times", &times)]), Style::Note, 10.0));
        }
        let all = detail.map_or(&[][..], |detail| &detail.steps);
        if !all.is_empty() {
            steps.push(Paragraph::new(&gettext("Preparation"), Style::Heading, 0.0));
            if !is_one(factor) {
                let text = gettext("Any amounts mentioned in the steps are those of the original recipe");
                steps.push(Paragraph::new(&text, Style::Note, 5.0));
            }
        }
        for (step, number) in all.iter().zip(1..) {
            let mut paragraph = Paragraph::new(&step.text, Style::Body, 8.0);
            // Uno solo no necesita número
            paragraph.label = (all.len() > 1).then(|| format!("{number}."));
            steps.push(paragraph);
        }
        Sheet { title: summary.title.clone(), head, ingredients, steps }
    }
}

/// Una línea de texto en su sitio de la página.
struct Line {
    layout: pango::Layout,
    index: i32,
    x: f64,
    baseline: f64,
    gray: bool,
}

#[derive(Default)]
struct Page {
    lines: Vec<Line>,
    /// La raya bajo los datos: de dónde a dónde y a qué altura.
    rule: Option<(f64, f64, f64)>,
}

/// Por dónde va una columna.
#[derive(Clone, Copy)]
struct Cursor {
    page: usize,
    y: f64,
}

/// Reparte los párrafos en páginas, línea a línea: lo que no cabe en una sigue en la siguiente.
struct Layouter<'a> {
    context: &'a gtk::PrintContext,
    family: String,
    pages: Vec<Page>,
    /// Entre qué alturas se puede escribir.
    top: f64,
    bottom: f64,
}

impl Layouter<'_> {
    fn layout(&self, markup: &str, style: Style, width: f64) -> pango::Layout {
        let (size, bold) = style.font();
        let mut font = pango::FontDescription::new();
        font.set_family(&self.family);
        font.set_size(units(size));
        font.set_weight(if bold { pango::Weight::Bold } else { pango::Weight::Normal });
        let layout = self.context.create_pango_layout();
        layout.set_font_description(Some(&font));
        layout.set_width(units(width));
        layout.set_wrap(pango::WrapMode::WordChar);
        layout.set_line_spacing(LINE_SPACING);
        layout.set_markup(markup);
        layout
    }

    fn page(&mut self, index: usize) -> &mut Page {
        if self.pages.len() <= index {
            self.pages.resize_with(index + 1, Page::default);
        }
        &mut self.pages[index]
    }

    /// Lo que ocupa de ancho lo que va delante de los pasos.
    fn label_width(&self, paragraphs: &[Paragraph]) -> f64 {
        let widest =
            paragraphs.iter().filter_map(|paragraph| paragraph.label.as_deref()).max_by_key(|label| label.len());
        widest.map_or(0.0, |label| {
            let (width, _) = self.layout(&glib::markup_escape_text(label), Style::Number, -1.0).size();
            points(width) + 6.0
        })
    }

    fn place_all(&mut self, cursor: &mut Cursor, x: f64, width: f64, paragraphs: &[Paragraph]) {
        let indent = self.label_width(paragraphs);
        for paragraph in paragraphs {
            self.place(cursor, x, width, indent, paragraph);
        }
    }

    fn place(&mut self, cursor: &mut Cursor, x: f64, width: f64, indent: f64, paragraph: &Paragraph) {
        let indent = if paragraph.label.is_some() { indent } else { paragraph.inset };
        let layout = self.layout(&paragraph.markup, paragraph.style, width - indent);
        layout.set_indent(-units(paragraph.hanging));
        let gray = paragraph.style.is_gray();
        if cursor.y > self.top {
            cursor.y += paragraph.gap;
        }
        // Con sitio para lo que le sigue
        let room = if paragraph.style.is_heading() { 30.0 } else { 0.0 };
        // A qué altura de la página queda el principio del párrafo
        let mut origin = cursor.y;
        let mut iter = layout.iter();
        for index in 0.. {
            let (start, end) = iter.line_yrange();
            let (start, end) = (points(start), points(end));
            let needed = if index == 0 { room } else { 0.0 };
            if origin + end + needed > self.bottom && origin + start > self.top {
                cursor.page += 1;
                origin = self.top - start;
            }
            let (_, extents) = iter.line_extents();
            let baseline = origin + points(iter.baseline());
            let line = Line { layout: layout.clone(), index, x: x + indent + points(extents.x()), baseline, gray };
            self.page(cursor.page).lines.push(line);
            if index == 0
                && let Some(label) = &paragraph.label
            {
                let label = self.layout(&glib::markup_escape_text(label), Style::Number, -1.0);
                self.page(cursor.page).lines.push(Line { layout: label, index: 0, x, baseline, gray });
            }
            cursor.y = origin + end;
            if !iter.next_line() {
                break;
            }
        }
    }
}

/// Reparte la receta en las páginas del papel elegido.
fn paginate(sheet: &Sheet, context: &gtk::PrintContext) -> Vec<Page> {
    let (paper_width, paper_height) = (context.width(), context.height());
    // Lo que la impresora no puede imprimir manda sobre los márgenes
    let (hard_top, hard_bottom, hard_left, hard_right) = context.hard_margins().unwrap_or_default();
    let margin = (paper_width * 0.085).clamp(24.0, 51.0);
    let (left, right) = (margin.max(hard_left), margin.max(hard_right));
    let (top, bottom) = (margin.max(hard_top), paper_height - margin.max(hard_bottom));
    let width = paper_width - left - right;
    let family = gtk::Settings::default().and_then(|settings| settings.gtk_font_name());
    let family = family.and_then(|name| pango::FontDescription::from_string(&name).family());
    let family = family.map_or_else(|| "Sans".to_owned(), Into::into);
    // Abajo se queda sitio para el número de la página
    let footer = 20.0;
    let mut layouter = Layouter { context, family, pages: Vec::new(), top, bottom: bottom - footer };

    let mut cursor = Cursor { page: 0, y: top };
    layouter.place_all(&mut cursor, left, width, &sheet.head);
    if !sheet.ingredients.is_empty() || !sheet.steps.is_empty() {
        layouter.page(cursor.page).rule = Some((left, left + width, cursor.y + 12.0));
        cursor.y += 26.0;
    }
    let side_by_side = width >= TWO_COLUMNS && !sheet.ingredients.is_empty() && !sheet.steps.is_empty();
    if side_by_side {
        let narrow = ((width - BETWEEN_COLUMNS) * INGREDIENTS).floor();
        let mut steps = cursor;
        layouter.place_all(&mut cursor, left, narrow, &sheet.ingredients);
        layouter.place_all(&mut steps, left + narrow + BETWEEN_COLUMNS, width - narrow - BETWEEN_COLUMNS, &sheet.steps);
    } else {
        layouter.place_all(&mut cursor, left, width, &sheet.ingredients);
        if !sheet.ingredients.is_empty() && !sheet.steps.is_empty() {
            cursor.y += 20.0;
        }
        layouter.place_all(&mut cursor, left, width, &sheet.steps);
    }

    // Con más de una hoja, cada una dice de qué receta es y cuál es
    let total = layouter.pages.len();
    for number in (1..=total).filter(|_| total > 1) {
        // Translators: the footer of a printed page, for example "Rice pudding · 1 of 2".
        let text = gettext("{recipe} · {n} of {total}");
        let text = fill(&text, &[("recipe", &sheet.title), ("n", &number.to_string()), ("total", &total.to_string())]);
        let layout = layouter.layout(&glib::markup_escape_text(&text), Style::Note, width);
        // En una sola línea, por largo que sea el título
        layout.set_ellipsize(pango::EllipsizeMode::Middle);
        layout.set_height(0);
        let baseline = bottom - footer + 14.0 + points(layout.baseline());
        layouter.page(number - 1).lines.push(Line { layout, index: 0, x: left, baseline, gray: true });
    }
    layouter.pages
}

fn draw(page: &Page, cr: &cairo::Context) {
    if let Some((from, to, y)) = page.rule {
        cr.set_source_rgb(RULE, RULE, RULE);
        cr.set_line_width(0.5);
        cr.move_to(from, y);
        cr.line_to(to, y);
        if let Err(e) = cr.stroke() {
            tracing::warn!("could not draw on the page: {e}");
        }
    }
    for line in &page.lines {
        let shade = if line.gray { GRAY } else { 0.0 };
        cr.set_source_rgb(shade, shade, shade);
        cr.move_to(line.x, line.baseline);
        if let Some(text) = line.layout.line_readonly(line.index) {
            pangocairo::functions::show_layout_line(cr, &text);
        }
    }
}

/// De puntos a las unidades de Pango.
fn units(points: f64) -> i32 {
    if points < 0.0 {
        return -1;
    }
    #[expect(clippy::cast_possible_truncation, reason = "las medidas de una hoja de papel")]
    let units = (points * f64::from(pango::SCALE)).round() as i32;
    units
}

fn points(units: i32) -> f64 {
    f64::from(units) / f64::from(pango::SCALE)
}

/// Los ajustes con los que empieza una impresión: los de la última vez y, por si se guarda en un fichero,
/// el nombre de la receta.
fn settings(title: &str) -> gtk::PrintSettings {
    let settings = SETTINGS.with_borrow(|last| last.as_ref().map(gtk::PrintSettings::copy)).unwrap_or_default();
    settings.set(gtk::PRINT_SETTINGS_OUTPUT_BASENAME, Some(&file_name(title)));
    settings
}

/// El título de la receta como nombre de fichero, que no puede llevar barras.
pub fn file_name(title: &str) -> String {
    let name: String = title.chars().map(|c| if matches!(c, '/' | '\\') || c.is_control() { '-' } else { c }).collect();
    name.trim().to_owned()
}

/// Se queda con la impresora y el papel, no con el fichero: con el portal, GTK pone ahí uno temporal suyo.
fn remember(settings: Option<gtk::PrintSettings>) {
    if let Some(settings) = &settings {
        settings.unset(gtk::PRINT_SETTINGS_OUTPUT_URI);
        settings.unset(gtk::PRINT_SETTINGS_OUTPUT_BASENAME);
    }
    SETTINGS.set(settings);
}

/// Abre el diálogo de impresión del sistema con la receta, con las cantidades por `factor`. Si no se
/// puede imprimir, se llama a `failed`.
pub fn print(recipe: &Recipe, factor: f64, window: Option<&gtk::Window>, failed: impl Fn(&glib::Error) + 'static) {
    let sheet = Rc::new(Sheet::new(recipe, factor));
    let pages = Rc::new(RefCell::new(Vec::new()));
    let operation = gtk::PrintOperation::builder()
        .job_name(sheet.title.as_str())
        .unit(gtk::Unit::Points)
        // Los márgenes los pone la receta, iguales con cualquier impresora
        .use_full_page(true)
        .embed_page_setup(true)
        .allow_async(true)
        .build();
    operation.set_print_settings(Some(&settings(&sheet.title)));
    operation.connect_begin_print(glib::clone!(
        #[strong]
        pages,
        move |operation, context| {
            let laid_out = paginate(&sheet, context);
            operation.set_n_pages(i32::try_from(laid_out.len()).unwrap_or(1));
            pages.replace(laid_out);
        }
    ));
    operation.connect_draw_page(move |_, context, number| {
        let pages = pages.borrow();
        if let Some(page) = usize::try_from(number).ok().and_then(|number| pages.get(number)) {
            draw(page, &context.cairo_context());
        }
    });
    // El diálogo no espera: la operación tiene que seguir viva hasta que acabe
    let alive = Rc::new(RefCell::new(Some(operation.clone())));
    let (failed, told) = (Rc::new(failed), Rc::new(Cell::new(false)));
    operation.connect_done(glib::clone!(
        #[strong]
        alive,
        #[strong]
        failed,
        #[strong]
        told,
        move |operation, result| {
            match result {
                gtk::PrintOperationResult::Apply => remember(operation.print_settings()),
                gtk::PrintOperationResult::Error if !told.replace(true) => {
                    if let Some(e) = operation.error() {
                        failed(&e);
                    }
                }
                _ => {}
            }
            alive.take();
        }
    ));
    if let Err(e) = operation.run(gtk::PrintOperationAction::PrintDialog, window) {
        alive.take();
        if !told.replace(true) {
            failed(&e);
        }
    }
}
