//! Una foto entera que se puede acercar: con la rueda, con un pellizco, con dos pulsaciones o desde fuera.
//! Acercada, se arrastra para ver lo que ha quedado fuera.

use std::cell::{Cell, RefCell};

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib, graphene};

/// Lo más que se acerca, a partir de la foto entera.
const CLOSEST: f64 = 6.0;

/// Lo que se acerca con cada pulsación, con cada paso de la rueda y con dos pulsaciones seguidas.
const STEP: f64 = 1.5;
const WHEEL_STEP: f64 = 1.2;
const DOUBLE_CLICK: f64 = 2.5;

/// Un sitio de la foto o un desplazamiento, en píxeles.
type Point = (f64, f64);

/// Cuánto se ha acercado una foto y cuánto se ha apartado su centro del centro del hueco.
#[derive(Debug, Clone, Copy, PartialEq)]
struct View {
    zoom: f64,
    offset: Point,
}

impl Default for View {
    fn default() -> Self {
        View { zoom: 1.0, offset: (0.0, 0.0) }
    }
}

impl View {
    /// La acerca o la aleja sin que se mueva lo que hay en `point`, que se mide desde el centro del hueco.
    fn zoomed(self, zoom: f64, point: Point) -> View {
        let zoom = zoom.clamp(1.0, CLOSEST);
        let ratio = zoom / self.zoom;
        let keep = |offset: f64, point: f64| point + (offset - point) * ratio;
        View { zoom, offset: (keep(self.offset.0, point.0), keep(self.offset.1, point.1)) }
    }

    fn moved(self, by: Point) -> View {
        View { offset: (self.offset.0 + by.0, self.offset.1 + by.1), ..self }
    }

    /// Sin huecos: la foto llega hasta el borde o, si no lo llena, se queda en el centro. `whole` es lo que
    /// mide entera.
    fn within(self, space: Point, whole: Point) -> View {
        let limit = |offset: f64, space: f64, whole: f64| {
            let spare = ((whole * self.zoom - space) / 2.0).max(0.0);
            offset.clamp(-spare, spare)
        };
        View { offset: (limit(self.offset.0, space.0, whole.0), limit(self.offset.1, space.1, whole.1)), ..self }
    }
}

/// Lo que mide una foto para que quepa entera.
fn fitted(space: Point, photo: Point) -> Point {
    if photo.0 <= 0.0 || photo.1 <= 0.0 {
        return (0.0, 0.0);
    }
    let scale = (space.0 / photo.0).min(space.1 / photo.1);
    (photo.0 * scale, photo.1 * scale)
}

mod imp {
    use super::*;

    #[derive(Default, glib::Properties)]
    #[properties(wrapper_type = super::ZoomPicture)]
    pub struct ZoomPicture {
        pub texture: RefCell<Option<gdk::Texture>>,
        pub(super) view: Cell<View>,
        /// Si se ve más cerca que entera.
        #[property(get)]
        pub zoomed: Cell<bool>,
        /// Dónde está el puntero: la rueda acerca lo que hay debajo.
        pub pointer: Cell<Option<Point>>,
        /// Por dónde iba al empezar a arrastrar o a pellizcar.
        pub(super) start: Cell<View>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ZoomPicture {
        const NAME: &'static str = "RecetasZoomPicture";
        type Type = super::ZoomPicture;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for ZoomPicture {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().set_overflow(gtk::Overflow::Hidden);
            self.obj().listen();
        }
    }

    impl WidgetImpl for ZoomPicture {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let picture = self.obj();
            let Some(texture) = self.texture.borrow().clone() else { return };
            let (space, whole) = (picture.space(), picture.whole());
            let view = self.view.get().within(space, whole);
            let size = (whole.0 * view.zoom, whole.1 * view.zoom);
            let corner = ((space.0 - size.0) / 2.0 + view.offset.0, (space.1 - size.1) / 2.0 + view.offset.1);
            #[expect(clippy::cast_possible_truncation, reason = "GTK pinta con f32")]
            snapshot.translate(&graphene::Point::new(corner.0 as f32, corner.1 as f32));
            texture.snapshot(snapshot, size.0, size.1);
        }
    }
}

