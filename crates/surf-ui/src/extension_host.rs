//! The browser's windows and tabs for extensions, with SplashOS's CEF
//! (surf_engine::set_host_handler): each window reports its tabs, the
//! one in front, focus and size (`Inner::report_to_extensions`), and this
//! carries out what extensions ask for: open a tab (tabs.create,
//! runtime.openOptionsPage) or a window (windows.create, popup windows too),
//! close, focus, resize them, show an extension's popup (action.openPopup),
//! redraw a toolbar button (badge, icon). Private windows are not reported.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::glib;
use serde_json::{Value, json};
use surf_engine::WebView;

use crate::window::Inner;

/// Opens a browser window with these addresses (the app's own way) and
/// returns its extension key.
type NewWindow = Rc<dyn Fn(Vec<String>) -> Option<String>>;

thread_local! {
    static WINDOWS: RefCell<Vec<(String, Weak<Inner>)>> = const { RefCell::new(Vec::new()) };
    static NEW_WINDOW: RefCell<Option<NewWindow>> = const { RefCell::new(None) };
}

/// Starts the host (once, after the engine is up). `new_window` opens a
/// browser window and returns `BrowserWindow::extension_key`. False with a
/// stock CEF.
pub fn init(new_window: impl Fn(Vec<String>) -> Option<String> + 'static) -> bool {
    NEW_WINDOW.with_borrow_mut(|n| *n = Some(Rc::new(new_window)));
    surf_engine::set_host_handler(handle)
}

pub(crate) fn register(inner: &Rc<Inner>) {
    WINDOWS.with_borrow_mut(|w| {
        w.retain(|(_, i)| i.upgrade().is_some());
        w.push((inner.extension_key().to_owned(), Rc::downgrade(inner)));
    });
}

pub(crate) fn unregister(key: &str) {
    if key.is_empty() {
        return;
    }
    WINDOWS.with_borrow_mut(|w| w.retain(|(k, _)| k != key));
    surf_engine::post_host_message(&json!({"type": "window_closed", "key": key}));
}

fn windows() -> Vec<Rc<Inner>> {
    WINDOWS.with_borrow(|w| w.iter().filter_map(|(_, i)| i.upgrade()).collect())
}

fn window(key: &str) -> Option<Rc<Inner>> {
    windows().into_iter().find(|w| w.extension_key() == key)
}

/// The window in use: the active one, else the newest.
fn current_window() -> Option<Rc<Inner>> {
    let all = windows();
    all.iter().find(|w| w.gtk_window().is_active()).cloned().or_else(|| all.last().cloned())
}

fn find_browser(id: i32) -> Option<(Rc<Inner>, adw::TabPage, WebView)> {
    windows().into_iter().find_map(|w| w.find_browser(id).map(|(p, v)| (w, p, v)))
}

fn reply(request: &Value, answer: Value) {
    let Some(id) = request.get("request").and_then(Value::as_i64) else { return };
    let mut answer = answer;
    answer["type"] = json!("reply");
    answer["request"] = json!(id);
    surf_engine::post_host_message(&answer);
}

fn error(request: &Value, message: &str) {
    reply(request, json!({"error": message}));
}

fn str_of<'a>(m: &'a Value, key: &str) -> &'a str {
    m.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn int_of(m: &Value, key: &str) -> Option<i64> {
    m.get(key).and_then(Value::as_i64)
}

fn bool_of(m: &Value, key: &str) -> Option<bool> {
    m.get(key).and_then(Value::as_bool)
}

/// Answers with the browser id once `view`'s browser exists (and its
/// window has reported it).
fn reply_when_ready(request: Value, inner: &Rc<Inner>, view: &WebView) {
    let inner = Rc::downgrade(inner);
    view.on_browser_ready(move |view| {
        if let Some(inner) = inner.upgrade() {
            inner.report_to_extensions();
        }
        match view.browser_id() {
            Some(id) => reply(&request, json!({"browser": id})),
            None => error(&request, "The tab closed"),
        }
    });
}

