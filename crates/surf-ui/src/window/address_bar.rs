//! The address bar and the buttons beside it.

use std::rc::Rc;

use adw::prelude::*;
use gtk::gio;
use surf_engine::WebView;

use super::Inner;
use crate::{address, bookmarks, extensions, omnibox, site_info, ui};

/// What the address bar says of a page: nothing for a new tab.
fn address_of(view: &WebView) -> String {
    let uri = view.uri();
    let blank = uri == "about:blank" || extensions::new_tab_page().is_some_and(|page| page == uri);
    if blank { String::new() } else { uri.to_string() }
}

/// chrome://extensions and its subpages.
pub(crate) fn is_extensions_page(url: &str) -> bool {
    url == "chrome://extensions" || url.starts_with("chrome://extensions/") || url.starts_with("chrome://extensions?")
}

impl Inner {
    /// The buttons at the ends of the address bar.
    pub(super) fn connect_page_buttons(self: &Rc<Self>, app: &adw::Application) {
        let w = &self.window;
        let (current, open) = (Rc::downgrade(self), Rc::downgrade(self));
        let this = Rc::downgrade(self);
        let translate = crate::translate::button(move || this.upgrade().and_then(|t| t.current()));
        if let Some(address) = self.shield.parent().and_downcast::<gtk::Box>() {
            translate.insert_before(&address, Some(&self.shield));
        }
        let t = translate.downgrade();
        ui::action(app, w, "win", "translate", &[], move || {
            if let Some(t) = t.upgrade() {
                crate::translate::open(&t);
            }
        });
        self.translate.replace(Some(translate));
        let this = Rc::downgrade(self);
        let reader = crate::reader::button(move || this.upgrade().and_then(|t| t.current()));
        if let Some(address) = self.shield.parent().and_downcast::<gtk::Box>() {
            reader.insert_before(&address, Some(&self.shield));
        }
        ui::action(app, w, "win", "reader", &["<Control><Alt>r"], {
            let this = Rc::downgrade(self);
            move || {
                if let Some(view) = this.upgrade().and_then(|t| t.current()) {
                    crate::reader::toggle(&view);
                }
            }
        });
        self.reader.replace(Some(reader));
        crate::shields::attach(
            &self.shield,
            &self.prefs,
            !self.private,
            move || current.upgrade().and_then(|s| s.current()),
            move |url| {
                if let Some(s) = open.upgrade() {
                    s.add_tab(url, true);
                }
            },
        );
        let this = Rc::downgrade(self);
        self.entry.connect_icon_release(move |entry, pos| {
            let Some(this) = this.upgrade() else { return };
            match pos {
                gtk::EntryIconPosition::Secondary => this.bookmark_current(),
                _ => {
                    if let Some(view) = this.current() {
                        site_info::show(entry, entry.icon_area(gtk::EntryIconPosition::Primary), &view);
                    }
                }
            }
        });
    }

    /// Back, forward and reload.
    pub(super) fn connect_navigation(self: &Rc<Self>) {
        self.back.set_action_name(Some("win.back"));
        self.forward.set_action_name(Some("win.forward"));
        self.back_menu(&self.back, true);
        self.back_menu(&self.forward, false);
        let this = Rc::downgrade(self);
        // right click: the ways to reload, as Chrome has them
        let click = gtk::GestureClick::builder().button(3).build();
        click.connect_pressed(|g, _, x, y| {
            g.set_state(gtk::EventSequenceState::Claimed);
            let Some(button) = g.widget() else { return };
            let model = gio::Menu::new();
            model.append(Some("Reload"), Some("win.reload"));
            model.append(Some("Hard Reload"), Some("win.hard-reload"));
            model.append(Some("Empty Cache and Hard Reload"), Some("win.empty-cache-reload"));
            ui::popup_at(&gtk::PopoverMenu::from_model(Some(&model)), &button, x, y);
        });
        self.reload.add_controller(click);
        self.reload.connect_clicked(move |_| {
            let Some(view) = this.upgrade().and_then(|s| s.current()) else { return };
            if view.is_loading() { view.stop_loading() } else { view.reload() }
        });
    }

