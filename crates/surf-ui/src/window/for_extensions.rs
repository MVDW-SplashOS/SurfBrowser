//! What the extension host asks of a window (extension_host.rs).

use std::rc::Rc;

use adw::prelude::*;
use serde_json::json;
use surf_engine::WebView;

use super::{Inner, Session, Tab, TabId, window_of_tab_view};
use crate::tab_groups::GroupId;
use crate::{address, session};

impl Inner {
    pub(crate) fn extension_key(&self) -> &str {
        &self.ext_key
    }

    pub(crate) fn gtk_window(&self) -> &adw::ApplicationWindow {
        &self.window
    }

    /// Tells extensions (SplashOS's CEF) this window's state and tabs.
    pub(crate) fn report_to_extensions(&self) {
        if self.session == Session::Normal {
            session::changed();
        }
        if self.ext_key.is_empty() || self.closing.get() {
            return;
        }
        let w = &self.window;
        let state = if w.is_fullscreen() {
            "fullscreen"
        } else if w.is_maximized() {
            "maximized"
        } else {
            "normal"
        };
        let (width, height) = if w.width() > 0 { (w.width(), w.height()) } else { w.default_size() };
        let (tv, parked) = (&self.tab_view, &self.parking);
        let tabs: Vec<i32> = (0..tv.n_pages())
            .map(|i| tv.nth_page(i))
            .chain((0..parked.n_pages()).map(|i| parked.nth_page(i)))
            .filter_map(|page| self.tab_for_page(&page))
            .filter_map(|v| v.browser_id())
            .collect();
        let active = self.current().and_then(|v| v.browser_id()).unwrap_or(0);
        let browser = |t: &Tab| t.view.browser_id();
        let pinned: Vec<i32> = self.tabs.borrow().iter().filter(|t| t.page.is_pinned()).filter_map(browser).collect();
        let grouped: Vec<(i32, GroupId)> =
            self.tabs.borrow().iter().filter_map(|t| Some((browser(t)?, t.group?))).collect();
        let groups: Vec<serde_json::Value> = self
            .groups
            .borrow()
            .iter()
            .filter(|g| grouped.iter().any(|(_, id)| *id == g.id))
            .map(|g| {
                json!({"id": g.id, "title": g.name, "color": g.color.name().to_lowercase(),
                       "collapsed": g.collapsed.is_some()})
            })
            .collect();
        surf_engine::post_host_message(&json!({
            "type": "window",
            "key": self.ext_key,
            "focused": w.is_active(),
            "left": 0, "top": 0, "width": width, "height": height,
            "state": state,
            "kind": if self.popup.get() { "popup" } else { "normal" },
            "tabs": tabs,
            "active": active,
            "private": self.private,
            "pinned": pinned,
            "grouped": grouped,
            "groups": groups,
        }));
    }

    /// The tab of CEF browser `id`.
    pub(crate) fn find_browser(&self, id: i32) -> Option<(adw::TabPage, WebView)> {
        self.tabs.borrow().iter().find(|t| t.view.browser_id() == Some(id)).map(|t| (t.page.clone(), t.view.clone()))
    }

    /// Moves a tab to `index` (-1: the end) of `to`, which may be another
    /// window of the same session.
    pub(crate) fn move_tab_to(self: &Rc<Self>, page: &adw::TabPage, to: &Rc<Self>, index: i32) -> Result<(), String> {
        if self.is_parked(page) {
            self.expand_all();
        }
        if Rc::ptr_eq(self, to) {
            let (pinned, all) = (self.tab_view.n_pinned_pages(), self.tab_view.n_pages());
            let (first, last) = if page.is_pinned() { (0, pinned - 1) } else { (pinned, all - 1) };
            let at = if index < 0 { last } else { index.clamp(first, last) };
            self.move_page(page, at);
            // out of its group, or into one, as when the user drags it
            self.on_tab_dragged(page, at);
        } else {
            if self.session != to.session {
                return Err("Tabs can only be moved between windows of the same kind".into());
            }
            let pinned = to.tab_view.n_pinned_pages();
            let at = if index < 0 { to.tab_view.n_pages() } else { index.clamp(pinned, to.tab_view.n_pages()) };
            if page.is_pinned() {
                self.tab_view.set_page_pinned(page, false);
            }
            self.reordering.set(true);
            self.tab_view.transfer_page(page, &to.tab_view, at);
            self.reordering.set(false);
        }
        Ok(())
    }

    /// Moves a tab into a window of its own.
    pub(crate) fn tab_to_new_window(self: &Rc<Self>, page: &adw::TabPage) -> Option<Rc<Self>> {
        let to = window_of_tab_view(&self.open_window_for_tab()?)?;
        self.move_tab_to(page, &to, 0).ok()?;
        to.window.present();
        Some(to)
    }

