//! Closed tabs and windows, to open again (Ctrl+Shift+T), and windows as
//! they are saved for the next start (session.rs).

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};

use adw::prelude::*;
use gtk::glib;
use serde_json::json;
use surf_engine::WebView;

use super::strip::tab_scroller;
use super::{ALL_WINDOWS, EMPTY_WINDOW, Inner, Session, TabId, window_of_tab_view};
use crate::session::{SavedGroup, SavedTab, SavedWindow};
use crate::tab_groups::{Group, GroupId};
use crate::{favicons, session, tab_groups};

thread_local! {
    /// What was closed in the normal windows, the last at the end.
    static CLOSED: RefCell<Vec<ClosedEntry>> = const { RefCell::new(Vec::new()) };
}

/// A closed tab, to open again.
#[derive(Clone, Debug)]
pub(super) struct ClosedTab {
    pub(super) uri: String,
    pub(super) title: String,
    pub(super) position: i32,
    pub(super) pinned: bool,
    pub(super) group: Option<GroupId>,
}

#[derive(Clone, Debug)]
pub(super) enum Closed {
    Tab(ClosedTab),
    Window(SavedWindow),
}

/// Something closed, with its number and time (seconds) for extensions.
#[derive(Clone, Debug)]
pub(super) struct ClosedEntry {
    pub(super) id: u64,
    time: i64,
    pub(super) what: Closed,
}

const MAX_CLOSED: usize = 25;

static NEXT_CLOSED: AtomicU64 = AtomicU64::new(1);

/// The normal windows as they can be opened again (session.rs).
pub(crate) fn saved_windows() -> Vec<SavedWindow> {
    let windows: Vec<_> = ALL_WINDOWS.with_borrow(|l| l.iter().filter_map(Weak::upgrade).collect());
    windows.iter().filter(|w| w.session == Session::Normal && !w.closing.get()).filter_map(|w| w.saved()).collect()
}

fn open_saved(session: Session, saved: &SavedWindow) -> Option<Rc<Inner>> {
    let factory = EMPTY_WINDOW.with_borrow(Clone::clone)?;
    let view = factory(session, (saved.width > 0 && saved.height > 0).then_some((saved.width, saved.height)))?;
    let window = window_of_tab_view(&view)?;
    if saved.maximized {
        window.window.maximize();
    }
    window.fill(saved);
    window.window.present();
    // (else GTK focuses the first button it finds in the toolbar)
    if let Some(view) = window.current() {
        view.grab_focus();
    }
    Some(window)
}

/// Opens the windows of an earlier session; how many.
pub(crate) fn open_windows(windows: &[SavedWindow]) -> usize {
    windows.iter().filter_map(|w| open_saved(Session::Normal, w)).count()
}

/// Makes the windows of the session before reopenable (Ctrl+Shift+T), the
/// first of them first.
pub(crate) fn remember_windows(windows: &[SavedWindow], time: i64) {
    CLOSED.with_borrow_mut(|l| {
        for w in windows.iter().rev() {
            let id = NEXT_CLOSED.fetch_add(1, Ordering::Relaxed);
            l.push(ClosedEntry { id, time, what: Closed::Window(w.clone()) });
        }
    });
}

/// Takes [`remember_windows`]'s back: they are open again.
pub(crate) fn forget_windows(windows: &[SavedWindow], time: i64) {
    let theirs = |e: &ClosedEntry| e.time == time && matches!(&e.what, Closed::Window(w) if windows.contains(w));
    CLOSED.with_borrow_mut(|l| l.retain(|e| !theirs(e)));
}

/// Forgets what was closed since `since` (with the history).
pub(crate) fn forget_closed(since: i64) {
    CLOSED.with_borrow_mut(|l| l.retain(|e| e.time < since));
    surf_engine::post_host_message(&json!({"type": "sessions_changed"}));
}

impl Inner {
    /// What to keep of a tab that closes; None: nothing worth reopening
    /// (an empty tab, an extension's page or window).
    pub(super) fn closed_tab(&self, page: &adw::TabPage) -> Option<ClosedTab> {
        let tabs = self.tabs.borrow();
        let tab = tabs.iter().find(|t| &t.page == page)?;
        let uri = tab.view.uri();
        if self.popup.get() || uri.is_empty() || uri.starts_with("about:") || uri.starts_with("chrome-extension:") {
            return None;
        }
        Some(ClosedTab {
            uri,
            title: tab.view.title(),
            position: if self.is_parked(page) { 0 } else { self.tab_view.page_position(page).max(0) },
            pinned: page.is_pinned(),
            group: tab.group,
        })
    }

