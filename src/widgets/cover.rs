//! La portada de una receta: su foto o, si no tiene o no ha llegado, un dibujo con el color y el icono
//! de su categoría y unos aros que salen de su identificador (`recetas_core::rings`). Es un solo
//! componente que se pinta a sí mismo, para que la rejilla siga ligera con cientos de recetas.

use std::cell::{Cell, RefCell};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};
use recetas_core::model::{Photo, RecipeSummary};
use recetas_core::rings::{CANVAS, Ring, cover_rings};

use crate::client::Client;
use crate::photos;

/// El alto de la portada en una tarjeta, respecto a su ancho.
const CARD_RATIO: f32 = 0.625;

/// Lo que mide el icono sobre el lienzo de los aros.
const ICON: f32 = 36.0;

/// Y lo que ocupa como mucho de alto, en un hueco muy ancho.
const ICON_SHARE: f32 = 0.5;

/// El icono de una categoría y el degradado de sus portadas, como en la web (Web/src/lib/categories.ts).
/// La API manda una clave; la que no se conozca lleva el estilo general.
fn category_style(icon: Option<&str>) -> (&'static str, u32, u32) {
    match icon {
        Some("appetizer") => ("recetas-category-appetizer-symbolic", 0x6f_7fa8, 0xa9_b4d3),
        Some("first-course") => ("recetas-category-first-course-symbolic", 0x41_4d77, 0x77_86ad),
        Some("meat") => ("recetas-category-meat-symbolic", 0x7c_5f7d, 0xb7_95ab),
        Some("fish") => ("recetas-category-fish-symbolic", 0x3f_6485, 0x86_aac6),
        Some("dessert") => ("recetas-category-dessert-symbolic", 0xa0_6b88, 0xd1_b9c6),
        Some("drink") => ("recetas-category-drink-symbolic", 0x4c_6f86, 0x9f_c0cb),
        Some("sauce") => ("recetas-category-sauce-symbolic", 0x8a_5a63, 0xc7_9a9d),
        Some("side-dish") => ("recetas-category-side-dish-symbolic", 0x5b_7a72, 0xa3_bfb2),
        _ => ("recetas-category-other-symbolic", 0x59_617f, 0xa3_abc6),
    }
}

/// El nombre del icono de una categoría.
pub fn category_icon(icon: Option<&str>) -> &'static str {
    category_style(icon).0
}

fn color(rgb: u32) -> gdk::RGBA {
    let [_, red, green, blue] = rgb.to_be_bytes().map(|part| f32::from(part) / 255.0);
    gdk::RGBA::new(red, green, blue, 1.0)
}

fn white(alpha: f32) -> gdk::RGBA {
    gdk::RGBA::new(1.0, 1.0, 1.0, alpha)
}

fn to_path(ring: &Ring) -> gsk::Path {
    let builder = gsk::PathBuilder::new();
    builder.move_to(ring.start.0 as f32, ring.start.1 as f32);
    for curve in &ring.curves {
        let [(x1, y1), (x2, y2), (x3, y3)] =
            [curve.control1, curve.control2, curve.end].map(|(x, y)| (x as f32, y as f32));
        builder.cubic_to(x1, y1, x2, y2, x3, y3);
    }
    builder.close();
    builder.to_path()
}

/// El dibujo, ya preparado para pintarlo.
struct Drawing {
    colors: (gdk::RGBA, gdk::RGBA),
    icon: gtk::IconPaintable,
    rings: Vec<gsk::Path>,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Cover {
        pub ratio: Cell<Option<f32>>,
        pub(super) drawing: RefCell<Option<Drawing>>,
        pub photo: RefCell<Option<gdk::Texture>>,
        /// La foto que se espera: si mientras llega la tarjeta pasa a otra receta, no se pone.
        pub wanted: RefCell<Option<String>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Cover {
        const NAME: &'static str = "RecetasCover";
        type Type = super::Cover;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("recipe-cover");
            // Es decorativa: el título de la receta va siempre al lado
            class.set_accessible_role(gtk::AccessibleRole::Presentation);
        }
    }

    impl ObjectImpl for Cover {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().set_overflow(gtk::Overflow::Hidden);
        }
    }

    impl WidgetImpl for Cover {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            match self.ratio.get() {
                Some(ratio) if orientation == gtk::Orientation::Vertical => {
                    let height = (for_size.max(0) as f32 * ratio).round() as i32;
                    (height, height, -1, -1)
                }
                _ => (0, 0, -1, -1),
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let (width, height) = (self.obj().width() as f32, self.obj().height() as f32);
            if width <= 0.0 || height <= 0.0 {
                return;
            }
            if let Some(photo) = &*self.photo.borrow() {
                draw_photo(snapshot, photo, width, height);
            } else if let Some(drawing) = &*self.drawing.borrow() {
                drawing.draw(snapshot, width, height);
            }
        }
    }
}