fn handle(m: Value) {
    match str_of(&m, "type") {
        "create_tab" => create_tab(m),
        "close_tab" => {
            if let Some((w, page, _)) = int_of(&m, "browser").and_then(|id| find_browser(id as i32)) {
                w.close_tab_page(&page);
            }
        }
        "activate_tab" => {
            if let Some((w, page, _)) = int_of(&m, "browser").and_then(|id| find_browser(id as i32)) {
                w.activate_page(&page);
                w.report_to_extensions();
            }
        }
        "create_window" => create_window(m),
        "update_window" => {
            if let Some(w) = window(str_of(&m, "window")) {
                update_window(&w, &m);
            }
        }
        "close_window" => {
            if let Some(w) = window(str_of(&m, "window")) {
                log::info!("an extension closes window {}", str_of(&m, "window"));
                w.gtk_window().close();
            }
        }
        "open_popup" => {
            let result = window(str_of(&m, "window"))
                .ok_or_else(|| "No such window".to_owned())
                .and_then(|w| crate::extensions::open_popup(w.gtk_window().upcast_ref(), str_of(&m, "extension")));
            match result {
                Ok(()) => reply(&m, json!({})),
                Err(e) => error(&m, &e),
            }
        }
        "action_changed" => {
            let extension = str_of(&m, "extension").to_owned();
            // after CEF has finished changing it
            glib::idle_add_local_once(move || crate::extensions::refresh_actions(Some(&extension)));
        }
        "side_panel" => {
            let Some(w) = window(str_of(&m, "window")) else { return };
            let extension = str_of(&m, "extension");
            if bool_of(&m, "open").unwrap_or(false) {
                let tab = int_of(&m, "browser").filter(|&b| b > 0).map(|b| b as i32);
                w.open_side_panel(extension, tab);
            } else {
                w.close_side_panel(extension);
            }
        }
        "side_panel_changed" => {
            let extension = str_of(&m, "extension").to_owned();
            glib::idle_add_local_once(move || {
                for w in windows() {
                    w.refresh_side_panel(&extension);
                }
            });
        }
        "extension_loaded" => {
            let path = std::path::PathBuf::from(str_of(&m, "path"));
            let error = m.get("error").and_then(Value::as_str).map(str::to_owned);
            // once CEF is done adding it
            glib::idle_add_local_once(move || crate::extensions::extension_loaded(&path, error.as_deref()));
        }
        "permission_request" => {
            let Some(w) = current_window() else { return error(&m, "No window") };
            let warnings: Vec<String> = m
                .get("warnings")
                .and_then(Value::as_array)
                .map(|l| l.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                .unwrap_or_default();
            w.gtk_window().present();
            let parent: gtk::Widget = w.gtk_window().clone().upcast();
            let name = str_of(&m, "name").to_owned();
            crate::extensions::ask_permissions(&parent, &name, &warnings, move |granted| {
                reply(&m, json!({"granted": granted}));
            });
        }
        other => log::debug!("extension host: unknown request {other}"),
    }
}

/// Links in an extension's own views (popup, side panel) open as tabs of
/// the window in use.
pub(crate) fn open_links_in_tabs(view: &WebView) {
    view.connect_new_tab_requested(|_, uri, select| {
        if let Some(w) = current_window() {
            w.add_tab_at(uri, select, -1);
        }
    });
    view.connect_page_opened(|_, popup, select| {
        if let Some(w) = current_window() {
            w.add_opened_page(None, popup, select);
        }
    });
}

/// The window to show a message in.
pub(crate) fn front_window() -> Option<adw::ApplicationWindow> {
    current_window().map(|w| w.gtk_window().clone())
}

/// Closes the tabs and side panels showing pages of `extension`.
pub(crate) fn close_extension_pages(extension: &str) {
    for w in windows() {
        w.close_side_panel(extension);
        w.close_tabs_of(&format!("chrome-extension://{extension}/"));
    }
}

fn create_tab(m: Value) {
    let key = str_of(&m, "window");
    let target = if key.is_empty() { current_window() } else { window(key) };
    let Some(target) = target else {
        // no browser window (all private or none): open one
        let url = str_of(&m, "url").to_owned();
        let new_window = NEW_WINDOW.with_borrow(Clone::clone);
        let Some(key) = new_window.and_then(|n| n(vec![url])) else {
            return error(&m, "Cannot open a window");
        };
        let Some(w) = window(&key) else { return error(&m, "Cannot open a window") };
        let Some(view) = w.first_view() else { return error(&m, "Cannot open a tab") };
        return reply_when_ready(m, &w, &view);
    };
    let active = bool_of(&m, "active").unwrap_or(true);
    let index = int_of(&m, "index").unwrap_or(-1) as i32;
    let view = target.add_tab_at(str_of(&m, "url"), active, index);
    if active {
        target.gtk_window().present();
    }
    reply_when_ready(m, &target, &view);
}

fn create_window(m: Value) {
    if m.get("tab").is_some() {
        return error(&m, "Moving a tab into a new window is not supported");
    }
    let urls: Vec<String> = m
        .get("urls")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|u| u.as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    let new_window = NEW_WINDOW.with_borrow(Clone::clone);
    let Some(key) = new_window.and_then(|n| n(urls)) else { return error(&m, "Cannot open a window") };
    let Some(w) = window(&key) else { return error(&m, "Cannot open a window") };
    if str_of(&m, "kind") == "popup" {
        w.set_popup_mode();
    }
    update_window(&w, &m);
    let Some(view) = w.first_view() else {
        w.report_to_extensions();
        return reply(&m, json!({"window": key}));
    };
    let inner = Rc::downgrade(&w);
    view.on_browser_ready(move |_| {
        if let Some(inner) = inner.upgrade() {
            inner.report_to_extensions();
        }
        reply(&m, json!({"window": key}));
    });
}

/// Size, state and focus as windows.create/update ask (positions are the
/// compositor's on Wayland).
fn update_window(w: &Rc<Inner>, m: &Value) {
    let gw = w.gtk_window();
    log::info!("an extension updates window {}: {m}", w.extension_key());
    let (dw, dh) = gw.default_size();
    if let (Some(width), Some(height)) =
        (int_of(m, "width").or(Some(dw as i64)), int_of(m, "height").or(Some(dh as i64)))
        && (m.get("width").is_some() || m.get("height").is_some())
    {
        gw.set_default_size(width as i32, height as i32);
    }
    match str_of(m, "state") {
        "maximized" => gw.maximize(),
        "minimized" => gw.minimize(),
        "fullscreen" | "locked-fullscreen" => gw.fullscreen(),
        "normal" => {
            gw.unfullscreen();
            gw.unmaximize();
        }
        _ => {}
    }
    match bool_of(m, "focused") {
        Some(true) => gw.present(),
        Some(false) => gw.minimize(),
        None => {}
    }
    w.report_to_extensions();
}

/// The extension-host window that is `window` (none for private ones).
pub(crate) fn window_of(window: &gtk::Window) -> Option<Rc<Inner>> {
    windows().into_iter().find(|w| w.gtk_window().upcast_ref::<gtk::Window>() == window)
}