    /// The window as it can be opened again; None: nothing in it to keep.
    pub(super) fn saved(&self) -> Option<SavedWindow> {
        let (tv, parked) = (&self.tab_view, &self.parking);
        let mut pages: Vec<adw::TabPage> = (0..tv.n_pages()).map(|i| tv.nth_page(i)).collect();
        // the tabs of collapsed groups, where they will be when expanded
        let mut collapsed: Vec<(u32, GroupId)> =
            self.groups.borrow().iter().filter_map(|g| Some((g.collapsed?, g.id))).collect();
        collapsed.sort_unstable();
        let mut added = 0;
        for (at, id) in collapsed {
            let members = (0..parked.n_pages()).map(|i| parked.nth_page(i)).filter(|p| self.group_of(p) == Some(id));
            let members: Vec<_> = members.collect();
            let at = (at as usize + added).min(pages.len());
            added += members.len();
            pages.splice(at..at, members);
        }
        let front = tv.selected_page();
        let mut active = 0;
        let mut tabs = Vec::new();
        for page in &pages {
            let Some(tab) = self.closed_tab(page) else { continue };
            if front.as_ref() == Some(page) {
                active = tabs.len();
            }
            tabs.push(SavedTab { url: tab.uri, title: tab.title, pinned: tab.pinned, group: tab.group });
        }
        if tabs.is_empty() {
            return None;
        }
        let groups = self.groups.borrow();
        let groups = groups.iter().filter(|g| tabs.iter().any(|t| t.group == Some(g.id)));
        let groups = groups.map(|g| SavedGroup {
            id: g.id,
            name: g.name.clone(),
            color: g.color.name().to_lowercase(),
            collapsed: g.collapsed.is_some(),
        });
        let groups = groups.collect();
        // (the size it goes back to, when it is maximized)
        let (width, height) = self.window.default_size();
        Some(SavedWindow { tabs, active, groups, width, height, maximized: self.window.is_maximized() })
    }

