//! The browser's windows and tabs for extensions, with SplashOS's CEF
//! (surf_engine::set_host_handler): each window reports its tabs, the
//! one in front, focus and size (`Inner::report_to_extensions`), and this
//! carries out what extensions ask for: open a tab (tabs.create,
//! runtime.openOptionsPage) or a window (windows.create, popup windows too),
//! close, focus, resize them, show an extension's popup (action.openPopup),
//! redraw a toolbar button (badge, icon), move, pin, group and duplicate
//! tabs, reopen closed ones, search, share the screen, change bookmarks. CEF
//! shows private windows only to extensions the user allowed there; Tor
//! windows are not reported at all.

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
    if inner.extension_key().is_empty() {
        return;
    }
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

/// Any open page of the normal session, to ask the engine with.
pub(crate) fn any_browser() -> Option<i32> {
    windows().iter().filter(|w| !w.is_private()).find_map(|w| w.first_view()?.browser_id())
}

/// The window in use: the active one, else the newest (no private one: what
/// is opened here belongs to the normal session; none that is closing, which
/// would take a new tab with it).
fn current_window() -> Option<Rc<Inner>> {
    let all: Vec<_> = windows().into_iter().filter(|w| !w.is_private() && !w.is_closing()).collect();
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
            reply(&m, json!({}));
        }
        "pin_tab" => {
            if let Some((w, page, _)) = int_of(&m, "browser").and_then(|id| find_browser(id as i32)) {
                w.pin_tab(&page, bool_of(&m, "pinned").unwrap_or(true));
            }
        }
        "tab_discarded" => log::info!("tab {} is asleep", int_of(&m, "browser").unwrap_or(0)),
        "duplicate_tab" => {
            let new = int_of(&m, "browser")
                .and_then(|id| find_browser(id as i32))
                .and_then(|(w, page, _)| Some((w.duplicate_tab(&page)?, w)));
            match new {
                Some((view, w)) => reply_when_ready(m, &w, &view),
                None => error(&m, "The tab closed"),
            }
        }
        "move_tabs" => answer(&m, move_tabs(&m)),
        "group_tabs" => answer(&m, group_tabs(&m)),
        "ungroup_tabs" => {
            for (w, page, _) in browsers_of(&m) {
                w.ungroup_tab(&page);
            }
            reply(&m, json!({}));
        }
        "update_group" => {
            let text = |k: &str| m.get(k).and_then(Value::as_str);
            let result = window(str_of(&m, "window"))
                .ok_or_else(|| "No such window".to_owned())
                .and_then(|w| w.update_group(group_of(&m), text("title"), text("color"), bool_of(&m, "collapsed")));
            answer(&m, result);
        }
        "move_group" => {
            let from = window(str_of(&m, "window"));
            let to = if m.get("to").is_some() { window(str_of(&m, "to")) } else { from.clone() };
            let index = int_of(&m, "index").unwrap_or(-1) as i32;
            let result = match (from, to) {
                (Some(from), Some(to)) => from.move_group(group_of(&m), &to, index),
                _ => Err("No such window".to_owned()),
            };
            answer(&m, result);
        }
        "recently_closed" => {
            let max = int_of(&m, "max").unwrap_or(25).max(0) as usize;
            reply(&m, json!({"sessions": Inner::recently_closed(max)}));
        }
        "restore_session" => {
            let id = m.get("id").and_then(Value::as_str);
            match current_window().and_then(|w| w.restore_closed(id)) {
                Some((w, Some(view))) => reply_when_ready(m, &w, &view),
                Some((w, None)) => {
                    // once its tabs are there
                    let views: Vec<WebView> = w.tab_list().into_iter().map(|(_, view)| view).collect();
                    let left = Rc::new(std::cell::Cell::new(views.len()));
                    let m = Rc::new(m);
                    for view in views {
                        let (w, m, left) = (w.clone(), m.clone(), left.clone());
                        view.on_browser_ready(move |_| {
                            left.set(left.get() - 1);
                            if left.get() == 0 {
                                w.report_to_extensions();
                                reply(&m, json!({"window": w.extension_key()}));
                            }
                        });
                    }
                }
                None => error(&m, "There is nothing to restore"),
            }
        }
        "search" => search(m),
        "choose_desktop" => choose_desktop(m),
        "omnibox_suggestions" => crate::omnibox::extension_suggestions(&m),
        // (not from inside Chromium's own change of them)
        "bookmarks_changed" => {
            glib::idle_add_local_once(move || crate::bookmarks::store().replace_from_extensions(&m, false));
        }
        "bookmarks_merge" => crate::bookmarks::store().replace_from_extensions(&m, true),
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

