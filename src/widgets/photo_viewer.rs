//! Las fotos de una receta: una foto suelta, que se pinta cuando llega, y el visor que las enseña enteras,
//! una a una.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use gtk::{gdk, glib};
use recetas_core::model::Photo;

use crate::client::Client;
use crate::i18n::fill;
use crate::photos;
use crate::widgets::reduced_motion;
use crate::widgets::zoom_picture::ZoomPicture;

/// Lo que mide de ancho, como poco, la foto que se pide para verla entera.
const WHOLE: u32 = 1280;

/// Lo que mide de ancho la que se pide al acercarla: la más grande que hay (docs/api.md#fotos).
const DETAILED: u32 = 2048;

/// Una foto que llena `width` píxeles de ancho. Mientras llega se queda el hueco.
pub fn picture(client: &Client, photo: &Photo, width: u32, fit: gtk::ContentFit) -> gtk::Picture {
    let picture = gtk::Picture::builder().content_fit(fit).can_shrink(true).build();
    picture.set_alternative_text(photo.alt.as_deref());
    show(&picture, client, photo, width, |picture, texture| picture.set_paintable(Some(texture)));
    picture
}

/// Pinta la foto a ese tamaño: de la memoria si está, o cuando llegue.
fn show<W: IsA<gtk::Widget>>(
    picture: &W,
    client: &Client,
    photo: &Photo,
    width: u32,
    paint: impl Fn(&W, &gdk::Texture) + 'static,
) {
    if let Some(texture) = photos::ready(photo, width) {
        return paint(picture, &texture);
    }
    let (weak, client, photo) = (picture.downgrade(), client.clone(), photo.clone());
    glib::spawn_future_local(async move {
        let result = photos::load(&client, &photo, width).await;
        let Some(picture) = weak.upgrade() else { return };
        match result {
            Ok(texture) => paint(&picture, &texture),
            // Se queda el hueco, o la que hubiera más pequeña
            Err(e) => tracing::info!("could not load a photo: {e}"),
        }
    });
}

/// «2 de 5».
pub fn position_text(index: usize, total: usize) -> String {
    // Translators: which photo of a recipe is being shown, for example "2 of 5".
    fill(&gettext("{n} of {total}"), &[("n", &(index + 1).to_string()), ("total", &total.to_string())])
}