/// Dónde cae algo de `size` para llenar el hueco recortando lo que sobre: su escala y su esquina.
fn fill(size: (f32, f32), width: f32, height: f32) -> (f32, f32, f32) {
    let scale = (width / size.0).max(height / size.1);
    (scale, (width - size.0 * scale) / 2.0, (height - size.1 * scale) / 2.0)
}

fn draw_photo(snapshot: &gtk::Snapshot, photo: &gdk::Texture, width: f32, height: f32) {
    let size = (photo.width() as f32, photo.height() as f32);
    let (scale, x, y) = fill(size, width, height);
    let bounds = graphene::Rect::new(x, y, size.0 * scale, size.1 * scale);
    snapshot.append_scaled_texture(photo, gsk::ScalingFilter::Trilinear, &bounds);
}

impl Drawing {
    fn draw(&self, snapshot: &gtk::Snapshot, width: f32, height: f32) {
        snapshot.append_linear_gradient(
            &graphene::Rect::new(0.0, 0.0, width, height),
            &graphene::Point::new(0.0, 0.0),
            &graphene::Point::new(width, height),
            &[gsk::ColorStop::new(0.0, self.colors.0), gsk::ColorStop::new(1.0, self.colors.1)],
        );
        let (scale, x, y) = fill((CANVAS.0 as f32, CANVAS.1 as f32), width, height);
        snapshot.save();
        snapshot.translate(&graphene::Point::new(x, y));
        snapshot.scale(scale, scale);
        for ring in &self.rings {
            snapshot.append_fill(ring, gsk::FillRule::Winding, &white(0.05));
            snapshot.append_stroke(ring, &gsk::Stroke::new(1.4), &white(0.28));
        }
        snapshot.restore();
        let side = (ICON * scale).min(height * ICON_SHARE);
        snapshot.save();
        snapshot.translate(&graphene::Point::new((width - side) / 2.0, (height - side) / 2.0));
        self.icon.snapshot_symbolic(snapshot, f64::from(side), f64::from(side), &[white(0.95)]);
        snapshot.restore();
    }
}

glib::wrapper! {
    pub struct Cover(ObjectSubclass<imp::Cover>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Cover {
    /// La de una tarjeta: el alto sale del ancho que le den.
    pub fn card() -> Self {
        let cover: Self = glib::Object::new();
        cover.imp().ratio.set(Some(CARD_RATIO));
        cover
    }

    /// La de la ficha: llena el sitio que le den.
    pub fn banner() -> Self {
        glib::Object::new()
    }

    /// `width`: lo que va a ocupar, más o menos, para pedir la foto de ese tamaño.
    pub fn show(&self, client: &Client, recipe: &RecipeSummary, width: u32) {
        let (icon, start, end) = category_style(recipe.icon());
        let icon = gtk::IconTheme::for_display(&self.display()).lookup_icon(
            icon,
            &[],
            128,
            self.scale_factor(),
            gtk::TextDirection::None,
            gtk::IconLookupFlags::PRELOAD,
        );
        self.imp().drawing.replace(Some(Drawing {
            colors: (color(start), color(end)),
            icon,
            rings: cover_rings(&recipe.id).iter().map(to_path).collect(),
        }));
        let pixels = width * self.scale_factor().unsigned_abs();
        self.imp().photo.replace(recipe.cover.as_ref().and_then(|photo| photos::ready(photo, pixels)));
        self.imp().wanted.replace(recipe.cover.as_ref().map(|photo| photo.id.clone()));
        self.queue_draw();
        if let Some(photo) = recipe.cover.clone().filter(|_| self.imp().photo.borrow().is_none()) {
            self.load(client, photo, pixels);
        }
    }

    fn load(&self, client: &Client, photo: Photo, pixels: u32) {
        let (weak, client) = (self.downgrade(), client.clone());
        glib::spawn_future_local(async move {
            let result = photos::load(&client, &photo, pixels).await;
            let Some(cover) = weak.upgrade() else { return };
            if cover.imp().wanted.borrow().as_ref() != Some(&photo.id) {
                return;
            }
            match result {
                Ok(texture) => {
                    cover.imp().photo.replace(Some(texture));
                    cover.queue_draw();
                }
                // Se queda el dibujo
                Err(e) => tracing::info!("could not load a photo: {e}"),
            }
        });
    }

    /// La tarjeta se queda sin receta: lo que estuviera de camino ya no es para ella.
    pub fn clear(&self) {
        self.imp().wanted.take();
        self.imp().photo.take();
    }
}