/// Whether a private window can show `url`: the pages of most extensions
/// belong to the normal session.
fn can_be_private(url: &str) -> bool {
    url.strip_prefix("chrome-extension://").is_none_or(|rest| {
        let id = rest.split('/').next().unwrap_or_default();
        crate::extensions::loaded().iter().any(|e| e.id == id && e.manifest.split)
    })
}

fn create_tab(m: Value) {
    let key = str_of(&m, "window");
    // (the one named may be closing: Chromium still has it)
    let target = window(key)
        .filter(|w| !w.is_closing() && (!w.is_private() || can_be_private(str_of(&m, "url"))))
        .or_else(current_window);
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

fn answer(m: &Value, result: Result<(), String>) {
    match result {
        Ok(()) => reply(m, json!({})),
        Err(e) => error(m, &e),
    }
}

fn group_of(m: &Value) -> crate::tab_groups::GroupId {
    int_of(m, "group").unwrap_or(-1) as _
}

/// The tabs a message names ("browsers"), with their windows.
fn browsers_of(m: &Value) -> Vec<(Rc<Inner>, adw::TabPage, WebView)> {
    let ids = m.get("browsers").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_i64);
    ids.filter_map(|id| find_browser(id as i32)).collect()
}

fn move_tabs(m: &Value) -> Result<(), String> {
    let mut index = int_of(m, "index").unwrap_or(-1) as i32;
    let to = match m.get("window") {
        Some(_) => Some(window(str_of(m, "window")).ok_or("No such window")?),
        None => None,
    };
    for (w, page, _) in browsers_of(m) {
        let to = to.clone().unwrap_or_else(|| w.clone());
        w.move_tab_to(&page, &to, index)?;
        if index >= 0 {
            index += 1;
        }
        w.report_to_extensions();
        to.report_to_extensions();
    }
    Ok(())
}

fn group_tabs(m: &Value) -> Result<(), String> {
    let to = window(str_of(m, "window")).ok_or("No such window")?;
    let mut pages = Vec::new();
    for (w, page, _) in browsers_of(m) {
        if !Rc::ptr_eq(&w, &to) {
            w.move_tab_to(&page, &to, -1)?;
        }
        pages.push(page);
    }
    to.group_tabs(&pages, m.get("group").is_some().then(|| group_of(m)))
}

fn search(m: Value) {
    let words = str_of(&m, "text").to_owned();
    if let Some((w, _, view)) = int_of(&m, "browser").and_then(|id| find_browser(id as i32)) {
        view.load_uri(&w.search_address(&words));
        return reply(&m, json!({}));
    }
    let Some(w) = window(str_of(&m, "window")).or_else(current_window) else { return error(&m, "No active browser.") };
    let url = w.search_address(&words);
    match str_of(&m, "where") {
        "tab" => {
            w.add_tab_at(&url, true, -1);
        }
        "window" => {
            let new_window = NEW_WINDOW.with_borrow(Clone::clone);
            if new_window.and_then(|n| n(vec![url])).is_none() {
                return error(&m, "Cannot open a window");
            }
        }
        _ => w.load_here(&url),
    }
    reply(&m, json!({}));
}

