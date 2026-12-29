//! Fullscreen: the browser's (F11) and a page's.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use surf_engine::WebView;

use super::Inner;

impl Inner {
    /// Leaving fullscreen, and its pill and bars.
    pub(super) fn connect_fullscreen(self: &Rc<Self>) {
        // Esc leaves a page's fullscreen (as in Chrome, before the page sees it)
        let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        let this = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            let view = this.upgrade().and_then(|t| t.current()).filter(|v| v.is_fullscreen());
            match (key, view) {
                (gtk::gdk::Key::Escape, Some(view)) => {
                    view.exit_fullscreen();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        self.window.add_controller(keys);

        // the pill's button, and the pointer at the top brings the pill back
        let this = Rc::downgrade(self);
        self.fullscreen_pill.connect_exit(move || {
            let Some(this) = this.upgrade() else { return };
            match this.current().filter(|v| v.is_fullscreen()) {
                Some(view) => view.exit_fullscreen(),
                None => this.window.unfullscreen(),
            }
        });
        // the bars shown for the address bar go when the page has the focus
        let this = Rc::downgrade(self);
        self.window.connect_focus_widget_notify(move |w| {
            let Some(this) = this.upgrade().filter(|t| t.browser_fullscreen.get()) else { return };
            let on_page = gtk::prelude::GtkWindowExt::focus(w).is_some_and(|f| f.is_ancestor(&this.tab_view));
            if on_page && this.toolbar.reveals_top_bars() {
                this.reveal_bars(false);
            }
        });
        let motion = gtk::EventControllerMotion::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        let (pill, toolbar) = (Rc::downgrade(&self.fullscreen_pill), self.toolbar.downgrade());
        motion.connect_motion(move |_, _, y| {
            // (not over the address bar)
            if let (Some(pill), Some(toolbar)) = (pill.upgrade(), toolbar.upgrade())
                && !toolbar.reveals_top_bars()
            {
                pill.pointer(y);
            }
        });
        self.window.add_controller(motion);

        // leaving fullscreen some other way (window manager, tab switch)
        // ends the page's fullscreen too
        let this = Rc::downgrade(self);
        self.window.connect_fullscreened_notify(move |w| {
            let Some(this) = this.upgrade() else { return };
            if w.is_fullscreen() {
                if let Some(view) = this.current().filter(|v| v.is_fullscreen()) {
                    this.page_fills_window(&view);
                } else {
                    // F11, the menu, an extension or the window manager
                    this.browser_fullscreen.set(true);
                    this.browser_fills_window();
                }
                return;
            }
            this.browser_fullscreen.set(false);
            this.fullscreen_pill.leave();
            this.reveal_bars(true);
            let views: Vec<WebView> = this.tabs.borrow().iter().map(|t| t.view.clone()).collect();
            for v in views.iter().filter(|v| v.is_fullscreen()) {
                v.exit_fullscreen();
            }
        });
    }

    /// The page in fullscreen gets the whole window, and the pill says so.
    pub(super) fn page_fills_window(&self, view: &WebView) {
        self.reveal_bars(false);
        self.fullscreen_pill.enter(&crate::prompts::site_name(&view.uri()));
    }

    /// The browser in fullscreen (F11) shows the page only, as in Chrome.
    pub(super) fn browser_fills_window(&self) {
        self.reveal_bars(false);
        self.fullscreen_pill.enter_browser();
    }

    /// F11: the browser to fullscreen, or out of it (and of a page's).
    pub(super) fn toggle_fullscreen(&self) {
        if self.window.is_fullscreen() {
            self.window.unfullscreen();
        } else {
            self.window.fullscreen();
        }
    }

    /// Shows or hides the bars above the page for fullscreen, at
    /// once: sliding, they gave the page a new size (and layout) every frame.
    pub(super) fn reveal_bars(&self, reveal: bool) {
        const ANIMATIONS: &str = "gtk-enable-animations";
        let settings = self.window.settings();
        let animated = settings.is_gtk_enable_animations();
        if animated {
            settings.set_gtk_enable_animations(false);
        }
        self.toolbar.set_reveal_top_bars(reveal);
        if animated {
            // back to the system's value (and following it)
            settings.reset_property(ANIMATIONS);
        }
    }
}
