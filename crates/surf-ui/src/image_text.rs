//! "Text in Image": the image of a page in a dialog, with its text to select,
//! copy, search for and translate. SplashOCR reads it, on this computer
//! (the program `splash-ocr`; without it the menu does not offer this).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib, graphene, gsk};
use splash_ocr_client::{Spot, Text};
use surf_engine::WebView;

use crate::context_menu::Command;

const CLOSEST: f64 = 12.0;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Canvas {
        pub image: RefCell<Option<gdk::Texture>>,
        pub text: RefCell<Option<Text>>,
        pub selected: Cell<Option<(Spot, Spot)>>,
        /// Closer than as large as fits: 1 is that.
        pub zoom: Cell<f64>,
        pub pan: Cell<(f64, f64)>,
        pub pointer: Cell<(f64, f64)>,
        /// A drag: where the image was, and where in the text it began.
        pub from: Cell<((f64, f64), Option<Spot>)>,
        pub changed: RefCell<Option<Box<dyn Fn()>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Canvas {
        const NAME: &'static str = "SurfImageText";
        type Type = super::Canvas;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Canvas {}

    impl WidgetImpl for Canvas {
        fn snapshot(&self, s: &gtk::Snapshot) {
            let me = self.obj();
            let image = self.image.borrow();
            let Some(image) = image.as_ref() else { return };
            let (scale, (x, y)) = (me.scale(), me.corner());
            s.translate(&graphene::Point::new(x as f32, y as f32));
            let (w, h) = ((image.width() as f64 * scale) as f32, (image.height() as f64 * scale) as f32);
            let whole = graphene::Rect::new(0.0, 0.0, w, h);
            s.append_scaled_texture(image, gsk::ScalingFilter::Trilinear, &whole);
            if let Some(text) = &*self.text.borrow() {
                me.draw_text(s, text, scale, &whole);
            }
        }

        fn size_allocate(&self, w: i32, h: i32, b: i32) {
            self.parent_size_allocate(w, h, b);
            self.obj().hold();
        }
    }
}

glib::wrapper! {
    pub struct Canvas(ObjectSubclass<imp::Canvas>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Canvas {
    fn new() -> Canvas {
        let c: Canvas = glib::Object::builder()
            .property("hexpand", true)
            .property("vexpand", true)
            .property("focusable", true)
            .property("overflow", gtk::Overflow::Hidden)
            .property("css-classes", ["accent"].to_value())
            .property("accessible-role", gtk::AccessibleRole::Img)
            .build();
        c.imp().zoom.set(1.0);
        c.wire();
        c
    }

    fn size(&self) -> (f64, f64) {
        self.imp().image.borrow().as_ref().map_or((1.0, 1.0), |t| (t.width() as f64, t.height() as f64))
    }

    fn scale(&self) -> f64 {
        let (w, h) = self.size();
        // small ones are enlarged a little: it is about reading
        let fits = (self.width() as f64 / w).min(self.height() as f64 / h).min(2.0);
        fits.max(0.001) * self.imp().zoom.get()
    }

    /// Where the image begins.
    fn corner(&self) -> (f64, f64) {
        let ((w, h), s, (x, y)) = (self.size(), self.scale(), self.imp().pan.get());
        ((self.width() as f64 - w * s) / 2.0 + x, (self.height() as f64 - h * s) / 2.0 + y)
    }

    fn in_image(&self, x: f64, y: f64) -> [f64; 2] {
        let (s, (cx, cy)) = (self.scale(), self.corner());
        [(x - cx) / s, (y - cy) / s]
    }

    /// Not further than the edge of the image.
    fn hold(&self) {
        let ((w, h), s, (x, y)) = (self.size(), self.scale(), self.imp().pan.get());
        let room = |image: f64, view: i32| ((image * s - view as f64) / 2.0).max(0.0);
        let (rx, ry) = (room(w, self.width()), room(h, self.height()));
        self.imp().pan.set((x.clamp(-rx, rx), y.clamp(-ry, ry)));
        self.queue_draw();
    }

    /// Closer, with what is at `at` staying there.
    fn zoom(&self, by: f64, at: (f64, f64)) {
        let i = self.imp();
        let was = i.zoom.get();
        let to = (was * by).clamp(1.0, CLOSEST);
        i.zoom.set(to);
        let (dx, dy) = (at.0 - self.width() as f64 / 2.0, at.1 - self.height() as f64 / 2.0);
        let (x, y) = i.pan.get();
        i.pan.set((dx - (dx - x) * to / was, dy - (dy - y) * to / was));
        self.hold();
    }

    fn selected(&self) -> Option<(Spot, Spot)> {
        self.imp().selected.get().filter(|(a, b)| a != b)
    }

    fn select(&self, what: Option<(Spot, Spot)>) {
        self.imp().selected.set(what);
        self.queue_draw();
        if let Some(f) = &*self.imp().changed.borrow() {
            f();
        }
    }

    fn select_all(&self) {
        let all = self.imp().text.borrow().as_ref().and_then(Text::all);
        self.select(all);
    }

    /// What is selected, or else all of it.
    fn with_words<T>(&self, f: impl Fn(&Text, Spot, Spot) -> T) -> Option<T> {
        let text = self.imp().text.borrow();
        let text = text.as_ref()?;
        let (a, b) = self.selected().or_else(|| text.all())?;
        Some(f(text, a, b))
    }

    /// Over text it selects, elsewhere it moves the image.
    fn drag_from(&self, x: f64, y: f64) {
        let at = self.in_image(x, y);
        let i = self.imp();
        let spot = i.text.borrow().as_ref().filter(|t| t.over(at).is_some()).and_then(|t| t.near(at));
        i.from.set((i.pan.get(), spot));
        self.select(None);
    }

    fn drag_to(&self, a: (f64, f64), b: (f64, f64)) {
        let i = self.imp();
        match i.from.get() {
            (_, Some(from)) => {
                let to = i.text.borrow().as_ref().and_then(|t| t.near(self.in_image(b.0, b.1)));
                self.select(to.map(|to| (from, to)));
            }
            ((x, y), None) => {
                i.pan.set((x + b.0 - a.0, y + b.1 - a.1));
                self.hold();
            }
        }
    }

    /// Twice a word, three times its line.
    fn clicked(&self, times: i32, x: f64, y: f64) {
        let at = self.in_image(x, y);
        let part = self.imp().text.borrow().as_ref().and_then(|t| if times == 2 { t.word(at) } else { t.line(at) });
        if times > 1 && part.is_some() {
            self.select(part);
        }
    }

    /// The text stands out: the rest is darker, and the accent colour is over
    /// what is selected.
    fn draw_text(&self, s: &gtk::Snapshot, text: &Text, scale: f64, whole: &graphene::Rect) {
        let path = |quads: &[splash_ocr_client::Quad]| {
            let b = gsk::PathBuilder::new();
            for q in quads {
                b.move_to((q[0][0] * scale) as f32, (q[0][1] * scale) as f32);
                q[1..].iter().for_each(|p| b.line_to((p[0] * scale) as f32, (p[1] * scale) as f32));
                b.close();
            }
            b.to_path()
        };
        let lines: Vec<_> = text.lines.iter().map(|l| l.quad).collect();
        let around = path(&lines);
        s.push_mask(gsk::MaskMode::InvertedAlpha);
        s.append_fill(&around, gsk::FillRule::Winding, &gdk::RGBA::BLACK);
        // (round corners)
        let stroke = gsk::Stroke::new(6.0);
        stroke.set_line_join(gsk::LineJoin::Round);
        s.append_stroke(&around, &stroke, &gdk::RGBA::BLACK);
        s.pop();
        s.append_color(&gdk::RGBA::new(0.0, 0.0, 0.0, 0.45), whole);
        s.pop();
        if let Some((a, b)) = self.selected() {
            let accent = adw::StyleManager::for_display(&self.display()).accent_color_rgba();
            s.append_fill(&path(&text.marks(a, b)), gsk::FillRule::Winding, &accent.with_alpha(0.45));
        }
    }

    fn wire(&self) {
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(
            #[weak(rename_to = c)]
            self,
            move |_, x, y| {
                c.imp().pointer.set((x, y));
                let over = c.imp().text.borrow().as_ref().is_some_and(|t| t.over(c.in_image(x, y)).is_some());
                c.set_cursor_from_name(over.then_some("text"));
            }
        ));
        self.add_controller(motion);
        let drag = gtk::GestureDrag::new();
        drag.connect_drag_begin(glib::clone!(
            #[weak(rename_to = c)]
            self,
            move |_, x, y| {
                c.grab_focus();
                c.drag_from(x, y);
            }
        ));
        drag.connect_drag_update(glib::clone!(
            #[weak(rename_to = c)]
            self,
            move |g, dx, dy| {
                let (x, y) = g.start_point().unwrap_or_default();
                c.drag_to((x, y), (x + dx, y + dy));
            }
        ));
        self.add_controller(drag);
        let click = gtk::GestureClick::new();
        click.connect_released(glib::clone!(
            #[weak(rename_to = c)]
            self,
            move |_, n, x, y| c.clicked(n, x, y)
        ));
        self.add_controller(click);
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        scroll.connect_scroll(glib::clone!(
            #[weak(rename_to = c)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |s, dx, dy| {
                // two fingers move the image, a wheel zooms
                let fingers = s.unit() == gdk::ScrollUnit::Surface;
                if fingers && !s.current_event_state().contains(gdk::ModifierType::CONTROL_MASK) {
                    let (x, y) = c.imp().pan.get();
                    c.imp().pan.set((x - dx, y - dy));
                    c.hold();
                } else {
                    c.zoom(1.15f64.powf(if fingers { -dy / 40.0 } else { -dy }), c.imp().pointer.get());
                }
                glib::Propagation::Stop
            }
        ));
        self.add_controller(scroll);
        let pinch = gtk::GestureZoom::new();
        let last = Rc::new(Cell::new(1.0));
        let l = last.clone();
        pinch.connect_begin(move |_, _| l.set(1.0));
        pinch.connect_scale_changed(glib::clone!(
            #[weak(rename_to = c)]
            self,
            move |g, s| {
                if let Some(at) = g.bounding_box_center() {
                    c.zoom(s / last.replace(s), at);
                }
            }
        ));
        self.add_controller(pinch);
    }
}

/// The image's pixels, read. For a thread.
fn read(image: &gdk::Texture) -> Result<Text, String> {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let mut d = gdk::TextureDownloader::new(image);
    d.set_format(gdk::MemoryFormat::R8g8b8a8);
    let (bytes, stride) = d.download_bytes();
    let pixels: Vec<u8> = bytes.chunks(stride).take(h).flat_map(|r| &r[..w * 4]).copied().collect();
    splash_ocr_client::read(&splash_ocr_client::picture(w as u32, h as u32, &pixels))
}

struct Shown {
    dialog: adw::Dialog,
    toasts: adw::ToastOverlay,
    stack: gtk::Stack,
    status: adw::StatusPage,
    canvas: Canvas,
    #[cfg(test)]
    bar: gtk::Box,
    said: RefCell<Option<adw::Toast>>,
}

impl Shown {
    fn new(translates: bool, run: Rc<dyn Fn(Command)>) -> Rc<Shown> {
        let canvas = Canvas::new();
        canvas.update_property(&[gtk::accessible::Property::Label("Image")]);
        let status = adw::StatusPage::builder().icon_name("image-missing-symbolic").build();
        let spinner = adw::Spinner::builder().width_request(32).height_request(32).build();
        spinner.set_halign(gtk::Align::Center);
        spinner.set_valign(gtk::Align::Center);
        spinner.set_can_target(false);
        let over = gtk::Overlay::builder().child(&canvas).build();
        over.add_overlay(&spinner);
        let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).build();
        stack.add_named(&over, Some("image"));
        stack.add_named(&status, Some("status"));
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&stack));

        let button = |label: &str, tip: &str| gtk::Button::builder().label(label).tooltip_text(tip).build();
        let (all, copy) = (button("Select All", "Ctrl+A"), button("Copy All", "Ctrl+C"));
        let (search, translate) =
            (button("Search", "Search the Web in a New Tab"), button("Translate", "On This Computer, in a New Tab"));
        translate.set_visible(translates);
        let bar = gtk::Box::builder().spacing(6).halign(gtk::Align::Center).css_classes(["toolbar"]).build();
        for b in [&all, &copy, &search, &translate] {
            bar.append(b);
        }
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.add_bottom_bar(&bar);
        view.set_content(Some(&toasts));
        let dialog = adw::Dialog::builder()
            .title("Text in Image")
            .content_width(960)
            .content_height(720)
            .child(&view)
            .focus_widget(&canvas)
            .build();

        let shown = Rc::new(Shown {
            dialog,
            toasts,
            stack,
            status,
            canvas,
            #[cfg(test)]
            bar,
            said: RefCell::default(),
        });
        let buttons = [&all, &copy, &translate, &search].map(|b| b.downgrade());
        let canvas = shown.canvas.downgrade();
        let sync = move || {
            let Some(canvas) = canvas.upgrade() else { return };
            let (read, some) = (canvas.imp().text.borrow().is_some(), canvas.selected().is_some());
            for (i, b) in buttons.iter().filter_map(|b| b.upgrade()).enumerate() {
                b.set_sensitive(if i == 3 { some } else { read });
                if i == 1 {
                    b.set_label(if some { "Copy" } else { "Copy All" });
                }
            }
        };
        sync();
        shown.canvas.imp().changed.replace(Some(Box::new(sync)));
        let on = |b: &gtk::Button, f: Rc<dyn Fn(&Shown)>| {
            let me = Rc::downgrade(&shown);
            b.connect_clicked(move |_| {
                if let Some(s) = me.upgrade() {
                    f(&s);
                }
            });
        };
        on(&all, Rc::new(|s| s.canvas.select_all()));
        on(&copy, Rc::new(Shown::copy));
        let r = run.clone();
        on(
            &search,
            Rc::new(move |s| {
                if let Some(words) = s.canvas.with_words(Text::text) {
                    s.dialog.close();
                    r(Command::Search(words.split_whitespace().collect::<Vec<_>>().join(" ")));
                }
            }),
        );
        on(
            &translate,
            Rc::new(move |s| {
                if let Some(paragraphs) = s.canvas.with_words(Text::paragraphs) {
                    s.dialog.close();
                    run(Command::Translate(paragraphs));
                }
            }),
        );
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let me = Rc::downgrade(&shown);
        keys.connect_key_pressed(move |_, key, _, mods| {
            let Some(s) = me.upgrade().filter(|s| s.canvas.imp().text.borrow().is_some()) else {
                return glib::Propagation::Proceed;
            };
            match key.to_lower() {
                gdk::Key::c if mods.contains(gdk::ModifierType::CONTROL_MASK) => s.copy(),
                gdk::Key::a if mods.contains(gdk::ModifierType::CONTROL_MASK) => s.canvas.select_all(),
                gdk::Key::Escape if s.canvas.selected().is_some() => s.canvas.select(None),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        shown.dialog.add_controller(keys);
        // it lives as long as its dialog
        let keep = RefCell::new(Some(shown.clone()));
        shown.dialog.connect_closed(move |_| drop(keep.take()));
        shown
    }

    fn spinning(&self, on: bool) {
        let spinner = self.canvas.next_sibling();
        if let Some(s) = spinner {
            s.set_visible(on);
        }
    }

    fn copy(&self) {
        let Some(text) = self.canvas.with_words(Text::text) else { return };
        self.dialog.clipboard().set_text(&text);
        self.say("Text Copied");
    }

    /// In place of what was said before.
    fn say(&self, text: &str) {
        let toast = adw::Toast::builder().title(glib::markup_escape_text(text)).build();
        if let Some(t) = self.said.replace(Some(toast.clone())) {
            t.dismiss();
        }
        self.toasts.add_toast(toast);
    }

    fn failed(&self, why: &str) {
        log::warn!("text in image: {why}");
        self.status.set_title("This Image Cannot Be Read");
        self.status.set_description(Some(&glib::markup_escape_text(why)));
        self.stack.set_visible_child_name("status");
    }

    async fn show(self: Rc<Self>, image: gdk::Texture) {
        self.canvas.imp().image.replace(Some(image.clone()));
        self.canvas.hold();
        let read = gio::spawn_blocking(move || read(&image)).await;
        self.spinning(false);
        match read.unwrap_or_else(|_| Err("Reading it failed.".into())) {
            Ok(text) if text.is_empty() => self.say("No Text in This Image"),
            Ok(text) => {
                self.canvas.imp().text.replace(Some(text));
                self.canvas.select(None);
            }
            Err(e) => self.failed(&e),
        }
    }
}

/// The text in the image at `src` of this page.
pub fn open(view: &WebView, src: &str, run: Rc<dyn Fn(Command)>) {
    // (translated pages are not for Tor: translate/mod.rs)
    let shown = Shown::new(!view.is_tor(), run);
    shown.dialog.present(Some(view));
    let weak = Rc::downgrade(&shown);
    view.image_texture(src, move |image| {
        let Some(shown) = weak.upgrade() else { return };
        match image {
            Ok(image) => {
                glib::spawn_future_local(shown.show(image));
            }
            Err(e) => {
                shown.spinning(false);
                shown.failed(&e);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_widgets::button;

    fn text() -> Text {
        let line = |t: &str, y: u32| {
            let n = t.len() as f64;
            let at: Vec<f64> = (0..t.len()).map(|i| (i as f64 + 0.5) / n).collect();
            serde_json::json!({"quad": [[20, y], [180, y], [180, y + 20], [20, y + 20]], "text": t, "at": at, "sure": 1})
        };
        Text::parse(&serde_json::json!({"lines": [line("two words", 10), line("and more", 34)]}).to_string()).unwrap()
    }

    #[gtk::test]
    fn selecting() {
        adw::init().unwrap();
        let asked: Rc<RefCell<Vec<Command>>> = Rc::default();
        let a = asked.clone();
        let shown = Shown::new(true, Rc::new(move |c| a.borrow_mut().push(c)));
        let window = adw::Window::builder().default_width(800).default_height(700).build();
        window.present();
        shown.dialog.present(Some(&window));
        let bytes = glib::Bytes::from_owned(vec![255u8; 200 * 100 * 4]);
        let image = gdk::MemoryTexture::new(200, 100, gdk::MemoryFormat::R8g8b8a8, &bytes, 800);
        shown.canvas.imp().image.replace(Some(image.upcast()));
        shown.canvas.imp().text.replace(Some(text()));
        shown.canvas.select(None);
        let c = &shown.canvas;
        let context = glib::MainContext::default();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while c.width() == 0 && std::time::Instant::now() < end {
            context.iteration(false);
        }
        assert!(c.width() > 0);
        let there = |x: f64, y: f64| {
            let (s, (cx, cy)) = (c.scale(), c.corner());
            (x * s + cx, y * s + cy)
        };
        assert!(!button(&shown.bar, "Search").is_sensitive());
        button(&shown.bar, "Copy All");
        // from the second word to the first of the next line; closer too
        for zoom in [1.0, 2.0] {
            c.zoom(zoom, there(100.0, 30.0));
            let from = there(20.0 + 160.0 / 9.0 * 4.1, 20.0);
            c.drag_from(from.0, from.1);
            c.drag_to(from, there(78.0, 44.0));
            assert_eq!(c.with_words(Text::text).unwrap(), "words\nand");
        }
        button(&shown.bar, "Copy");
        let at = there(30.0, 20.0);
        c.clicked(2, at.0, at.1);
        assert_eq!(c.with_words(Text::text).unwrap(), "two");
        c.clicked(3, at.0, at.1);
        assert_eq!(c.with_words(Text::text).unwrap(), "two words");
        // beside it: the image moves, nothing is selected
        let was = c.imp().pan.get();
        let beside = there(100.0, 90.0);
        c.drag_from(beside.0, beside.1);
        c.drag_to(beside, (beside.0 + 9.0, beside.1));
        assert!(c.selected().is_none() && c.imp().pan.get() != was);
        button(&shown.bar, "Select All").emit_clicked();
        assert_eq!(c.with_words(Text::paragraphs).unwrap(), ["two words and more"]);
        button(&shown.bar, "Search").emit_clicked();
        button(&shown.bar, "Translate").emit_clicked();
        let asked = asked.take();
        assert!(matches!(&asked[0], Command::Search(w) if w == "two words and more"));
        assert!(matches!(&asked[1], Command::Translate(p) if p == &["two words and more"]));
        window.destroy();
    }
}