/// desktopCapture.chooseDesktopMedia: the user picks the screen (the
/// system's picker follows on Wayland) or one of the tabs.
fn choose_desktop(m: Value) {
    let Some(w) = current_window() else { return error(&m, "No window") };
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let choice: Rc<RefCell<Value>> = Rc::new(RefCell::new(json!({})));
    let mut first: Option<gtk::CheckButton> = None;
    let mut add = |title: &str, icon: Option<gtk::gdk::Texture>, name: &str, value: Value| {
        let check = gtk::CheckButton::builder().valign(gtk::Align::Center).build();
        check.set_group(first.as_ref());
        let c = choice.clone();
        let v = value.clone();
        check.connect_toggled(move |b| {
            if b.is_active() {
                *c.borrow_mut() = v.clone();
            }
        });
        if first.is_none() {
            first = Some(check.clone());
            check.set_active(true);
        }
        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(title))
            .title_lines(1)
            .activatable_widget(&check)
            .build();
        let image = match icon {
            Some(t) => gtk::Image::from_paintable(Some(&t)),
            None => gtk::Image::from_icon_name(name),
        };
        image.set_pixel_size(16);
        row.add_prefix(&image);
        row.add_prefix(&check);
        list.append(&row);
    };
    if bool_of(&m, "screen").unwrap_or(false) {
        add("A screen or window", None, "video-display-symbolic", json!({"screen": true}));
    }
    if bool_of(&m, "tabs").unwrap_or(false) {
        for w in windows().iter().filter(|w| !w.is_private()) {
            for (title, view) in w.tab_list() {
                let Some(id) = view.browser_id() else { continue };
                add(&title, crate::favicons::get(&view.uri()), "web-browser-symbolic", json!({"browser": id}));
            }
        }
    }
    let scroll = gtk::ScrolledWindow::builder()
        .child(&list)
        .propagate_natural_height(true)
        .max_content_height(320)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let dialog = adw::AlertDialog::builder()
        .heading(format!("Share with “{}”?", str_of(&m, "name")))
        .body("It will see what you choose until it stops sharing.")
        .extra_child(&scroll)
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("share", "Share")]);
    dialog.set_response_appearance("share", adw::ResponseAppearance::Suggested);
    dialog.set_close_response("cancel");
    dialog.connect_response(None, move |_, response| {
        let choice = if response == "share" { choice.borrow().clone() } else { json!({}) };
        reply(&m, choice);
    });
    w.gtk_window().present();
    dialog.present(Some(w.gtk_window()));
}

/// Tells an extension what is typed after its keyword (chrome.omnibox).
pub(crate) fn omnibox_event(extension: &str, event: &str, text: &str, id: i32) {
    let browser = current_window().and_then(|w| w.current_view()).and_then(|v| v.browser_id()).unwrap_or(0);
    surf_engine::post_host_message(
        &json!({"type": "omnibox", "extension": extension, "event": event, "text": text, "id": id, "browser": browser}),
    );
}

/// The page in front gets the keyboard back; its address.
pub(crate) fn leave_address_bar() -> String {
    let Some(view) = current_window().and_then(|w| w.current_view()) else { return String::new() };
    view.grab_focus();
    let uri = view.uri();
    if uri == "about:blank" { String::new() } else { uri.to_string() }
}

/// Opens an extension's page from a private window: it belongs to the normal
/// session.
pub(crate) fn open_in_normal_window(url: &str) {
    match current_window() {
        Some(w) => {
            w.add_tab_at(url, true, -1);
            w.gtk_window().present();
        }
        None => {
            if let Some(new_window) = NEW_WINDOW.with_borrow(Clone::clone) {
                new_window(vec![url.to_owned()]);
            }
        }
    }
}

/// Gives extensions the browser's bookmarks, now and after every change.
pub fn share_bookmarks() {
    let store = crate::bookmarks::store();
    let send = || {
        surf_engine::post_host_message(&crate::bookmarks::store().for_extensions());
    };
    store.connect_changed(send);
    send();
}

fn create_window(m: Value) {
    if let Some(id) = int_of(&m, "tab") {
        let moved = find_browser(id as i32).and_then(|(w, page, _)| {
            let new = w.tab_to_new_window(&page)?;
            w.report_to_extensions();
            Some(new)
        });
        let Some(w) = moved else { return error(&m, "Cannot move the tab") };
        if str_of(&m, "kind") == "popup" {
            w.set_popup_mode();
        }
        update_window(&w, &m);
        return reply(&m, json!({"window": w.extension_key()}));
    }
    if bool_of(&m, "private").unwrap_or(false) {
        return error(&m, "Extensions cannot open private windows");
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