glib::wrapper! {
    pub struct ZoomPicture(ObjectSubclass<imp::ZoomPicture>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl ZoomPicture {
    /// Una foto que ocupa todo el sitio que haya. `name` es cómo se llama para quien no la ve.
    pub fn new(name: &str) -> Self {
        let picture: Self = glib::Object::builder().property("hexpand", true).property("vexpand", true).build();
        picture.update_property(&[gtk::accessible::Property::Label(name)]);
        picture
    }

    /// Pone la foto, o la misma con más detalle. Una más pequeña que la que ya hay no la sustituye: puede
    /// llegar después.
    pub fn set_texture(&self, texture: &gdk::Texture) {
        let smaller = self.imp().texture.borrow().as_ref().is_some_and(|known| known.width() > texture.width());
        if !smaller {
            self.imp().texture.replace(Some(texture.clone()));
            self.queue_draw();
        }
    }

    pub fn can_zoom_in(&self) -> bool {
        self.imp().view.get().zoom < CLOSEST
    }

    /// Un paso más cerca.
    pub fn zoom_in(&self) {
        let view = self.imp().view.get();
        self.show(view.zoomed(view.zoom * STEP, (0.0, 0.0)));
    }

    /// Un paso más lejos, hasta verla entera.
    pub fn zoom_out(&self) {
        let view = self.imp().view.get();
        self.show(view.zoomed(view.zoom / STEP, (0.0, 0.0)));
    }

    /// Entera otra vez.
    pub fn reset(&self) {
        self.show(View::default());
    }

    /// Enseña lo que queda hacia un lado: `(1, 0)` es a la derecha.
    pub fn look(&self, x: f64, y: f64) {
        let space = self.space();
        self.show(self.imp().view.get().moved((-x * space.0 / 5.0, -y * space.1 / 5.0)));
    }

    fn space(&self) -> Point {
        (f64::from(self.width()), f64::from(self.height()))
    }

    /// Lo que mide la foto entera.
    fn whole(&self) -> Point {
        let photo = self.imp().texture.borrow().as_ref().map(|texture| (texture.width(), texture.height()));
        photo.map_or((0.0, 0.0), |(width, height)| fitted(self.space(), (f64::from(width), f64::from(height))))
    }

    fn show(&self, view: View) {
        let imp = self.imp();
        // Tan cerca de entera que no se nota: entera
        let view = if view.zoom < 1.01 { View::default() } else { view.within(self.space(), self.whole()) };
        if view == imp.view.replace(view) {
            return;
        }
        let zoomed = view.zoom > 1.0;
        self.set_cursor_from_name(zoomed.then_some("grab"));
        self.queue_draw();
        imp.zoomed.set(zoomed);
        // También al acercarla más, que hay un límite
        self.notify_zoomed();
    }

    /// Lo que hay en un sitio del widget, medido desde su centro.
    fn to_center(&self, (x, y): Point) -> Point {
        let space = self.space();
        (x - space.0 / 2.0, y - space.1 / 2.0)
    }

    fn listen(&self) {
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(
            #[weak(rename_to = picture)]
            self,
            move |_, x, y| picture.imp().pointer.set(Some((x, y)))
        ));
        self.add_controller(motion);

        // La rueda acerca y aleja; con los dedos en un panel táctil se mueve, salvo con Ctrl
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        scroll.connect_scroll(glib::clone!(
            #[weak(rename_to = picture)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |scroll, x, y| {
                let view = picture.imp().view.get();
                let control = scroll.current_event_state().contains(gdk::ModifierType::CONTROL_MASK);
                let wheel = scroll.unit() == gdk::ScrollUnit::Wheel;
                if (wheel || control) && y != 0.0 {
                    let point = picture.imp().pointer.get().map_or((0.0, 0.0), |point| picture.to_center(point));
                    let steps = if wheel { y } else { y / 40.0 };
                    picture.show(view.zoomed(view.zoom * WHEEL_STEP.powf(-steps), point));
                } else if picture.zoomed() && !wheel {
                    picture.show(view.moved((-x, -y)));
                } else {
                    return glib::Propagation::Proceed;
                }
                glib::Propagation::Stop
            }
        ));
        self.add_controller(scroll);

        let drag = gtk::GestureDrag::new();
        drag.connect_drag_begin(glib::clone!(
            #[weak(rename_to = picture)]
            self,
            move |drag, _, _| {
                // Entera, arrastrar es pasar a otra
                if !picture.zoomed() {
                    drag.set_state(gtk::EventSequenceState::Denied);
                    return;
                }
                picture.imp().start.set(picture.imp().view.get());
                picture.set_cursor_from_name(Some("grabbing"));
            }
        ));
        drag.connect_drag_update(glib::clone!(
            #[weak(rename_to = picture)]
            self,
            move |drag, x, y| {
                drag.set_state(gtk::EventSequenceState::Claimed);
                picture.show(picture.imp().start.get().moved((x, y)));
                picture.set_cursor_from_name(Some("grabbing"));
            }
        ));
        drag.connect_drag_end(glib::clone!(
            #[weak(rename_to = picture)]
            self,
            move |_, _, _| picture.set_cursor_from_name(picture.zoomed().then_some("grab"))
        ));
        self.add_controller(drag);

        let pinch = gtk::GestureZoom::new();
        pinch.connect_begin(glib::clone!(
            #[weak(rename_to = picture)]
            self,
            move |pinch, _| {
                pinch.set_state(gtk::EventSequenceState::Claimed);
                picture.imp().start.set(picture.imp().view.get());
            }
        ));
        pinch.connect_scale_changed(glib::clone!(
            #[weak(rename_to = picture)]
            self,
            move |pinch, scale| {
                let start = picture.imp().start.get();
                let point = pinch.bounding_box_center().map_or((0.0, 0.0), |center| picture.to_center(center));
                picture.show(start.zoomed(start.zoom * scale, point));
            }
        ));
        self.add_controller(pinch);

        let click = gtk::GestureClick::new();
        click.connect_released(glib::clone!(
            #[weak(rename_to = picture)]
            self,
            move |_, times, x, y| {
                if times != 2 {
                    return;
                }
                if picture.zoomed() {
                    picture.reset();
                } else {
                    let view = picture.imp().view.get();
                    picture.show(view.zoomed(DOUBLE_CLICK, picture.to_center((x, y))));
                }
            }
        ));
        self.add_controller(click);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_photo_fits_whole() {
        assert_eq!(fitted((800.0, 600.0), (400.0, 200.0)), (800.0, 400.0));
        assert_eq!(fitted((800.0, 600.0), (1000.0, 2000.0)), (300.0, 600.0));
        assert_eq!(fitted((800.0, 600.0), (0.0, 0.0)), (0.0, 0.0));
    }

    #[test]
    fn what_is_under_the_pointer_stays_there() {
        let point = (100.0, -50.0);
        let near = View::default().zoomed(2.0, point);
        assert_eq!(near, View { zoom: 2.0, offset: (-100.0, 50.0) });
        // Al volver a alejarla queda como estaba
        assert_eq!(near.zoomed(1.0, point), View::default());
    }

    #[test]
    fn the_zoom_has_limits() {
        let zooms = [0.1, 3.0, 50.0].map(|zoom| View::default().zoomed(zoom, (0.0, 0.0)).zoom);
        assert_eq!(zooms, [1.0, 3.0, CLOSEST]);
    }

    #[test]
    fn a_photo_does_not_leave_gaps() {
        let (space, whole) = ((800.0, 600.0), (300.0, 600.0));
        let far = View { zoom: 2.0, offset: (500.0, -900.0) };
        // De ancho aún cabe, así que se queda en el centro; de alto llega hasta su borde
        assert_eq!(far.within(space, whole).offset, (0.0, -300.0));
        let inside = View { zoom: 4.0, offset: (150.0, 90.0) };
        assert_eq!(inside.within(space, whole), inside);
    }
}