    /// Suggestions, and going to what was typed.
    pub(super) fn connect_address(self: &Rc<Self>) {
        let this = Rc::downgrade(self);
        let go: Rc<dyn Fn(&str)> = Rc::new(move |url| {
            if let Some(this) = this.upgrade() {
                this.open_here(url);
            }
        });
        let this = Rc::downgrade(self);
        let page = move || this.upgrade().and_then(|t| t.current()).map(|v| address_of(&v));
        let suggestions = omnibox::attach(&self.entry, &self.layer, self.prefs.clone(), self.private, go, page);
        self.suggestions.replace(Some(suggestions));
        let name = self.log_name();
        self.layer.add_weak_ref_notify_local(move || log::info!("{name}: freed"));
        let this = Rc::downgrade(self);
        self.entry.connect_activate(move |entry| {
            let Some(this) = this.upgrade() else { return };
            let Some(uri) = address::to_uri(&entry.text(), &this.prefs.search_template()) else { return };
            // Chrome's extensions page is the Extensions dialog here
            if is_extensions_page(&uri) {
                entry.set_text(&this.current().map(|v| v.uri().to_string()).unwrap_or_default());
                if !this.private {
                    this.show_extensions();
                }
                return;
            }
            match this.current() {
                Some(view) => {
                    view.load_uri(&uri);
                    view.grab_focus();
                }
                None => {
                    this.add_tab(&uri, true);
                }
            }
        });
    }

    /// Dragging tabs between windows. libadwaita reorders tabs within the
    /// bar, but its drag out of the bar misbehaves on KWin: the press it
    /// gives up moves the window (AdwToolbarView makes the bar a window
    /// handle), the data it offers (application/x-rootwindow-drop) is taken
    /// by file managers as a file to save, and a window's only tab can't
    /// leave. So once a tab leaves the bar, we take the press (which stops
    /// libadwaita and the window handle) and run our own drag, offering
    /// only a type of our own: our windows take it, other apps see nothing.
    /// An address dropped on the tab strip (a bookmark from the bar) opens
    /// in a new tab.
    pub(super) fn connect_address_drop(self: &Rc<Self>) {
        let Some(strip) = self.tab_bar.parent() else { return };
        let target = gtk::DropTarget::new(String::static_type(), gtk::gdk::DragAction::COPY);
        let this = Rc::downgrade(self);
        target.connect_drop(move |_, value, _, _| {
            let (Some(this), Ok(url)) = (this.upgrade(), value.get::<String>()) else { return false };
            let url = url.trim();
            if !(url.contains("://") || url.starts_with("about:")) {
                return false;
            }
            this.add_tab(url, true);
            true
        });
        strip.add_controller(target);
    }

    /// Bookmarks the current page (the star, Ctrl+D) and shows its popover.
    pub(super) fn bookmark_current(&self) {
        let Some(view) = self.current() else { return };
        let url = view.uri();
        if url.is_empty() || url == "about:blank" {
            return;
        }
        let rect = self.entry.icon_area(gtk::EntryIconPosition::Secondary);
        bookmarks::star_popover(&self.entry, rect, &url, &view.title());
    }

    pub(super) fn sync_zoom(&self) {
        let percent = self.current().map_or(100, |v| v.zoom_percent());
        self.zoom_label.set_label(&format!("{percent}%"));
    }

    pub(super) fn sync_star(&self) {
        let marked = self.current().is_some_and(|v| bookmarks::store().contains(&v.uri()));
        self.entry.set_secondary_icon_name(Some(if marked { "starred-symbolic" } else { "non-starred-symbolic" }));
        self.entry.set_secondary_icon_tooltip_text(Some(if marked { "Edit Bookmark" } else { "Bookmark This Page" }));
    }

