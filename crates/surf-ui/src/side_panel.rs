//! Extension side panels (chrome.sidePanel), at the right of a window.
//!
//! Needs SplashOS's CEF: it says which page a tab's panel shows
//! (sidePanel.setOptions can give each tab its own, or none), and tells us
//! when sidePanel.open()/close() are called.

use std::cell::RefCell;

use gtk::prelude::*;
use surf_engine::WebView;

/// Chrome's default side panel width.
const WIDTH: i32 = 360;

struct Open {
    extension: String,
    /// Opened for one tab only (sidePanel.open({tabId})): its browser id.
    tab: Option<i32>,
    view: WebView,
    url: String,
}

pub(crate) struct SidePanel {
    pub(crate) root: gtk::Box,
    title: gtk::Label,
    /// The window connects it (closing goes through the window).
    pub(crate) close_button: gtk::Button,
    open: RefCell<Option<Open>>,
}

/// What CEF says about `extension`'s panel in the tab `view`.
pub(crate) struct State {
    pub(crate) url: Option<String>,
    pub(crate) open_on_action_click: bool,
}

pub(crate) fn state(extension: &str, view: &WebView) -> Option<State> {
    let browser = view.browser_id()?;
    let v = surf_engine::query_host(&serde_json::json!({
        "type": "side_panel", "extension": extension, "browser": browser,
    }))?;
    v.get("enabled")?;
    let enabled = v.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false);
    Some(State {
        url: v.get("url").and_then(|v| v.as_str()).filter(|_| enabled).map(str::to_owned),
        open_on_action_click: v.get("open_on_action_click").and_then(|v| v.as_bool()).unwrap_or(false),
    })
}

impl SidePanel {
    pub(crate) fn new() -> Self {
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .width_request(WIDTH)
            .visible(false)
            .css_classes(["side-panel"])
            .build();
        let header =
            gtk::Box::builder().spacing(6).margin_start(12).margin_end(6).margin_top(4).margin_bottom(4).build();
        let title = gtk::Label::builder()
            .hexpand(true)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["heading"])
            .build();
        header.append(&title);
        let close = crate::ui::icon_button("window-close-symbolic", "Close Side Panel");
        close.add_css_class("flat");
        header.append(&close);
        root.append(&header);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        Self { root, title, close_button: close, open: RefCell::new(None) }
    }

    pub(crate) fn extension(&self) -> Option<String> {
        self.open.borrow().as_ref().map(|o| o.extension.clone())
    }

    /// Shows `extension`'s panel (for the tab `only_tab`, or all tabs) with
    /// the tab in front being `current`.
    pub(crate) fn open(&self, extension: &str, name: &str, only_tab: Option<i32>, current: Option<&WebView>) {
        if self.extension().as_deref() != Some(extension) {
            self.close();
            let view = WebView::new();
            crate::extension_host::open_links_in_tabs(&view);
            // to the extension, the tab in front stays the current tab
            view.hide_from_extensions();
            view.set_vexpand(true);
            self.root.append(&view);
            *self.open.borrow_mut() =
                Some(Open { extension: extension.to_owned(), tab: only_tab, view, url: String::new() });
        } else if let Some(open) = self.open.borrow_mut().as_mut() {
            open.tab = only_tab;
        }
        self.title.set_label(name);
        self.refresh(current);
    }

    pub(crate) fn close(&self) {
        if let Some(open) = self.open.borrow_mut().take() {
            self.root.remove(&open.view);
            open.view.close();
        }
        self.root.set_visible(false);
    }

    /// The tab in front changed, or the extension changed its options.
    pub(crate) fn refresh(&self, current: Option<&WebView>) {
        let mut guard = self.open.borrow_mut();
        let Some(open) = guard.as_mut() else { return };
        let Some(current) = current else {
            self.root.set_visible(false);
            return;
        };
        if open.tab.is_some() && open.tab != current.browser_id() {
            self.root.set_visible(false);
            return;
        }
        match state(&open.extension, current).and_then(|s| s.url) {
            Some(url) => {
                if url != open.url {
                    open.view.load_uri(&url);
                    open.url = url;
                }
                self.root.set_visible(true);
            }
            // no panel for this tab
            None => self.root.set_visible(false),
        }
    }
}
