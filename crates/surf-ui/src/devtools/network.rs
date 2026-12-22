//! The Network panel: the page's requests as they happen (name, status,
//! type, size, time), and for the selected one its headers and response.
//! Like Chrome it records from when it opens; a navigation starts a new
//! list (keeping the new page's own requests).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use serde_json::{Value, json};
use surf_engine::DevTools;

/// Requests kept; older ones go.
const MAX_REQUESTS: usize = 2000;
/// Largest response body shown as text.
const MAX_BODY: usize = 2 << 20;
/// The longest line shown in one piece: Pango takes minutes to wrap a line
/// of megabytes without a space, and the browser waits for it.
const MAX_LINE: usize = 2000;

/// `text` with its longer lines broken up.
fn broken_up(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / MAX_LINE);
    let mut length = 0;
    for c in text.chars() {
        if c == '\n' {
            length = 0;
        } else if length == MAX_LINE {
            out.push('\n');
            length = 1;
        } else {
            length += 1;
        }
        out.push(c);
    }
    out
}

/// The type menu: label and the protocol's resource types it shows.
const TYPES: [(&str, &[&str]); 10] = [
    ("All", &[]),
    ("Fetch/XHR", &["XHR", "Fetch", "EventSource"]),
    ("Doc", &["Document"]),
    ("CSS", &["Stylesheet"]),
    ("JS", &["Script"]),
    ("Font", &["Font"]),
    ("Img", &["Image"]),
    ("Media", &["Media"]),
    ("WS", &["WebSocket"]),
    (
        "Other",
        &["Other", "Manifest", "Ping", "CSPViolationReport", "Preflight", "SignedExchange", "TextTrack", "Prefetch"],
    ),
];

#[derive(Default)]
struct Request {
    id: String,
    loader: String,
    url: String,
    method: String,
    kind: String,
    status: Option<i64>,
    status_text: String,
    mime: String,
    protocol: String,
    remote: String,
    request_headers: Vec<(String, String)>,
    response_headers: Vec<(String, String)>,
    size: Option<f64>,
    from_cache: bool,
    start: f64,
    end: Option<f64>,
    failed: Option<String>,
}

struct Entry {
    request: Request,
    row: gtk::ListBoxRow,
    status: gtk::Label,
    kind: gtk::Label,
    size: gtk::Label,
    time: gtk::Label,
    name: gtk::Label,
}

pub(crate) struct Network {
    pub root: gtk::Box,
    list: gtk::ListBox,
    session: Rc<DevTools>,
    entries: RefCell<Vec<Entry>>,
    /// requestId → index in `entries` of its latest request (redirects add rows).
    by_id: RefCell<HashMap<String, usize>>,
    search: gtk::SearchEntry,
    types: gtk::DropDown,
    summary: gtk::Label,
    empty: gtk::Box,
    details: gtk::Box,
    headers: gtk::Box,
    body: gtk::Box,
    stack: gtk::Stack,
    selected: RefCell<Option<String>>,
    /// The body shown is the selected request's.
    body_for: Rc<RefCell<Option<String>>>,
    reload: gtk::Button,
    first_start: Cell<f64>,
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn headers(v: Option<&Value>) -> Vec<(String, String)> {
    let mut list: Vec<(String, String)> = v
        .and_then(Value::as_object)
        .map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string())).collect())
        .unwrap_or_default();
    list.sort_by_key(|a| a.0.to_lowercase());
    list
}

/// The last part of the path ("app.js"), or the host for "/".
fn name_of(url: &str) -> String {
    if let Some(rest) = url.strip_prefix("data:") {
        return format!("data:{}", rest.chars().take(30).collect::<String>());
    }
    let Ok(uri) = glib::Uri::parse(url, glib::UriFlags::NONE) else { return url.to_string() };
    let path = uri.path();
    let last = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    let base = if last.is_empty() { uri.host().map(|h| h.to_string()).unwrap_or_default() } else { last.to_string() };
    match uri.query() {
        Some(q) => format!("{base}?{q}"),
        None => base,
    }
}

pub(crate) fn size_text(bytes: f64) -> String {
    if bytes < 1000.0 {
        format!("{bytes:.0} B")
    } else if bytes < 1_000_000.0 {
        format!("{:.1} kB", bytes / 1000.0)
    } else {
        format!("{:.1} MB", bytes / 1_000_000.0)
    }
}