/// Cómo se llama una foto para quien no la ve: «Foto 2 de 5: recién salida del horno».
pub fn photo_name(photo: &Photo, index: usize, total: usize) -> String {
    // Translators: the name of a photo for screen readers. {position} is, for example, "2 of 5".
    let name = fill(&gettext("Photo {position}"), &[("position", &position_text(index, total))]);
    match photo.alt.as_deref().map(str::trim).filter(|alt| !alt.is_empty()) {
        Some(alt) => format!("{name}: {alt}"),
        None => name,
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct PhotoViewer {
        pub client: OnceCell<Client>,
        pub photos: RefCell<Vec<Photo>>,
        pub pages: RefCell<Vec<ZoomPicture>>,
        /// Las que ya se han pedido en grande, y con todo su detalle.
        pub asked: RefCell<HashSet<usize>>,
        pub detailed: RefCell<HashSet<usize>>,
        pub carousel: adw::Carousel,
        pub title: adw::WindowTitle,
        pub caption: gtk::Label,
        pub previous: gtk::Button,
        pub next: gtk::Button,
        pub zoom_out: gtk::Button,
        pub zoom_in: gtk::Button,
        /// Si ya está a la vista: lo que se anuncie antes no llega a oírse.
        pub visible: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PhotoViewer {
        const NAME: &'static str = "RecetasPhotoViewer";
        type Type = super::PhotoViewer;
        type ParentType = adw::NavigationPage;
    }

    impl ObjectImpl for PhotoViewer {}
    impl WidgetImpl for PhotoViewer {}

    impl NavigationPageImpl for PhotoViewer {
        fn shown(&self) {
            self.parent_shown();
            // Para pasar de una a otra con las flechas nada más abrirlo
            self.carousel.grab_focus();
            self.visible.set(true);
            let viewer = self.obj();
            viewer.announce_photo(viewer.current());
        }

        fn hiding(&self) {
            self.parent_hiding();
            self.visible.set(false);
        }
    }
}

glib::wrapper! {
    pub struct PhotoViewer(ObjectSubclass<imp::PhotoViewer>)
        @extends adw::NavigationPage, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl PhotoViewer {
    /// El visor con las fotos de una receta, abierto por la que está en `start`.
    pub fn new(client: &Client, recipe: &str, photos: Vec<Photo>, start: usize) -> Self {
        let viewer: Self = glib::Object::builder().property("tag", "photos").build();
        viewer.set_title(recipe);
        let imp = viewer.imp();
        assert!(imp.client.set(client.clone()).is_ok(), "the client is only set here");
        imp.photos.replace(photos);
        viewer.build();
        let start = start.min(imp.pages.borrow().len().saturating_sub(1));
        viewer.show_position(start);
        // El carrusel no sabe moverse hasta que tiene tamaño
        imp.carousel.connect_map(glib::clone!(
            #[weak]
            viewer,
            move |_| {
                glib::idle_add_local_once(move || viewer.scroll_to(start, false));
            }
        ));
        viewer
    }

    fn client(&self) -> &Client {
        self.imp().client.get().expect("PhotoViewer::new sets the client")
    }

    fn build(&self) {
        let imp = self.imp();
        let total = imp.photos.borrow().len();
        imp.title.set_title(&self.title());
        let header = adw::HeaderBar::builder().title_widget(&imp.title).build();

        imp.carousel.set_hexpand(true);
        imp.carousel.set_vexpand(true);
        imp.carousel.set_spacing(24);
        // La rueda es para acercar la foto
        imp.carousel.set_allow_scroll_wheel(false);
        imp.carousel.set_focusable(true);
        // Lo que ya esté en memoria, aunque sea pequeño, se ve desde el primer momento
        let scale = self.scale_factor().unsigned_abs();
        for (index, photo) in imp.photos.borrow().iter().enumerate() {
            // Cada foto ocupa todo el visor: si no, por el borde asomaría la siguiente
            let page = ZoomPicture::new(&photo_name(photo, index, total));
            let small = [1000 * scale, 192 * scale].into_iter().find_map(|width| photos::ready(photo, width));
            if let Some(small) = small {
                page.set_texture(&small);
            }
            page.connect_zoomed_notify(glib::clone!(
                #[weak(rename_to = viewer)]
                self,
                move |page| {
                    if page.zoomed() {
                        viewer.ask_for_detail(index);
                    }
                    if index == viewer.current() {
                        viewer.show_zoom();
                    }
                }
            ));
            imp.carousel.append(&page);
            imp.pages.borrow_mut().push(page);
        }
        imp.carousel.connect_page_changed(glib::clone!(
            #[weak(rename_to = viewer)]
            self,
            move |_, index| viewer.show_position(usize::try_from(index).unwrap_or(0))
        ));

        let arrow = |button: &gtk::Button, icon: &str, tooltip: String, side: gtk::Align, by: isize| {
            button.set_icon_name(icon);
            button.set_tooltip_text(Some(&tooltip));
            button.set_halign(side);
            button.set_valign(gtk::Align::Center);
            button.set_margin_start(12);
            button.set_margin_end(12);
            button.set_visible(total > 1);
            button.connect_clicked(glib::clone!(
                #[weak(rename_to = viewer)]
                self,
                move |_| viewer.go(by)
            ));
        };
        arrow(&imp.previous, "go-previous-symbolic", gettext("Previous Photo"), gtk::Align::Start, -1);
        arrow(&imp.next, "go-next-symbolic", gettext("Next Photo"), gtk::Align::End, 1);
        let overlay = gtk::Overlay::builder().child(&imp.carousel).build();
        overlay.add_overlay(&imp.previous);
        overlay.add_overlay(&imp.next);
        overlay.add_overlay(&self.zoom_buttons());
        for button in [&imp.previous, &imp.next, &imp.zoom_out, &imp.zoom_in] {
            button.add_css_class("osd");
            button.add_css_class("circular");
        }

        imp.caption.set_wrap(true);
        imp.caption.set_justify(gtk::Justification::Center);
        imp.caption.set_selectable(true);
        let below = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
        below.add_css_class("photo-caption");
        below.append(&imp.caption);
        if total > 1 {
            below.append(&adw::CarouselIndicatorDots::builder().carousel(&imp.carousel).build());
        }
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&overlay));
        view.add_bottom_bar(&below);
        self.set_child(Some(&view));

        let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = viewer)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| {
                let last = isize::try_from(viewer.imp().pages.borrow().len()).unwrap_or(isize::MAX);
                let control = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
                let Some(page) = viewer.page() else { return glib::Propagation::Proceed };
                match key {
                    gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add if control => page.zoom_in(),
                    gdk::Key::minus | gdk::Key::KP_Subtract if control => page.zoom_out(),
                    gdk::Key::_0 | gdk::Key::KP_0 | gdk::Key::KP_Insert if control => page.reset(),
                    // Acercada, las flechas la recorren
                    gdk::Key::Left | gdk::Key::KP_Left if page.zoomed() => page.look(-1.0, 0.0),
                    gdk::Key::Right | gdk::Key::KP_Right if page.zoomed() => page.look(1.0, 0.0),
                    gdk::Key::Up | gdk::Key::KP_Up if page.zoomed() => page.look(0.0, -1.0),
                    gdk::Key::Down | gdk::Key::KP_Down if page.zoomed() => page.look(0.0, 1.0),
                    gdk::Key::Left | gdk::Key::KP_Left | gdk::Key::Page_Up => viewer.go(-1),
                    gdk::Key::Right | gdk::Key::KP_Right | gdk::Key::Page_Down | gdk::Key::space => viewer.go(1),
                    gdk::Key::Home => viewer.go(-last),
                    gdk::Key::End => viewer.go(last),
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            }
        ));
        self.add_controller(keys);
    }

    /// Los que acercan y alejan la foto, en una esquina.
    fn zoom_buttons(&self) -> gtk::Box {
        let imp = self.imp();
        let button = |button: &gtk::Button, icon: &str, tooltip: String, zoom: fn(&ZoomPicture)| {
            button.set_icon_name(icon);
            button.set_tooltip_text(Some(&tooltip));
            button.connect_clicked(glib::clone!(
                #[weak(rename_to = viewer)]
                self,
                move |_| {
                    if let Some(page) = viewer.page() {
                        zoom(&page);
                    }
                }
            ));
        };
        button(&imp.zoom_out, "zoom-out-symbolic", gettext("Zoom Out"), ZoomPicture::zoom_out);
        button(&imp.zoom_in, "zoom-in-symbolic", gettext("Zoom In"), ZoomPicture::zoom_in);
        let buttons = gtk::Box::builder().spacing(6).halign(gtk::Align::End).valign(gtk::Align::End).build();
        buttons.add_css_class("photo-zoom");
        buttons.append(&imp.zoom_out);
        buttons.append(&imp.zoom_in);
        buttons
    }

    fn page(&self) -> Option<ZoomPicture> {
        self.imp().pages.borrow().get(self.current()).cloned()
    }

    /// Lo que cambia al acercar o alejar la que se ve.
    fn show_zoom(&self) {
        let imp = self.imp();
        let Some(page) = self.page() else { return };
        imp.zoom_out.set_sensitive(page.zoomed());
        imp.zoom_in.set_sensitive(page.can_zoom_in());
        // Acercada, al arrastrar se mueve la foto y no se pasa a otra
        imp.carousel.set_interactive(!page.zoomed());
    }

    /// Pide la foto con todo su detalle, que entera no se aprecia.
    fn ask_for_detail(&self, index: usize) {
        let imp = self.imp();
        let page = imp.pages.borrow().get(index).cloned();
        if let Some((photo, page)) = imp.photos.borrow().get(index).zip(page)
            && imp.detailed.borrow_mut().insert(index)
        {
            show(&page, self.client(), photo, DETAILED, ZoomPicture::set_texture);
        }
    }

    /// La foto que se está viendo.
    fn current(&self) -> usize {
        #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "entre cero y las fotos que hay")]
        let index = self.imp().carousel.position().round().max(0.0) as usize;
        index
    }

    /// Pasa a otra foto, sin salirse de las que hay.
    fn go(&self, by: isize) {
        let last = self.imp().pages.borrow().len().saturating_sub(1);
        let index = self.current().saturating_add_signed(by).min(last);
        if let Some(page) = self.page().filter(|_| index != self.current()) {
            page.reset();
        }
        self.scroll_to(index, true);
    }

    fn scroll_to(&self, index: usize, animate: bool) {
        let page = self.imp().pages.borrow().get(index).cloned();
        if let Some(page) = page {
            self.imp().carousel.scroll_to(&page, animate && !reduced_motion());
        }
    }

    /// Dice qué foto se ve, para quien usa un lector de pantalla: al pasar de una a otra el foco no
    /// cambia, y no se oiría nada.
    fn announce_photo(&self, index: usize) {
        let photos = self.imp().photos.borrow();
        if let Some(photo) = photos.get(index) {
            let name = photo_name(photo, index, photos.len());
            self.announce(&name, gtk::AccessibleAnnouncementPriority::Medium);
        }
    }

    /// Lo que cambia con la foto que se ve: el número, lo que dice de ella y las que se piden en grande.
    fn show_position(&self, index: usize) {
        let imp = self.imp();
        let photos = imp.photos.borrow();
        let total = photos.len();
        imp.title.set_subtitle(&if total > 1 { position_text(index, total) } else { String::new() });
        let alt = photos.get(index).and_then(|photo| photo.alt.as_deref()).map(str::trim).unwrap_or_default();
        imp.caption.set_label(alt);
        imp.caption.set_visible(!alt.is_empty());
        imp.previous.set_sensitive(index > 0);
        imp.next.set_sensitive(index + 1 < total);
        // Las demás, enteras para cuando se vuelva a ellas
        for (_, page) in imp.pages.borrow().iter().enumerate().filter(|(other, _)| *other != index) {
            page.reset();
        }
        self.show_zoom();
        if imp.visible.get() {
            self.announce_photo(index);
        }
        // La que se ve y sus vecinas: pedirlas todas en grande sería bajar de más
        let width = u32::try_from(self.width()).unwrap_or(0).max(WHOLE) * self.scale_factor().unsigned_abs();
        for near in index.saturating_sub(1)..=(index + 1).min(total.saturating_sub(1)) {
            if let Some((photo, page)) = photos.get(near).zip(imp.pages.borrow().get(near))
                && imp.asked.borrow_mut().insert(near)
            {
                show(page, self.client(), photo, width, ZoomPicture::set_texture);
            }
        }
    }
}
