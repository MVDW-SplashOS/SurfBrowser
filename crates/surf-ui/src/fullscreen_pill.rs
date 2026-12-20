//! The pill at the top of a page in fullscreen: whose page it is (a page
//! could otherwise pass for the desktop or another site) and a button to
//! leave; also for the whole browser in fullscreen (F11). Shown for a few seconds, and again with the pointer at the top.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{glib, pango};

/// How long it shows at first, and once the pointer has left it.
const AT_FIRST: Duration = Duration::from_secs(5);
const AFTER_POINTER: Duration = Duration::from_millis(1200);
const FADE: Duration = Duration::from_millis(220);
/// How near the top edge the pointer brings it back.
const EDGE: f64 = 3.0;

// It fades by its colors: GTK's own crossfade builds a shader when first
// used, which held up the video for 200 ms.
const CSS: &str = "
.fullscreen-pill { margin-top: 24px; padding: 8px 8px 8px 20px; border-radius: 999px;
    background: transparent; color: transparent; box-shadow: 0 2px 12px transparent; transition: all 200ms ease-out; }
.fullscreen-pill.shown { background: rgba(30, 30, 34, 0.94); color: white; box-shadow: 0 2px 12px rgba(0, 0, 0, 0.4); }
.fullscreen-pill button { border-radius: 999px; padding: 4px 14px; background: transparent; color: transparent;
    transition: all 200ms ease-out; }
.fullscreen-pill.shown button { background: rgba(255, 255, 255, 0.14); color: white; }
.fullscreen-pill.shown button:hover { background: rgba(255, 255, 255, 0.24); }
";

pub struct FullscreenPill {
    pub root: gtk::Box,
    label: gtk::Label,
    button: gtk::Button,
    /// The page or the browser is in fullscreen.
    on: Cell<bool>,
    hovered: Cell<bool>,
    hide: RefCell<Option<glib::SourceId>>,
}

impl FullscreenPill {
    pub fn new() -> Rc<Self> {
        static STYLED: std::sync::Once = std::sync::Once::new();
        STYLED.call_once(|| crate::ui::style(CSS));
        let label = gtk::Label::builder().ellipsize(pango::EllipsizeMode::Start).max_width_chars(48).build();
        // (never the focus: the keys are the page's)
        let button = gtk::Button::builder().can_focus(false).focus_on_click(false).build();
        let row = gtk::Box::builder().spacing(16).css_classes(["fullscreen-pill"]).build();
        row.append(&label);
        row.append(&button);
        row.set_halign(gtk::Align::Center);
        row.set_valign(gtk::Align::Start);
        row.set_visible(false);
        let pill = Rc::new(Self {
            root: row.clone(),
            label,
            button,
            on: Cell::new(false),
            hovered: Cell::new(false),
            hide: RefCell::default(),
        });
        let motion = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(&pill);
        motion.connect_enter(move |_, _, _| {
            if let Some(pill) = weak.upgrade() {
                pill.hovered.set(true);
            }
        });
        let weak = Rc::downgrade(&pill);
        motion.connect_leave(move |_| {
            if let Some(pill) = weak.upgrade() {
                pill.hovered.set(false);
                if pill.on.get() {
                    pill.hide_after(AFTER_POINTER);
                }
            }
        });
        row.add_controller(motion);
        pill
    }

    pub fn connect_exit(&self, f: impl Fn() + 'static) {
        self.button.connect_clicked(move |_| f());
    }

    /// The page of `site` fills the screen now.
    pub fn enter(self: &Rc<Self>, site: &str) {
        self.start(&format!("{site} is full screen"), "Esc");
    }

    /// The browser fills the screen (F11), its bars hidden.
    pub fn enter_browser(self: &Rc<Self>) {
        self.start("Surf is full screen", "F11");
    }

    fn start(self: &Rc<Self>, label: &str, key: &str) {
        self.label.set_label(label);
        self.button.set_label(&format!("Exit Full Screen ({key})"));
        self.on.set(true);
        self.show(AT_FIRST);
    }

    pub fn leave(&self) {
        self.on.set(false);
        self.hovered.set(false);
        if let Some(timer) = self.hide.take() {
            timer.remove();
        }
        // at once: the window changes as well
        self.root.remove_css_class("shown");
        self.root.set_visible(false);
    }

    /// Not now (the browser's bars are there): until the pointer brings it.
    pub fn hide(&self) {
        self.root.remove_css_class("shown");
        self.root.set_visible(false);
    }

    /// The pointer moved, `y` below the window's top.
    pub fn pointer(self: &Rc<Self>, y: f64) {
        if self.on.get() && y <= EDGE && !self.root.has_css_class("shown") {
            self.show(AFTER_POINTER);
        }
    }

    fn show(self: &Rc<Self>, time: Duration) {
        self.root.set_visible(true);
        // (from its colors of now, once it is there)
        let root = self.root.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(root) = root.upgrade().filter(|r| r.is_visible()) {
                root.add_css_class("shown");
            }
        });
        self.hide_after(time);
    }

    fn hide_after(self: &Rc<Self>, time: Duration) {
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local_once(time, move || {
            let Some(pill) = weak.upgrade() else { return };
            pill.hide.take();
            // (leaving it starts the time again)
            if !pill.hovered.get() {
                pill.root.remove_css_class("shown");
                // gone once it faded: nothing lies over a video then
                let root = pill.root.downgrade();
                glib::timeout_add_local_once(FADE, move || {
                    if let Some(root) = root.upgrade().filter(|r| !r.has_css_class("shown")) {
                        root.set_visible(false);
                    }
                });
            }
        });
        if let Some(old) = self.hide.replace(Some(timer)) {
            old.remove();
        }
    }
}