fn time_text(seconds: f64) -> String {
    if seconds < 1.0 { format!("{:.0} ms", seconds * 1000.0) } else { format!("{seconds:.2} s") }
}

fn short_type(kind: &str) -> &str {
    match kind {
        "Document" => "document",
        "Stylesheet" => "stylesheet",
        "Image" => "image",
        "Media" => "media",
        "Font" => "font",
        "Script" => "script",
        "XHR" => "xhr",
        "Fetch" => "fetch",
        "WebSocket" => "websocket",
        "EventSource" => "eventsource",
        "Preflight" => "preflight",
        _ => "other",
    }
}

fn cell(width: i32, xalign: f32) -> gtk::Label {
    gtk::Label::builder()
        .xalign(xalign)
        .width_request(width)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["caption", "numeric"])
        .build()
}

fn columns(
    name: &gtk::Label,
    status: &gtk::Label,
    kind: &gtk::Label,
    size: &gtk::Label,
    time: &gtk::Label,
) -> gtk::Box {
    let row = gtk::Box::builder().spacing(8).margin_start(8).margin_end(8).margin_top(2).margin_bottom(2).build();
    name.set_hexpand(true);
    for l in [name, status, kind, size, time] {
        row.append(l);
    }
    row
}

impl Network {
    pub fn new(session: Rc<DevTools>, reload_page: impl Fn() + 'static) -> Rc<Self> {
        let search = gtk::SearchEntry::builder().placeholder_text("Filter").hexpand(true).build();
        let names: Vec<&str> = TYPES.iter().map(|(l, _)| *l).collect();
        let types = gtk::DropDown::from_strings(&names);
        types.set_tooltip_text(Some("Type"));
        let clear =
            gtk::Button::builder().icon_name("user-trash-symbolic").tooltip_text("Clear").css_classes(["flat"]).build();
        let bar = gtk::Box::builder().spacing(6).margin_start(6).margin_end(6).margin_top(6).margin_bottom(6).build();
        bar.append(&search);
        bar.append(&types);
        bar.append(&clear);

        let heading = |t: &str, w: i32, x: f32| {
            let l = cell(w, x);
            l.set_label(t);
            l.add_css_class("heading");
            l
        };
        let header = columns(
            &heading("Name", 80, 0.0),
            &heading("Status", 46, 1.0),
            &heading("Type", 70, 0.0),
            &heading("Size", 62, 1.0),
            &heading("Time", 56, 1.0),
        );
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Single)
            .css_classes(["devtools-network"])
            .build();
        let reload = gtk::Button::builder().label("Reload Page").halign(gtk::Align::Center).build();
        let empty = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .valign(gtk::Align::Center)
            .vexpand(true)
            .build();
        empty.append(
            &gtk::Label::builder()
                .label("Requests show here as the page makes them.\nReload the page to see all of them.")
                .justify(gtk::Justification::Center)
                .css_classes(["dim-label"])
                .build(),
        );
        empty.append(&reload);
        let overlay = gtk::Overlay::new();
        let scroller =
            gtk::ScrolledWindow::builder().child(&list).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
        overlay.set_child(Some(&scroller));
        overlay.add_overlay(&empty);
        let summary = gtk::Label::builder()
            .xalign(0.0)
            .margin_start(8)
            .margin_top(4)
            .margin_bottom(4)
            .css_classes(["caption", "dim-label"])
            .build();
        let top = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        top.append(&header);
        top.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        top.append(&overlay);
        top.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        top.append(&summary);