    /// Right click on Back or Forward: the pages it goes to.
    pub(super) fn back_menu(self: &Rc<Self>, button: &gtk::Button, back: bool) {
        let (this, that) = (Rc::downgrade(self), Rc::downgrade(self));
        let view = move || this.upgrade()?.current();
        let open = move |url: &str, target| {
            if let Some(this) = that.upgrade() {
                this.open_target(url, target);
            }
        };
        let full = self.web_app.borrow().is_none();
        crate::back_menu::attach(button, back, full, Rc::new(view), Rc::new(open));
    }

    pub(super) fn focus_address(&self) {
        // in fullscreen: its bars, until the page has the focus again
        if self.browser_fullscreen.get() && !self.current().is_some_and(|v| v.is_fullscreen()) {
            self.fullscreen_pill.hide();
            self.reveal_bars(true);
        }
        self.entry.grab_focus();
        self.entry.select_region(0, -1);
    }

    pub(super) fn sync_header_if(&self, view: &WebView) {
        if self.current().as_ref() == Some(view) {
            self.sync_header();
        }
    }

    /// The padlock: shown for web pages, red when the connection isn't safe.
    fn sync_padlock(&self, view: &WebView) {
        if let Some(button) = &self.circuit {
            button.set_visible(crate::tor_page::page_host(view).is_some());
        }
        let icon = site_info::icon(view.security());
        self.entry.set_primary_icon_name(icon.map(|(name, _, _)| name));
        self.entry.set_primary_icon_tooltip_text(icon.map(|(_, tip, _)| tip));
        self.entry.set_primary_icon_activatable(icon.is_some());
        if icon.is_some_and(|(_, _, warn)| warn) {
            self.entry.add_css_class("not-secure");
        } else {
            self.entry.remove_css_class("not-secure");
        }
    }

    pub(super) fn sync_header(&self) {
        // the Picture-in-Picture button lights up when there is a video
        let pip = self.window.lookup_action("picture-in-picture").and_downcast::<gio::SimpleAction>();
        if let Some(pip) = &pip {
            pip.set_enabled(self.current().is_some_and(|v| v.has_video()));
        }
        let Some(view) = self.current() else {
            self.window.set_title(Some("Surf"));
            return;
        };
        let mut title = view.title();
        if let Some(app) = self.web_app.borrow().as_ref() {
            if let Some(back) = self.window.lookup_action("back").and_downcast::<gio::SimpleAction>() {
                back.set_enabled(view.can_go_back());
            }
            // without an address bar: say so when it is another site
            let (own, now) = (surf_engine::web_origin(&app.url), surf_engine::web_origin(&view.uri()));
            match now.filter(|n| Some(n) != own.as_ref()) {
                Some(other) => title = format!("{} — {title}", other.trim_start_matches("https://")),
                None if title.is_empty() => title = app.name.clone(),
                None => {}
            }
        }
        self.window.set_title(Some(if title.is_empty() { "Surf" } else { &title }));
        // Don't overwrite what the user is typing.
        if !self.entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN) {
            self.entry.set_text(&address_of(&view));
        }
        self.sync_star();
        self.sync_zoom();
        self.sync_padlock(&view);
        if let Some(b) = self.translate.borrow().as_ref() {
            crate::translate::sync(b, &view);
        }
        if let Some(b) = self.reader.borrow().as_ref() {
            crate::reader::sync(b, &view);
        }
        let (icon, tip) = crate::shields::icon(&view.uri());
        self.shield.set_icon_name(icon);
        self.shield.set_tooltip_text(Some(tip));
        self.back.set_sensitive(view.can_go_back());
        self.forward.set_sensitive(view.can_go_forward());
        let (icon, tip) =
            if view.is_loading() { ("process-stop-symbolic", "Stop") } else { ("view-refresh-symbolic", "Reload") };
        self.reload.set_icon_name(icon);
        self.reload.set_tooltip_text(Some(tip));
    }
}
