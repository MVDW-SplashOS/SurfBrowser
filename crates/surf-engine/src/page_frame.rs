//! `PageFrame`: draws the page's last frame.
//!
//! While the view changes size, the page's frames come a little later than
//! the size does. A frame of another size is not stretched to the new one
//! (the page would look squished): as in Chromium it stays at its own scale
//! in the top left corner, cut off or with the page's color next to it. Of a
//! page in fullscreen (a video) it is fitted to the screen, on black.
//!
//! Going to fullscreen and back is one step (`start_switch`): the page gets
//! its new size first, and its last frame stays until a frame of that size
//! has come and the view has taken it as well. Of a video it is known where
//! it is in the page: the view then changes meanwhile, and the last frame is
//! drawn with the video zoomed to the screen (or, going back, shrunk to its
//! place in the page as it was), which is how the awaited frame looks.

use std::cell::{Cell, OnceCell, RefCell};
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

use crate::video_area::Area;

/// How long a color taken from the page is used while its size changes.
const COLOR_LASTS: Duration = Duration::from_millis(500);

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct PageFrame {
        pub(super) texture: RefCell<Option<gdk::Texture>>,
        /// Device pixels per logical pixel of the texture.
        pub(super) scale: Cell<f64>,
        /// Going to or from fullscreen.
        pub(super) switch: RefCell<Option<Switch>>,
        pub(super) windowed: RefCell<Option<Windowed>>,
        /// Fit a frame of another size, on black (fullscreen).
        pub(super) fit: Cell<bool>,
        pub(super) color: Cell<Option<(Instant, gdk::RGBA)>>,
        /// The sizes last drawn: the view's and the frame's.
        pub(super) drawn: Cell<((f64, f64), (f64, f64))>,
        pub(super) on_resize: OnceCell<Box<dyn Fn()>>,
        /// When the page last gave a frame, and when one was last drawn.
        pub(super) came: Cell<Option<Instant>>,
        pub(super) shown: Cell<Option<Instant>>,
    }

    /// For the log: how long it took since the last time.
    pub(super) fn gap(last: &Cell<Option<Instant>>, what: &str) {
        if let Some(before) = last.replace(Some(Instant::now())).map(|t| t.elapsed())
            && before > Duration::from_millis(45)
        {
            log::debug!("{what} after {before:?}");
        }
    }

    pub struct Switch {
        pub(super) started: Instant,
        /// The view's size when it started, and the one it will get.
        pub(super) from: (i32, i32),
        pub(super) to: (i32, i32),
        pub(super) fullscreen: bool,
        /// The page's last frame of the new size, with its scale.
        pub(super) next: Option<(gdk::Texture, f64)>,
        /// The frame can be drawn in the new size too, see `Windowed`.
        pub(super) zooms: bool,
        /// The view has its new size.
        pub(super) resized: bool,
    }

    /// The page before its video went to fullscreen.
    pub struct Windowed {
        pub(super) texture: gdk::Texture,
        pub(super) scale: f64,
        /// Where the video is in it.
        pub(super) area: Area,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PageFrame {
        const NAME: &'static str = "SurfPageFrame";
        type Type = super::PageFrame;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for PageFrame {}

    impl WidgetImpl for PageFrame {
        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.parent_size_allocate(width, height, baseline);
            // the window has changed: in this same picture, the page too
            let mut ends = false;
            if let Some(switch) = self.switch.borrow_mut().as_mut().filter(|s| (width, height) != s.from) {
                // (or zoomed, until the page's frame comes)
                switch.resized = switch.zooms && switch.next.is_none() && (width, height) == switch.to;
                ends = !switch.resized;
                log::debug!("fullscreen {}: the view after {:?}", switch.fullscreen, switch.started.elapsed());
            }
            if ends {
                self.obj().end_switch();
            }
            if let Some(f) = self.on_resize.get() {
                f();
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let texture = self.texture.borrow();
            let Some(texture) = texture.as_ref() else { return };
            gap(&self.shown, "a picture");
            let view = (self.obj().width() as f64, self.obj().height() as f64);
            let size = (texture.width() as f64, texture.height() as f64);
            let all = graphene::Rect::new(0.0, 0.0, view.0 as f32, view.1 as f32);
            if let Some(fullscreen) = self.switch.borrow().as_ref().filter(|s| s.resized).map(|s| s.fullscreen)
                && let Some(page) = self.windowed.borrow().as_ref()
            {
                zoomed(snapshot, texture, page, fullscreen, view);
                return;
            }
            let place = place(view, size, self.scale.get(), self.fit.get());
            if self.drawn.replace((view, size)) != (view, size) {
                log::debug!("page drawn: {size:?} in {view:?}, fitted: {}", place.is_some() && self.fit.get());
            }
            let Some((x, y, w, h)) = place else {
                // only the texture: GtkGraphicsOffload can pass it on as it is
                snapshot.append_texture(texture, &all);
                return;
            };
            let color = if self.fit.get() { gdk::RGBA::BLACK } else { self.page_color(texture) };
            snapshot.append_color(&color, &all);
            snapshot.push_clip(&all);
            snapshot.append_texture(texture, &graphene::Rect::new(x as f32, y as f32, w as f32, h as f32));
            snapshot.pop();
        }
    }

    /// The frame with its video where it will be.
    fn zoomed(snapshot: &gtk::Snapshot, texture: &gdk::Texture, page: &Windowed, fullscreen: bool, view: (f64, f64)) {
        let rect = |(x, y, w, h): Area| graphene::Rect::new(x as f32, y as f32, w as f32, h as f32);
        let size = (texture.width() as f64, texture.height() as f64);
        let shape = (page.area.2, page.area.3);
        let (from, to) = if fullscreen {
            snapshot.append_color(&gdk::RGBA::BLACK, &rect((0.0, 0.0, view.0, view.1)));
            (page.area, fitted(shape, view))
        } else {
            let (s, a) = (page.scale, page.area);
            let (w, h) = (page.texture.width() as f64 / s, page.texture.height() as f64 / s);
            snapshot.append_texture(&page.texture, &rect((0.0, 0.0, w, h)));
            (fitted(shape, size), (a.0 / s, a.1 / s, a.2 / s, a.3 / s))
        };
        let by = to.2 / from.2;
        snapshot.push_clip(&rect(to));
        snapshot.append_texture(texture, &rect((to.0 - from.0 * by, to.1 - from.1 * by, size.0 * by, size.1 * by)));
        snapshot.pop();
    }

    impl PageFrame {
        /// The page's color near its bottom right corner, left of a scroll
        /// bar: what most likely comes next to it when the view grows.
        fn page_color(&self, texture: &gdk::Texture) -> gdk::RGBA {
            if let Some((at, color)) = self.color.get()
                && at.elapsed() < COLOR_LASTS
            {
                return color;
            }
            let color = self.pixel(texture).unwrap_or(gdk::RGBA::WHITE);
            self.color.set(Some((Instant::now(), color)));
            color
        }

        fn pixel(&self, texture: &gdk::Texture) -> Option<gdk::RGBA> {
            let renderer = self.obj().native()?.renderer()?;
            let (w, h) = (texture.width() as f32, texture.height() as f32);
            let x = (w - 24.0 * self.scale.get() as f32).max(0.0).floor();
            let y = (h - 2.0).max(0.0);
            let node = gsk::TextureNode::new(texture, &graphene::Rect::new(0.0, 0.0, w, h));
            let one = renderer.render_texture(node, Some(&graphene::Rect::new(x, y, 1.0, 1.0)));
            let mut data = [0u8; 4];
            one.download(&mut data, 4);
            // GDK_MEMORY_DEFAULT: native-endian ARGB; pages are opaque
            let [_, r, g, b] = u32::from_ne_bytes(data).to_be_bytes();
            Some(gdk::RGBA::new(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0))
        }
    }
}

glib::wrapper! {
    pub struct PageFrame(ObjectSubclass<imp::PageFrame>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl PageFrame {
    pub fn new(on_resize: impl Fn() + 'static) -> Self {
        let frame: Self = glib::Object::builder().property("hexpand", true).property("vexpand", true).build();
        frame.set_overflow(gtk::Overflow::Hidden);
        let _ = frame.imp().on_resize.set(Box::new(on_resize));
        frame
    }

    pub fn texture(&self) -> Option<gdk::Texture> {
        self.imp().texture.borrow().clone()
    }

    /// The view is about to get the size `to`: keeps the last frame until
    /// it has, and a frame of that size has come. `video`: where in the
    /// last frame the video is that goes to fullscreen. True when the view
    /// can have its new size right away.
    pub fn start_switch(&self, to: (i32, i32), fullscreen: bool, video: Option<Area>) -> bool {
        let imp = self.imp();
        let from = (self.width(), self.height());
        let scale = imp.scale.get();
        let is_view = |texture: &gdk::Texture, scale: f64, view: (i32, i32)| {
            let size = (texture.width() as f64, texture.height() as f64);
            place((view.0 as f64, view.1 as f64), size, scale, false).is_none()
        };
        if fullscreen {
            let texture = imp.texture.borrow().clone().filter(|t| is_view(t, scale, from));
            imp.windowed.replace(texture.zip(video).map(|(texture, area)| imp::Windowed { texture, scale, area }));
        } else if imp.windowed.borrow().as_ref().is_some_and(|w| w.scale != scale || !is_view(&w.texture, scale, to)) {
            imp.windowed.take();
        }
        let zooms = from != to && imp.windowed.borrow().is_some();
        let started = Instant::now();
        imp.switch.replace(Some(imp::Switch { started, from, to, fullscreen, next: None, zooms, resized: false }));
        zooms
    }

    pub fn is_switching(&self) -> bool {
        self.imp().switch.borrow().is_some()
    }

    /// Shows what there is.
    pub fn end_switch(&self) {
        let Some(switch) = self.imp().switch.take() else { return };
        let had = if switch.next.is_some() { "with" } else { "without" };
        log::debug!("fullscreen {}: shown after {:?}, {had} its frame", switch.fullscreen, switch.started.elapsed());
        if let Some((texture, scale)) = switch.next {
            self.imp().texture.replace(Some(texture));
            self.imp().scale.set(scale);
        }
        self.imp().fit.set(switch.fullscreen);
        if !switch.fullscreen {
            self.imp().windowed.take();
        }
        self.queue_draw();
    }

    /// True when this is the first frame a switch waited for.
    pub fn set_texture(&self, texture: Option<&gdk::Texture>, scale: f64) -> bool {
        imp::gap(&self.imp().came, "a frame");
        let mut resized = false;
        if let (Some(switch), Some(texture)) = (self.imp().switch.borrow_mut().as_mut(), texture) {
            let to = (switch.to.0 as f64, switch.to.1 as f64);
            if place(to, (texture.width() as f64, texture.height() as f64), scale, false).is_some() {
                return false;
            }
            resized = switch.resized;
            if switch.to != switch.from && !resized {
                let first = switch.next.replace((texture.clone(), scale)).is_none();
                if first {
                    log::debug!("fullscreen {}: frame after {:?}", switch.fullscreen, switch.started.elapsed());
                }
                return first;
            }
        }
        // (a switch to the size it has needs nothing but this frame)
        if resized {
            log::debug!("the page's own frame, after the zoomed one");
        }
        let first = self.is_switching();
        self.end_switch();
        self.imp().texture.replace(texture.cloned());
        self.imp().scale.set(scale);
        self.queue_draw();
        first
    }

    pub fn set_fit(&self, fit: bool) {
        if self.imp().fit.replace(fit) != fit {
            self.queue_draw();
        }
    }
}

/// The largest area of the shape of `size` in the middle of `view`.
fn fitted(size: (f64, f64), view: (f64, f64)) -> Area {
    let by = (view.0 / size.0).min(view.1 / size.1);
    let (w, h) = (size.0 * by, size.1 * by);
    ((view.0 - w) / 2.0, (view.1 - h) / 2.0, w, h)
}

/// Where a frame of `size` device pixels goes in a view of logical size
/// `view`: x, y, width, height; None when it is the view's own size.
fn place(view: (f64, f64), size: (f64, f64), scale: f64, fit: bool) -> Option<(f64, f64, f64, f64)> {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    // with a fractional scale, Chromium's size is rounded its own way
    let slack = if scale.fract() == 0.0 { 0.0 } else { 1.5 };
    if (size.0 - view.0 * scale).abs() <= slack && (size.1 - view.1 * scale).abs() <= slack {
        return None;
    }
    if fit {
        return Some(fitted(size, view));
    }
    Some((0.0, 0.0, size.0 / scale, size.1 / scale))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_never_squished() {
        assert_eq!(place((800.0, 600.0), (800.0, 600.0), 1.0, false), None);
        assert_eq!(place((801.0, 601.0), (1001.0, 752.0), 1.25, false), None);
        // the view grew or shrank: the frame keeps its scale
        assert_eq!(place((900.0, 600.0), (1600.0, 1200.0), 2.0, false), Some((0.0, 0.0, 800.0, 600.0)));
        assert_eq!(place((799.0, 600.0), (800.0, 600.0), 1.0, false), Some((0.0, 0.0, 800.0, 600.0)));
        // fullscreen: fitted, in the middle
        assert_eq!(place((1600.0, 1000.0), (800.0, 400.0), 1.0, true), Some((0.0, 100.0, 1600.0, 800.0)));
    }

    fn texture(w: i32, h: i32) -> gdk::Texture {
        let bytes = glib::Bytes::from_owned(vec![200u8; (w * h * 4) as usize]);
        gdk::MemoryTexture::new(w, h, gdk::MemoryFormat::B8g8r8a8Premultiplied, &bytes, w as usize * 4).upcast()
    }

    /// Everything drawn, as (x, y, w, h).
    fn drawn(frame: &PageFrame) -> Option<(f32, f32, f32, f32)> {
        let snapshot = gtk::Snapshot::new();
        frame.imp().snapshot(&snapshot);
        let b = snapshot.to_node()?.bounds();
        Some((b.x(), b.y(), b.width(), b.height()))
    }

    fn resize(frame: &PageFrame, w: i32, h: i32) {
        let _ = (frame.measure(gtk::Orientation::Horizontal, -1), frame.measure(gtk::Orientation::Vertical, -1));
        frame.allocate(w, h, -1, None);
    }

    #[gtk::test]
    fn a_video_zooms_to_fullscreen_and_back() {
        let sizes = std::rc::Rc::new(Cell::new(0));
        let count = sizes.clone();
        let frame = PageFrame::new(move || count.set(count.get() + 1));
        assert_eq!(drawn(&frame), None);
        resize(&frame, 400, 300);
        assert_eq!(sizes.get(), 1);
        assert!(!frame.set_texture(Some(&texture(400, 300)), 1.0));
        assert_eq!(drawn(&frame), Some((0.0, 0.0, 400.0, 300.0)));
        // the video is a part of the page: with it, the view can grow now
        assert!(frame.start_switch((800, 600), true, Some((100.0, 50.0, 200.0, 100.0))));
        assert!(frame.is_switching());
        resize(&frame, 800, 600);
        // (black all over, the video in the middle of it)
        assert_eq!(drawn(&frame), Some((0.0, 0.0, 800.0, 600.0)));
        // a frame of neither size is not shown; the page's own ends it
        assert!(!frame.set_texture(Some(&texture(500, 300)), 1.0));
        assert!(frame.is_switching());
        assert!(frame.set_texture(Some(&texture(800, 600)), 1.0));
        assert!(!frame.is_switching());
        // back: the page of before, the video where it was
        assert!(frame.start_switch((400, 300), false, None));
        resize(&frame, 400, 300);
        assert_eq!(drawn(&frame), Some((0.0, 0.0, 400.0, 300.0)));
        assert!(frame.set_texture(Some(&texture(400, 300)), 1.0));
        assert!(frame.imp().windowed.borrow().is_none());
        // to another size than it came from there is no such picture
        frame.start_switch((800, 600), true, Some((0.0, 0.0, 10.0, 10.0)));
        assert!(!frame.start_switch((300, 300), false, None));
        frame.end_switch();
        // without a video it waits for the frame, and shows both at once
        assert!(!frame.start_switch((800, 600), true, None));
        assert!(frame.set_texture(Some(&texture(800, 600)), 1.0));
        assert!(!frame.set_texture(Some(&texture(800, 600)), 1.0));
        resize(&frame, 800, 600);
        assert!(!frame.is_switching());
        assert_eq!(frame.texture().unwrap().width(), 800);
    }

    #[gtk::test]
    fn a_frame_of_another_size() {
        let frame = PageFrame::new(|| ());
        resize(&frame, 400, 300);
        frame.set_texture(Some(&texture(200, 100)), 1.0);
        // the page's colour fills the rest, or black around it
        for fit in [true, true, false] {
            frame.set_fit(fit);
            assert_eq!(drawn(&frame), Some((0.0, 0.0, 400.0, 300.0)));
        }
        frame.set_texture(None, 1.0);
        assert_eq!(drawn(&frame), None);
    }
}