    /// Puts the tabs of `saved` in this (new) window. Only the one in front
    /// loads; the others do when they are shown.
    fn fill(self: &Rc<Self>, saved: &SavedWindow) {
        let mut pages = Vec::new();
        for tab in &saved.tabs {
            let view = self.new_view();
            view.start_quiet();
            let page = self.page_of(self.add_view_at(view.clone(), None, false, tab.pinned));
            pages.push((page, view, tab));
        }
        if let Some((page, ..)) = pages.get(saved.active).or(pages.first()) {
            self.tab_view.set_selected_page(page);
        }
        for (page, view, tab) in &pages {
            view.load_when_shown(&tab.url, &tab.title);
            if let Some(icon) = favicons::get(&tab.url) {
                page.set_icon(Some(&icon));
            }
        }
        for group in &saved.groups {
            let color = tab_groups::Color::by_name(&group.color).unwrap_or(tab_groups::Color::Grey);
            self.groups.borrow_mut().push(Group { id: group.id, name: group.name.clone(), color, collapsed: None });
            self.groups_made.set(self.groups_made.get() + 1);
        }
        // (all of them before groups_changed(), which drops the empty groups)
        for (page, _, tab) in &pages {
            let group = tab.group.filter(|id| saved.groups.iter().any(|g| g.id == *id));
            if let Some(t) = self.tabs.borrow_mut().iter_mut().find(|t| &t.page == page) {
                t.group = group;
            }
        }
        pages.iter().for_each(|(page, ..)| self.sync_indicator(page));
        self.groups_changed();
        for group in saved.groups.iter().filter(|g| g.collapsed) {
            self.collapse(group.id);
        }
        // the tab bar ends up at its last tabs: to the one in front, once
        // all have their width (the tabs are equally wide)
        let this = Rc::downgrade(self);
        let (mut last, mut same, mut left) = (0.0, 0, 50);
        glib::timeout_add_local(std::time::Duration::from_millis(100), move || {
            let Some(this) = this.upgrade() else { return glib::ControlFlow::Break };
            let (tv, scroller) = (&this.tab_view, tab_scroller(this.tab_bar.upcast_ref()));
            let (Some(page), Some(scroller)) = (tv.selected_page(), scroller) else { return glib::ControlFlow::Break };
            let count = tv.n_pages() - tv.n_pinned_pages();
            if page.is_pinned() || count == 0 {
                return glib::ControlFlow::Break;
            }
            let a = scroller.hadjustment();
            let width = (a.upper() - a.lower()) / count as f64;
            let middle = a.lower() + width * ((tv.page_position(&page) - tv.n_pinned_pages()) as f64 + 0.5);
            a.set_value(middle - a.page_size() / 2.0);
            let size = a.upper() + a.page_size();
            same = if size == last && this.window.is_mapped() { same + 1 } else { 0 };
            (last, left) = (size, left - 1);
            if same == 4 || left == 0 { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
        });
    }

    /// The only tab is one that a new window starts with.
    pub(super) fn is_fresh(&self) -> bool {
        let tabs = self.tabs.borrow();
        let [tab] = tabs.as_slice() else { return false };
        let uri = tab.view.uri();
        !tab.view.can_go_back()
            && (uri.is_empty()
                || uri == "about:blank"
                || uri == self.new_tab_address()
                || uri == self.prefs.start_page())
    }

    /// The closed tabs this window can reopen.
    pub(super) fn with_closed<T>(&self, f: impl FnOnce(&mut Vec<ClosedEntry>) -> T) -> T {
        if self.private { f(&mut self.closed.borrow_mut()) } else { CLOSED.with_borrow_mut(f) }
    }

    pub(super) fn remember_closed(&self, closed: Closed) {
        let time = glib::DateTime::now_utc().map_or(0, |t| t.to_unix());
        self.with_closed(|l| {
            l.push(ClosedEntry { id: NEXT_CLOSED.fetch_add(1, Ordering::Relaxed), time, what: closed });
            if l.len() > MAX_CLOSED {
                l.remove(0);
            }
        });
        if !self.private {
            surf_engine::post_host_message(&json!({"type": "sessions_changed"}));
        }
    }

    /// Ctrl+Shift+T: the tab (or window) closed last, where it was.
    pub(super) fn reopen_closed(self: &Rc<Self>) {
        if let Some(entry) = self.with_closed(Vec::pop) {
            self.reopen_entry(entry.what);
        }
    }

    /// Opens what was closed again: (the window it is in now, the tab).
    pub(super) fn reopen_entry(self: &Rc<Self>, closed: Closed) -> Option<(Rc<Self>, Option<TabId>)> {
        if !self.private {
            surf_engine::post_host_message(&json!({"type": "sessions_changed"}));
        }
        match closed {
            Closed::Tab(tab) => {
                let id = self.reopen(&tab, true);
                // a group that is still there takes it back
                if let Some(group) = tab.group.filter(|g| self.groups.borrow().iter().any(|x| x.id == *g)) {
                    self.set_group(&self.page_of(id), Some(group));
                }
                Some((self.clone(), Some(id)))
            }
            Closed::Window(saved) => {
                session::reopened(&saved);
                Some((open_saved(self.session, &saved)?, None))
            }
        }
    }

    fn reopen(self: &Rc<Self>, tab: &ClosedTab, select: bool) -> TabId {
        let view = self.new_view();
        view.start_quiet();
        let id = self.add_view(view, Some(&tab.uri), select);
        let page = self.page_of(id);
        if tab.pinned {
            self.tab_view.set_page_pinned(&page, true);
        }
        // pinned tabs stay before the others
        let (pinned, all) = (self.tab_view.n_pinned_pages(), self.tab_view.n_pages());
        let (first, last) = if tab.pinned { (0, pinned - 1) } else { (pinned, all - 1) };
        self.move_page(&page, tab.position.clamp(first, last));
        id
    }

    /// What can be reopened, the last closed first.
    pub(crate) fn recently_closed(max: usize) -> Vec<serde_json::Value> {
        let tab = |t: &ClosedTab| json!({"url": t.uri, "title": t.title, "index": t.position, "pinned": t.pinned});
        CLOSED.with_borrow(|l| {
            let entry = |e: &ClosedEntry| {
                let (tabs, window) = match &e.what {
                    Closed::Tab(t) => (vec![tab(t)], false),
                    Closed::Window(w) => {
                        let tab = |(i, t): (usize, &SavedTab)| {
                            json!({"url": t.url, "title": t.title, "index": i, "pinned": t.pinned})
                        };
                        (w.tabs.iter().enumerate().map(tab).collect(), true)
                    }
                };
                json!({"id": e.id.to_string(), "time": e.time, "tabs": tabs, "window": window})
            };
            l.iter().rev().take(max).map(entry).collect()
        })
    }

    /// Reopens entry `id` (None: the last one): its window, and its tab when
    /// it was one.
    pub(crate) fn restore_closed(self: &Rc<Self>, id: Option<&str>) -> Option<(Rc<Self>, Option<WebView>)> {
        let closed = CLOSED.with_borrow_mut(|l| match id {
            None => l.pop(),
            Some(id) => l.iter().position(|e| e.id.to_string() == id).map(|i| l.remove(i)),
        })?;
        let (window, tab) = self.reopen_entry(closed.what)?;
        let view = tab.and_then(|t| window.view_of(t));
        Some((window, view))
    }
}
