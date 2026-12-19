//! `PageFrame`: draws the page's last frame.
//!
//! While the view changes size, the page's frames come a little later than
//! the size does. A frame of another size is not stretched to the new one
//! (the page would look squished): as in Chromium it stays at its own scale
//! in the top left corner, cut off or with the page's color next to it. Of a
//! page in fullscreen (a video) it is fitted to the screen, on black.

use std::cell::{Cell, OnceCell, RefCell};
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

/// How long a color taken from the page is used while its size changes.
const COLOR_LASTS: Duration = Duration::from_millis(500);

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct PageFrame {
        pub(super) texture: RefCell<Option<gdk::Texture>>,
        /// Device pixels per logical pixel of the texture.
        pub(super) scale: Cell<f64>,
        /// Fit a frame of another size, on black (fullscreen).
        pub(super) fit: Cell<bool>,
        pub(super) color: Cell<Option<(Instant, gdk::RGBA)>>,
        pub(super) on_resize: OnceCell<Box<dyn Fn()>>,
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
            if let Some(f) = self.on_resize.get() {
                f();
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let texture = self.texture.borrow();
            let Some(texture) = texture.as_ref() else { return };
            let view = (self.obj().width() as f64, self.obj().height() as f64);
            let size = (texture.width() as f64, texture.height() as f64);
            let all = graphene::Rect::new(0.0, 0.0, view.0 as f32, view.1 as f32);
            let place = place(view, size, self.scale.get(), self.fit.get());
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

    pub fn set_texture(&self, texture: Option<&gdk::Texture>, scale: f64) {
        self.imp().texture.replace(texture.cloned());
        self.imp().scale.set(scale);
        self.queue_draw();
    }

    pub fn set_fit(&self, fit: bool) {
        if self.imp().fit.replace(fit) != fit {
            self.queue_draw();
        }
    }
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
        let by = (view.0 / size.0).min(view.1 / size.1);
        let (w, h) = (size.0 * by, size.1 * by);
        return Some(((view.0 - w) / 2.0, (view.1 - h) / 2.0, w, h));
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
}