        let stack = gtk::Stack::new();
        let headers_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .margin_start(10)
            .margin_end(10)
            .margin_top(8)
            .margin_bottom(8)
            .build();
        stack.add_titled(
            &gtk::ScrolledWindow::builder().child(&headers_box).hscrollbar_policy(gtk::PolicyType::Never).build(),
            Some("headers"),
            "Headers",
        );
        let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).vexpand(true).build();
        stack.add_titled(&body, Some("response"), "Response");
        let switcher = gtk::StackSwitcher::builder()
            .stack(&stack)
            .halign(gtk::Align::Center)
            .margin_top(4)
            .margin_bottom(4)
            .build();
        let close = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text("Close")
            .css_classes(["flat"])
            .build();
        let details_bar =
            gtk::Box::builder().spacing(6).margin_start(6).margin_end(6).margin_top(4).margin_bottom(4).build();
        switcher.set_hexpand(true);
        details_bar.append(&switcher);
        details_bar.append(&close);
        let details = gtk::Box::builder().orientation(gtk::Orientation::Vertical).visible(false).build();
        details.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        details.append(&details_bar);
        details.append(&stack);

        let paned = gtk::Paned::builder()
            .orientation(gtk::Orientation::Vertical)
            .start_child(&top)
            .end_child(&details)
            .resize_start_child(true)
            .shrink_end_child(false)
            .vexpand(true)
            .build();
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        root.append(&bar);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&paned);

        let network = Rc::new(Self {
            root,
            list,
            session,
            entries: RefCell::default(),
            by_id: RefCell::default(),
            search,
            types,
            summary,
            empty,
            details,
            headers: headers_box,
            body,
            stack,
            selected: RefCell::default(),
            body_for: Rc::default(),
            reload,
            first_start: Cell::new(0.0),
        });
        network.reload.connect_clicked(move |_| reload_page());
        let weak = Rc::downgrade(&network);
        clear.connect_clicked(move |_| {
            if let Some(n) = weak.upgrade() {
                n.clear(None);
            }
        });
        let weak = Rc::downgrade(&network);
        network.search.connect_search_changed(move |_| {
            if let Some(n) = weak.upgrade() {
                n.list.invalidate_filter();
                n.update_summary();
            }
        });
        let weak = Rc::downgrade(&network);
        network.types.connect_selected_notify(move |_| {
            if let Some(n) = weak.upgrade() {
                n.list.invalidate_filter();
                n.update_summary();
            }
        });
        let weak = Rc::downgrade(&network);
        network.list.set_filter_func(move |row| weak.upgrade().is_none_or(|n| n.shown(row)));
        let weak = Rc::downgrade(&network);
        network.list.connect_row_selected(move |_, row| {
            let Some(n) = weak.upgrade() else { return };
            let id = row.map(|r| r.widget_name().to_string());
            *n.selected.borrow_mut() = id.clone();
            n.details.set_visible(id.is_some());
            n.show_details();
        });
        let weak = Rc::downgrade(&network);
        close.connect_clicked(move |_| {
            if let Some(n) = weak.upgrade() {
                n.list.unselect_all();
            }
        });
        let weak = Rc::downgrade(&network);
        network.stack.connect_visible_child_name_notify(move |_| {
            if let Some(n) = weak.upgrade() {
                n.show_body();
            }
        });
        // the panel's height split once it has one
        let p = paned.downgrade();
        paned.connect_map(move |_| {
            if let Some(p) = p.upgrade() {
                let h = p.height();
                if h > 0 {
                    p.set_position(h * 55 / 100);
                }
            }
        });
        network
    }

    /// Whether a row passes the search and type filters.
    fn shown(&self, row: &gtk::ListBoxRow) -> bool {
        let entries = self.entries.borrow();
        let Some(e) = entries.iter().find(|e| e.row == *row) else { return true };
        let words = self.search.text().to_lowercase();
        if !words.is_empty() && !e.request.url.to_lowercase().contains(&words) {
            return false;
        }
        let (_, kinds) = TYPES[(self.types.selected() as usize).min(TYPES.len() - 1)];
        kinds.is_empty() || kinds.contains(&e.request.kind.as_str())
    }

    fn update_summary(&self) {
        let entries = self.entries.borrow();
        let shown: Vec<&Entry> = entries.iter().filter(|e| e.row.is_child_visible()).collect();
        let bytes: f64 = shown.iter().filter_map(|e| e.request.size).sum();
        let end = shown.iter().filter_map(|e| e.request.end).fold(0.0f64, f64::max);
        let mut text = format!(
            "{} request{} · {} transferred",
            shown.len(),
            if shown.len() == 1 { "" } else { "s" },
            size_text(bytes)
        );
        if end > 0.0 && self.first_start.get() > 0.0 {
            text.push_str(&format!(" · finished in {}", time_text(end - self.first_start.get())));
        }
        self.summary.set_label(&text);
        self.empty.set_visible(entries.is_empty());
    }

    /// Empties the list; `keep_loader` keeps that navigation's requests.
    pub fn clear(&self, keep_loader: Option<&str>) {
        let mut entries = self.entries.borrow_mut();
        let old = std::mem::take(&mut *entries);
        for e in old {
            if keep_loader.is_some_and(|l| !l.is_empty() && l == e.request.loader) {
                entries.push(e);
            } else {
                self.list.remove(&e.row);
            }
        }
        let mut by_id = self.by_id.borrow_mut();
        by_id.clear();
        for (i, e) in entries.iter().enumerate() {
            by_id.insert(e.request.id.clone(), i);
        }
        self.first_start.set(entries.first().map_or(0.0, |e| e.request.start));
        drop((entries, by_id));
        self.update_summary();
    }

    fn refresh(&self, index: usize) {
        let entries = self.entries.borrow();
        let Some(e) = entries.get(index) else { return };
        let r = &e.request;
        e.name.set_label(&name_of(&r.url));
        e.row.set_tooltip_text(Some(&r.url));
        e.kind.set_label(short_type(&r.kind));
        match (&r.failed, r.status) {
            (Some(error), _) => {
                e.status.set_label("failed");
                e.status.set_tooltip_text(Some(error));
                e.row.add_css_class("error");
            }
            (None, Some(status)) => {
                e.status.set_label(&status.to_string());
                if status >= 400 {
                    e.row.add_css_class("error");
                }
            }
            (None, None) => e.status.set_label("…"),
        }
        e.size.set_label(&match (r.from_cache, r.size) {
            (true, _) => "cache".to_string(),
            (false, Some(s)) => size_text(s),
            _ => String::new(),
        });
        e.time.set_label(&r.end.map(|end| time_text(end - r.start)).unwrap_or_default());
    }

    fn add(&self, request: Request) -> usize {
        let (name, status, kind, size, time) =
            (cell(80, 0.0), cell(46, 1.0), cell(70, 0.0), cell(62, 1.0), cell(56, 1.0));
        name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        let row = gtk::ListBoxRow::builder().child(&columns(&name, &status, &kind, &size, &time)).build();
        row.set_widget_name(&request.id);
        if self.entries.borrow().is_empty() {
            self.first_start.set(request.start);
        }
        self.list.append(&row);
        let mut entries = self.entries.borrow_mut();
        let id = request.id.clone();
        entries.push(Entry { request, row, status, kind, size, time, name });
        let index = entries.len() - 1;
        self.by_id.borrow_mut().insert(id, index);
        drop(entries);
        if self.entries.borrow().len() > MAX_REQUESTS {
            let first = self.entries.borrow_mut().remove(0);
            self.list.remove(&first.row);
            let mut by_id = self.by_id.borrow_mut();
            by_id.clear();
            for (i, e) in self.entries.borrow().iter().enumerate() {
                by_id.insert(e.request.id.clone(), i);
            }
            return index - 1;
        }
        index
    }

    fn with_request(&self, id: &str, f: impl FnOnce(&mut Request)) {
        let Some(index) = self.by_id.borrow().get(id).copied() else { return };
        if let Some(e) = self.entries.borrow_mut().get_mut(index) {
            f(&mut e.request);
        }
        self.refresh(index);
        self.list.invalidate_filter();
        self.update_summary();
        if self.selected.borrow().as_deref() == Some(id) {
            self.show_headers();
        }
    }

    pub fn on_event(&self, method: &str, p: &Value) {
        let id = str_of(p, "requestId").to_string();
        match method {
            "Network.requestWillBeSent" => {
                let request = p.get("request");
                // a redirect: the earlier request ends with its response
                if let Some(redirect) = p.get("redirectResponse") {
                    self.with_request(&id, |r| {
                        r.status = redirect.get("status").and_then(Value::as_i64);
                        r.status_text = str_of(redirect, "statusText").to_string();
                        r.response_headers = headers(redirect.get("headers"));
                        r.end = p.get("timestamp").and_then(Value::as_f64);
                    });
                }
                let r = Request {
                    id: id.clone(),
                    loader: str_of(p, "loaderId").to_string(),
                    url: request.map(|r| str_of(r, "url").to_string()).unwrap_or_default(),
                    method: request.map(|r| str_of(r, "method").to_string()).unwrap_or_default(),
                    kind: str_of(p, "type").to_string(),
                    request_headers: headers(request.and_then(|r| r.get("headers"))),
                    start: p.get("timestamp").and_then(Value::as_f64).unwrap_or(0.0),
                    ..Default::default()
                };
                let index = self.add(r);
                self.refresh(index);
                self.list.invalidate_filter();
                self.update_summary();
            }
            "Network.requestServedFromCache" => self.with_request(&id, |r| r.from_cache = true),
            "Network.responseReceived" => {
                let Some(response) = p.get("response") else { return };
                self.with_request(&id, |r| {
                    r.status = response.get("status").and_then(Value::as_i64);
                    r.status_text = str_of(response, "statusText").to_string();
                    r.mime = str_of(response, "mimeType").to_string();
                    r.protocol = str_of(response, "protocol").to_string();
                    let ip = str_of(response, "remoteIPAddress");
                    r.remote = match response.get("remotePort").and_then(Value::as_i64) {
                        Some(port) if !ip.is_empty() => format!("{ip}:{port}"),
                        _ => ip.to_string(),
                    };
                    r.response_headers = headers(response.get("headers"));
                    if response.get("fromDiskCache").and_then(Value::as_bool).unwrap_or(false) {
                        r.from_cache = true;
                    }
                    if let Some(kind) = p.get("type").and_then(Value::as_str) {
                        r.kind = kind.to_string();
                    }
                });
            }
            "Network.loadingFinished" => self.with_request(&id, |r| {
                r.end = p.get("timestamp").and_then(Value::as_f64);
                r.size = p.get("encodedDataLength").and_then(Value::as_f64);
            }),
            "Network.loadingFailed" => self.with_request(&id, |r| {
                r.end = p.get("timestamp").and_then(Value::as_f64);
                let mut error = str_of(p, "errorText").to_string();
                if let Some(reason) = p.get("blockedReason").and_then(Value::as_str) {
                    error = format!("{error} (blocked: {reason})");
                }
                if p.get("canceled").and_then(Value::as_bool).unwrap_or(false) {
                    error = "canceled".into();
                }
                r.failed = Some(error);
            }),
            "Network.webSocketCreated" => {
                let r = Request {
                    id: id.clone(),
                    url: str_of(p, "url").to_string(),
                    method: "GET".into(),
                    kind: "WebSocket".into(),
                    ..Default::default()
                };
                let index = self.add(r);
                self.refresh(index);
                self.update_summary();
            }
            "Network.webSocketHandshakeResponseReceived" => self.with_request(&id, |r| {
                r.status = p.pointer("/response/status").and_then(Value::as_i64);
                r.response_headers = headers(p.pointer("/response/headers"));
            }),
            _ => {}
        }
    }

    fn selected_index(&self) -> Option<usize> {
        let id = self.selected.borrow().clone()?;
        self.by_id.borrow().get(&id).copied()
    }

    fn show_details(&self) {
        self.show_headers();
        self.body_for.borrow_mut().take();
        self.show_body();
    }

    fn show_headers(&self) {
        while let Some(c) = self.headers.first_child() {
            self.headers.remove(&c);
        }
        let Some(index) = self.selected_index() else { return };
        let entries = self.entries.borrow();
        let r = &entries[index].request;
        let section = |title: &str| {
            self.headers
                .append(&gtk::Label::builder().label(title).xalign(0.0).margin_top(8).css_classes(["heading"]).build());
        };
        let line = |name: &str, value: &str| {
            let row = gtk::Box::builder().spacing(8).build();
            row.append(
                &gtk::Label::builder()
                    .label(name)
                    .xalign(0.0)
                    .yalign(0.0)
                    .width_chars(16)
                    .max_width_chars(16)
                    .wrap(true)
                    .wrap_mode(gtk::pango::WrapMode::WordChar)
                    .css_classes(["dim-label", "caption"])
                    .build(),
            );
            row.append(
                &gtk::Label::builder()
                    .label(value)
                    .xalign(0.0)
                    .hexpand(true)
                    .wrap(true)
                    .wrap_mode(gtk::pango::WrapMode::Char)
                    .selectable(true)
                    .css_classes(["monospace", "caption"])
                    .build(),
            );
            self.headers.append(&row);
        };
        section("General");
        line("Request URL", &r.url);
        line("Request Method", &r.method);
        let status = match (&r.failed, r.status) {
            (Some(e), _) => e.clone(),
            (None, Some(s)) => format!("{s} {}", r.status_text).trim().to_string(),
            _ => "pending".into(),
        };
        line("Status Code", &status);
        if !r.remote.is_empty() {
            line("Remote Address", &r.remote);
        }
        if !r.protocol.is_empty() {
            line("Protocol", &r.protocol);
        }
        if !r.response_headers.is_empty() {
            section("Response Headers");
            for (k, v) in &r.response_headers {
                line(k, v);
            }
        }
        if !r.request_headers.is_empty() {
            section("Request Headers");
            for (k, v) in &r.request_headers {
                line(k, v);
            }
        }
    }

    /// The selected request's body, fetched when the Response page shows.
    fn show_body(&self) {
        if self.stack.visible_child_name().as_deref() != Some("response") {
            return;
        }
        let Some(id) = self.selected.borrow().clone() else { return };
        if self.body_for.borrow().as_deref() == Some(id.as_str()) {
            return;
        }
        *self.body_for.borrow_mut() = Some(id.clone());
        while let Some(c) = self.body.first_child() {
            self.body.remove(&c);
        }
        let mime = self.selected_index().map(|i| self.entries.borrow()[i].request.mime.clone()).unwrap_or_default();
        let body = self.body.clone();
        let wanted = id.clone();
        let selected = Rc::downgrade(&self.body_for);
        self.session.call("Network.getResponseBody", json!({ "requestId": id }), move |r| {
            if selected.upgrade().and_then(|s| s.borrow().clone()).as_deref() != Some(wanted.as_str()) {
                return;
            }
            let message = |text: &str| {
                body.append(&gtk::Label::builder().label(text).vexpand(true).css_classes(["dim-label"]).build());
            };
            let r = match r {
                Ok(r) => r,
                Err(e) => return message(&format!("No response body: {e}")),
            };
            let text = str_of(&r, "body");
            let bytes = if r.get("base64Encoded").and_then(Value::as_bool).unwrap_or(false) {
                glib::base64_decode(text)
            } else {
                text.as_bytes().to_vec()
            };
            if mime.starts_with("image/") {
                match gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)) {
                    Ok(t) => {
                        let picture = gtk::Picture::builder()
                            .paintable(&t)
                            .can_shrink(true)
                            .content_fit(gtk::ContentFit::ScaleDown)
                            .vexpand(true)
                            .build();
                        body.append(&picture);
                        message(&format!("{} × {}", t.width(), t.height()));
                    }
                    Err(_) => message("This image cannot be shown"),
                }
                return;
            }
            if bytes.is_empty() {
                return message("This request has no response body");
            }
            let mut text = String::from_utf8_lossy(&bytes[..bytes.len().min(MAX_BODY)]).into_owned();
            if mime.contains("json")
                && let Ok(v) = serde_json::from_str::<Value>(&text)
                && let Ok(pretty) = serde_json::to_string_pretty(&v)
            {
                text = pretty;
            }
            if bytes.len() > MAX_BODY {
                text.push_str(&format!("\n… ({} more)", size_text((bytes.len() - MAX_BODY) as f64)));
            }
            let view = gtk::TextView::builder()
                .editable(false)
                .monospace(true)
                .wrap_mode(gtk::WrapMode::WordChar)
                .left_margin(8)
                .right_margin(8)
                .top_margin(6)
                .bottom_margin(6)
                .build();
            view.buffer().set_text(&broken_up(&text));
            body.append(&gtk::ScrolledWindow::builder().child(&view).vexpand(true).build());
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_lines_are_broken_up() {
        use super::{MAX_LINE, broken_up};
        assert_eq!(broken_up("one\ntwo\n"), "one\ntwo\n");
        let line = "é".repeat(MAX_LINE);
        assert_eq!(broken_up(&line), line);
        assert_eq!(broken_up(&format!("a\n{line}{line}bc\nd")), format!("a\n{line}\n{line}\nbc\nd"));
    }

    #[test]
    fn names() {
        assert_eq!(super::name_of("https://a.example/js/app.js?v=2"), "app.js?v=2");
        assert_eq!(super::name_of("https://a.example/"), "a.example");
        assert_eq!(super::size_text(1530.0), "1.5 kB");
        assert_eq!(super::short_type("Fetch"), "fetch");
        for kind in [
            "Document",
            "Stylesheet",
            "Image",
            "Media",
            "Font",
            "Script",
            "XHR",
            "WebSocket",
            "EventSource",
            "Preflight",
        ] {
            assert_eq!(super::short_type(kind), kind.to_lowercase());
        }
        assert_eq!(super::short_type("Ping"), "other");
        assert_eq!((super::time_text(0.25), super::time_text(2.0)), ("250 ms".into(), "2.00 s".into()));
    }
}