    pub(crate) fn pin_tab(self: &Rc<Self>, page: &adw::TabPage, pinned: bool) {
        if self.is_parked(page) {
            self.expand_all();
        }
        if pinned {
            self.set_group(page, None);
        }
        self.tab_view.set_page_pinned(page, pinned);
        self.report_to_extensions();
    }

    pub(crate) fn duplicate_tab(self: &Rc<Self>, page: &adw::TabPage) -> Option<WebView> {
        let uri = self.tab_for_page(page)?.uri();
        let at = self.tab_view.page_position(page);
        let group = self.group_of(page);
        let id = self.add_tab(&uri, true);
        let new = self.page_of(id);
        if at >= 0 {
            self.move_page(&new, (at + 1).max(self.tab_view.n_pinned_pages()));
        }
        self.place_in_group(&new, group);
        self.view_of(id)
    }

    /// The address a search for `words` goes to.
    pub(crate) fn search_address(&self, words: &str) -> String {
        address::search(words, &self.prefs.search_template())
    }

    pub(crate) fn load_here(self: &Rc<Self>, url: &str) {
        self.open_here(url);
    }

    pub(crate) fn current_view(&self) -> Option<WebView> {
        self.current()
    }

    pub(crate) fn is_private(&self) -> bool {
        self.private
    }

    /// Its pages are being closed.
    pub(crate) fn is_closing(&self) -> bool {
        self.closing.get()
    }

    /// The tabs' titles and pages, for a list to choose from.
    pub(crate) fn tab_list(&self) -> Vec<(String, WebView)> {
        self.tabs.borrow().iter().map(|t| (t.page.title().to_string(), t.view.clone())).collect()
    }

    /// tabs.create: a tab at `index` (-1: at the end).
    pub(crate) fn add_tab_at(self: &Rc<Self>, uri: &str, select: bool, index: i32) -> WebView {
        let id = self.add_tab(uri, select);
        let page = self.page_of(id);
        if index >= 0 && index < self.tab_view.n_pages() - 1 {
            self.move_page(&page, index);
        }
        self.view_of(id).expect("just added")
    }

    pub(crate) fn view_of(&self, id: TabId) -> Option<WebView> {
        self.tabs.borrow().iter().find(|t| t.id == id).map(|t| t.view.clone())
    }

    pub(crate) fn first_view(&self) -> Option<WebView> {
        self.tabs.borrow().first().map(|t| t.view.clone())
    }

    pub(crate) fn activate_page(self: &Rc<Self>, page: &adw::TabPage) {
        // in a collapsed group: open the groups first
        let parked = &self.parking;
        if (0..parked.n_pages()).any(|i| parked.nth_page(i) == *page) {
            self.expand_all();
        }
        self.tab_view.set_selected_page(page);
        self.window.present();
    }

    pub(crate) fn close_tab_page(&self, page: &adw::TabPage) {
        self.tab_view.close_page(page);
    }

    /// Closes the tabs whose address starts with `prefix` (never the window:
    /// an empty tab stays when there were no others).
    pub(crate) fn close_tabs_of(self: &Rc<Self>, prefix: &str) {
        let tabs: Vec<(adw::TabPage, WebView)> =
            self.tabs.borrow().iter().map(|t| (t.page.clone(), t.view.clone())).collect();
        let (gone, kept): (Vec<_>, Vec<_>) = tabs.into_iter().partition(|(_, v)| v.uri().starts_with(prefix));
        if !gone.is_empty() && kept.is_empty() {
            self.add_tab("about:blank", true);
        }
        for (page, view) in gone {
            if (0..self.tab_view.n_pages()).any(|i| self.tab_view.nth_page(i) == page) {
                self.tab_view.close_page(&page);
            } else {
                // in a collapsed group
                view.close();
            }
        }
    }

    /// An extension's popup window: the page alone, no tab strip.
    /// Opens `extension`'s side panel (for the tab `only_tab` alone if
    /// given).
    pub(crate) fn open_side_panel(&self, extension: &str, only_tab: Option<i32>) {
        let name = crate::extensions::loaded()
            .into_iter()
            .find(|e| e.id == extension)
            .map(|e| e.manifest.name)
            .unwrap_or_default();
        self.side_panel.open(extension, &name, only_tab, self.current().as_ref());
    }

    pub(crate) fn close_side_panel(&self, extension: &str) {
        if self.side_panel.extension().as_deref() == Some(extension) {
            self.side_panel.close();
        }
    }

    /// Clicking the action of an extension whose panel opens that way.
    pub(crate) fn toggle_side_panel(&self, extension: &str) {
        if self.side_panel.extension().as_deref() == Some(extension) && self.side_panel.root.is_visible() {
            self.side_panel.close();
        } else {
            self.open_side_panel(extension, None);
        }
    }

    /// The extension changed its panel options.
    pub(crate) fn refresh_side_panel(&self, extension: &str) {
        if self.side_panel.extension().as_deref() == Some(extension) {
            self.side_panel.refresh(self.current().as_ref());
        }
    }
}
