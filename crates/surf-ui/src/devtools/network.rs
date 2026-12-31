//! The Network panel: the page's requests as they happen (name, status,
//! type, size, time), and for the selected one its headers and response.
//! Like Chrome it records from when it opens; a navigation starts a new
//! list (keeping the new page's own requests).

use std::cell::{Cell, Ref, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use serde_json::{Value, json};
use surf_engine::DevTools;

use super::page::{Frame, Page};

/// Requests kept; older ones go.
const MAX_REQUESTS: usize = 2000;
/// Messages kept of a web socket.
const MAX_MESSAGES: usize = 500;
/// Largest response body shown as text.
const MAX_BODY: usize = 2 << 20;
/// The longest line shown in one piece: Pango takes minutes to wrap a line
/// of megabytes without a space, and the browser waits for it.
const MAX_LINE: usize = 2000;

/// `text` with its longer lines broken up.
pub(super) fn broken_up(text: &str) -> String {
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

/// How slow the network is made: a name, the delay (ms), and the bytes a
/// second down and up (-1: as they are).
const SPEEDS: [(&str, f64, f64, f64); 5] = [
    ("No Throttling", 0.0, -1.0, -1.0),
    ("Fast 4G", 60.0, 1_012_500.0, 168_750.0),
    ("Slow 4G", 150.0, 180_000.0, 84_375.0),
    ("3G", 400.0, 50_000.0, 50_000.0),
    ("Offline", 0.0, 0.0, 0.0),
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
    /// What was sent: None when it is to be asked for.
    has_data: bool,
    data: Option<String>,
    /// The protocol's timing of its parts (ms after its start).
    timing: Value,
    /// Whose it is: the page's, or a frame's of another site.
    session: Option<Rc<DevTools>>,
    /// When it was made, by the clock.
    wall: f64,
    /// A web socket's: sent or received, and the text.
    messages: Vec<(bool, String)>,
}

impl Request {
    /// The parts of its time: name and milliseconds.
    fn parts(&self) -> Vec<(&'static str, f64)> {
        let of = |key: &str| self.timing.get(key).and_then(Value::as_f64).filter(|t| *t >= 0.0);
        let between = |from: &str, to: &str| Some(of(to)? - of(from)?);
        let begun = self.timing.get("requestTime").and_then(Value::as_f64);
        let first = ["dnsStart", "connectStart", "sendStart"].into_iter().find_map(of);
        let answered = of("receiveHeadersEnd");
        let download = begun.zip(self.end).zip(answered).map(|((begun, end), at)| (end - begun) * 1000.0 - at);
        let queued = begun.zip(first).map(|(begun, first)| (begun - self.start) * 1000.0 + first);
        let secure = between("sslStart", "sslEnd");
        [
            ("Waiting to Start", queued),
            ("Finding the Server (DNS)", between("dnsStart", "dnsEnd")),
            ("Connecting", between("connectStart", "connectEnd").map(|t| t - secure.unwrap_or(0.0))),
            ("Securing (TLS)", secure),
            ("Sending", between("sendStart", "sendEnd")),
            ("Waiting for the Answer", between("sendEnd", "receiveHeadersEnd")),
            ("Downloading", download),
        ]
        .into_iter()
        .filter_map(|(name, time)| Some((name, time?.max(0.0))))
        .collect()
    }

    /// The request as HTTP archives (HAR) have it; None while it goes on.
    fn har(&self) -> Option<Value> {
        let end = self.end?;
        let pairs = |list: &[(String, String)]| -> Vec<Value> {
            list.iter().map(|(name, value)| json!({ "name": name, "value": value })).collect()
        };
        let header = |list: &[(String, String)], name: &str| {
            list.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map_or(String::new(), |(_, v)| v.clone())
        };
        let parts: HashMap<&str, f64> = self.parts().into_iter().collect();
        let part = |name: &str| parts.get(name).copied().unwrap_or(-1.0);
        let whole = (end - self.start) * 1000.0;
        let (secure, connect) = (part("Securing (TLS)"), part("Connecting"));
        let start = glib::DateTime::from_unix_utc(self.wall as i64);
        let mut request = json!({
            "method": self.method, "url": self.url, "httpVersion": self.protocol, "cookies": [],
            "headers": pairs(&self.request_headers), "queryString": pairs(&query(&self.url)),
            "headersSize": -1, "bodySize": self.data.as_ref().map_or(0, String::len),
        });
        if let Some(data) = &self.data {
            let mime = header(&self.request_headers, "content-type");
            request["postData"] = json!({ "mimeType": mime, "text": data });
        }
        Some(json!({
            "startedDateTime": start.and_then(|d| d.format("%Y-%m-%dT%H:%M:%S")).map_or(String::new(), |d| {
                format!("{d}.{:03}Z", (self.wall.fract() * 1000.0) as u32)
            }),
            "time": whole,
            "request": request,
            "response": {
                "status": self.status.unwrap_or(0), "statusText": self.status_text, "httpVersion": self.protocol,
                "cookies": [], "headers": pairs(&self.response_headers),
                "content": { "size": self.size.unwrap_or(0.0), "mimeType": self.mime },
                "redirectURL": header(&self.response_headers, "location"),
                "headersSize": -1, "bodySize": self.size.unwrap_or(-1.0), "_error": self.failed,
            },
            "cache": {},
            "timings": {
                "blocked": part("Waiting to Start"), "dns": part("Finding the Server (DNS)"),
                "connect": if connect < 0.0 { -1.0 } else { connect + secure.max(0.0) }, "ssl": secure,
                "send": part("Sending").max(0.0),
                // (without its parts: all of it)
                "wait": parts.get("Waiting for the Answer").copied().unwrap_or(whole),
                "receive": part("Downloading").max(0.0),
            },
            "_resourceType": short_type(&self.kind),
        }))
    }

    /// The request as a command for a terminal.
    fn curl(&self) -> String {
        let quoted = |t: &str| format!("'{}'", t.replace('\'', "'\\''"));
        let mut command = format!("curl {}", quoted(&self.url));
        let method = if self.data.is_some() { "POST" } else { "GET" };
        if self.method != method {
            command.push_str(&format!(" -X {}", quoted(&self.method)));
        }
        // (HTTP/2's own, `:path`, are none to give)
        for (name, value) in self.request_headers.iter().filter(|(n, _)| !n.starts_with(':')) {
            command.push_str(&format!(" \\\n  -H {}", quoted(&format!("{name}: {value}"))));
        }
        if let Some(data) = &self.data {
            command.push_str(&format!(" \\\n  --data-raw {}", quoted(data)));
        }
        if self.request_headers.iter().any(|(n, _)| n.eq_ignore_ascii_case("accept-encoding")) {
            command.push_str(" \\\n  --compressed");
        }
        command
    }
}

fn set_cache(session: &DevTools, on: bool) {
    session.send("Network.setCacheDisabled", json!({ "cacheDisabled": !on }));
}

/// Makes the network as slow as one of the `SPEEDS`.
fn set_speed(session: &DevTools, at: u32) {
    let (name, latency, down, up) = SPEEDS[(at as usize).min(SPEEDS.len() - 1)];
    session.send(
        "Network.emulateNetworkConditions",
        json!({ "offline": name == "Offline", "latency": latency, "downloadThroughput": down, "uploadThroughput": up }),
    );
}

/// The names and values after the `?` of a URL.
fn query(url: &str) -> Vec<(String, String)> {
    let query = url.split('#').next().and_then(|u| u.split_once('?')).map_or("", |(_, q)| q);
    let text = |t: &str| {
        let t = t.replace('+', " ");
        glib::Uri::unescape_string(&t, None::<&str>).map_or(t, |t| t.to_string())
    };
    let pairs = query.split('&').filter(|p| !p.is_empty());
    pairs.map(|p| p.split_once('=').unwrap_or((p, ""))).map(|(name, value)| (text(name), text(value))).collect()
}

/// The request a list item stands for.
fn request_in(item: &glib::Object) -> Ref<'_, Request> {
    item.downcast_ref::<glib::BoxedAnyObject>().expect("a request").borrow()
}

/// (the request's id)
type OnFinished = Box<dyn Fn(&str)>;

pub(crate) struct Network {
    pub root: gtk::Box,
    /// The requests, oldest first, and those the filters let through.
    store: gio::ListStore,
    filter: gtk::CustomFilter,
    filtered: gtk::FilterListModel,
    selection: gtk::SingleSelection,
    rows: Rows,
    page: Rc<Page>,
    no_cache: gtk::CheckButton,
    speed: gtk::DropDown,
    /// Hears of each request that is done.
    pub on_finished: RefCell<Vec<OnFinished>>,
    /// requestId → number of its latest request (redirects add rows), and the
    /// number of the first one still in `store`.
    numbers: RefCell<HashMap<String, usize>>,
    first: Cell<usize>,
    summary_due: Cell<bool>,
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
    payload: gtk::Box,
    messages: gtk::ListBox,
    /// The list stays when the page goes to another.
    keep: gtk::CheckButton,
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
pub(super) fn name_of(url: &str) -> String {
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

/// The rows in view.
type Rows = Rc<RefCell<Vec<gtk::ListItem>>>;

/// The rows: made once for each place in view, filled for the request there.
fn row_factory(rows: &Rows) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let (name, status, kind, size, time) =
            (cell(80, 0.0), cell(46, 1.0), cell(70, 0.0), cell(62, 1.0), cell(56, 1.0));
        name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        item.set_child(Some(&columns(&name, &status, &kind, &size, &time)));
    });
    let r = rows.clone();
    factory.connect_bind(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        r.borrow_mut().push(item.clone());
        fill_row(item);
    });
    let r = rows.clone();
    factory.connect_unbind(move |_, item| r.borrow_mut().retain(|i| i.upcast_ref::<glib::Object>() != item));
    factory
}

fn fill_row(item: &gtk::ListItem) {
    let (Some(request), Some(row)) = (item.item(), item.child()) else { return };
    let r = &*request_in(&request);
    let status = match (&r.failed, r.status) {
        (Some(_), _) => "failed".to_string(),
        (None, Some(status)) => status.to_string(),
        (None, None) => "…".to_string(),
    };
    let size = match (r.from_cache, r.size) {
        (true, _) => "cache".to_string(),
        (false, Some(s)) => size_text(s),
        _ => String::new(),
    };
    let time = r.end.map(|end| time_text(end - r.start)).unwrap_or_default();
    let texts = [name_of(&r.url), status, short_type(&r.kind).to_string(), size, time];
    item.set_accessible_label(&r.url);
    let mut label = row.first_child();
    for (i, text) in texts.iter().enumerate() {
        let Some(l) = label.and_downcast::<gtk::Label>() else { return };
        l.set_label(text);
        if i == 1 {
            l.set_tooltip_text(r.failed.as_deref());
        }
        label = l.next_sibling();
    }
    row.set_tooltip_text(Some(&r.url));
    if r.failed.is_some() || r.status.is_some_and(|s| s >= 400) {
        row.add_css_class("error");
    } else {
        row.remove_css_class("error");
    }
}

fn section(title: &str) -> gtk::Label {
    gtk::Label::builder().label(title).xalign(0.0).margin_top(8).css_classes(["heading"]).build()
}

/// A name and its value, beside each other.
fn line(name: &str, value: &str) -> gtk::Box {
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
    row
}

impl Network {
    pub fn new(page: Rc<Page>, reload_page: impl Fn() + 'static) -> Rc<Self> {
        let search = gtk::SearchEntry::builder().placeholder_text("Filter").hexpand(true).build();
        let names: Vec<&str> = TYPES.iter().map(|(l, _)| *l).collect();
        let types = gtk::DropDown::from_strings(&names);
        types.set_tooltip_text(Some("Type"));
        let clear =
            gtk::Button::builder().icon_name("user-trash-symbolic").tooltip_text("Clear").css_classes(["flat"]).build();
        let bar = gtk::Box::builder().spacing(6).margin_start(6).margin_end(6).margin_top(6).margin_bottom(6).build();
        // what changes how the page asks: in a menu, the bar is narrow
        let keep = gtk::CheckButton::with_label("Preserve Log");
        let no_cache = gtk::CheckButton::with_label("Disable Cache");
        let speeds: Vec<&str> = SPEEDS.iter().map(|(name, ..)| *name).collect();
        let speed = gtk::DropDown::from_strings(&speeds);
        super::name(&speed, "Network Speed");
        let options_box = crate::ui::popover_content(-1);
        options_box.append(&keep);
        options_box.append(&no_cache);
        options_box.append(&speed);
        let options = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text("Network Options")
            .css_classes(["flat"])
            .popover(&gtk::Popover::builder().child(&options_box).build())
            .build();
        super::name(&options, "Network Options");
        let pages = page.clone();
        no_cache.connect_toggled(move |b| {
            pages.all().iter().for_each(|s| set_cache(s, !b.is_active()));
        });
        let (pages, o) = (page.clone(), options.downgrade());
        speed.connect_selected_notify(move |d| {
            pages.all().iter().for_each(|s| set_speed(s, d.selected()));
            // (seen without opening it: a slow page is easily forgotten)
            if let Some(o) = o.upgrade() {
                if d.selected() == 0 { o.remove_css_class("warning") } else { o.add_css_class("warning") }
            }
        });
        let save = gtk::Button::builder().label("Save as HAR…").build();
        options_box.append(&save);
        bar.append(&search);
        bar.append(&types);
        bar.append(&clear);
        bar.append(&options);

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
        // (only the rows in view are made: a page easily asks for hundreds
        // of things, and all of Surf waited for their widgets)
        let rows = Rows::default();
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let filter = gtk::CustomFilter::new(|_| true);
        let filtered = gtk::FilterListModel::new(Some(store.clone()), Some(filter.clone()));
        let selection = gtk::SingleSelection::builder()
            .model(&filtered)
            .autoselect(false)
            .can_unselect(true)
            .selected(gtk::INVALID_LIST_POSITION)
            .build();
        let list = gtk::ListView::builder()
            .model(&selection)
            .factory(&row_factory(&rows))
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
        let payload = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .margin_start(10)
            .margin_end(10)
            .margin_top(8)
            .margin_bottom(8)
            .build();
        stack.add_titled(
            &gtk::ScrolledWindow::builder().child(&payload).hscrollbar_policy(gtk::PolicyType::Never).build(),
            Some("payload"),
            "Payload",
        );
        let messages = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).build();
        stack.add_titled(
            &gtk::ScrolledWindow::builder().child(&messages).hscrollbar_policy(gtk::PolicyType::Never).build(),
            Some("messages"),
            "Messages",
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
        let switcher = super::row(&switcher);
        switcher.set_hexpand(true);
        let copy = crate::ui::icon_button("edit-copy-symbolic", "Copy as cURL");
        copy.add_css_class("flat");
        details_bar.append(&copy);
        details_bar.append(&switcher);
        details_bar.append(&close);
        let details = gtk::Box::builder().orientation(gtk::Orientation::Vertical).visible(false).build();
        details.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        details.append(&details_bar);
        details.append(&stack);

        let paned = gtk::Paned::builder()
            .orientation(gtk::Orientation::Vertical)
            .start_child(&super::row(&top))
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
            store,
            filter,
            filtered,
            selection,
            rows,
            page,
            no_cache,
            speed,
            on_finished: RefCell::default(),
            numbers: RefCell::default(),
            first: Cell::new(0),
            summary_due: Cell::new(false),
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
            payload,
            messages,
            keep,
        });
        let weak = Rc::downgrade(&network);
        copy.connect_clicked(move |b| {
            let Some(n) = weak.upgrade() else { return };
            let Some(item) = n.selected_request() else { return };
            let (has_data, id) = {
                let r = request_in(&item);
                (r.has_data && r.data.is_none(), r.id.clone())
            };
            let b = b.clone();
            let copy = move || b.clipboard().set_text(&request_in(&item).curl());
            if has_data { n.load_data(&id, copy) } else { copy() }
        });
        let weak = Rc::downgrade(&network);
        save.connect_clicked(move |b| {
            if let Some(n) = weak.upgrade() {
                if let Some(popover) = b.ancestor(gtk::Popover::static_type()).and_downcast::<gtk::Popover>() {
                    popover.popdown();
                }
                n.save_har();
            }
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
                n.filter.changed(gtk::FilterChange::Different);
                n.update_summary();
            }
        });
        let weak = Rc::downgrade(&network);
        network.types.connect_selected_notify(move |_| {
            if let Some(n) = weak.upgrade() {
                n.filter.changed(gtk::FilterChange::Different);
                n.update_summary();
            }
        });
        let weak = Rc::downgrade(&network);
        network.filter.set_filter_func(move |item| weak.upgrade().is_none_or(|n| n.shown(&request_in(item))));
        let weak = Rc::downgrade(&network);
        network.selection.connect_selected_item_notify(move |selection| {
            let Some(n) = weak.upgrade() else { return };
            let id = selection.selected_item().map(|item| request_in(&item).id.clone());
            *n.selected.borrow_mut() = id.clone();
            n.details.set_visible(id.is_some());
            n.show_details();
        });
        let weak = Rc::downgrade(&network);
        close.connect_clicked(move |_| {
            if let Some(n) = weak.upgrade() {
                n.selection.set_selected(gtk::INVALID_LIST_POSITION);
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

    /// A frame or worker that came: as slow as the page.
    pub fn attached(&self, frame: &Frame) {
        if self.no_cache.is_active() {
            set_cache(&frame.session, false);
        }
        if self.speed.selected() != 0 {
            set_speed(&frame.session, self.speed.selected());
        }
    }

    /// The requests, in the format other tools read.
    pub fn har(&self) -> Value {
        let entries: Vec<Value> =
            self.store.iter::<glib::Object>().flatten().filter_map(|i| request_in(&i).har()).collect();
        json!({ "log": {
            "version": "1.2",
            "creator": { "name": "Surf", "version": env!("CARGO_PKG_VERSION") },
            "pages": [],
            "entries": entries,
        } })
    }

    /// One of the requests in that format.
    pub fn har_entry(&self, id: &str) -> Option<Value> {
        request_in(&self.request(self.index_of(id)?)?).har()
    }

    /// Asks for what a request was answered: its text, or data in base64.
    pub fn content(&self, id: &str, done: impl FnOnce(Result<Value, String>) + 'static) {
        self.session_of(id).call("Network.getResponseBody", json!({ "requestId": id }), done);
    }

    fn session_of(&self, id: &str) -> Rc<DevTools> {
        let item = self.index_of(id).and_then(|i| self.request(i));
        item.and_then(|i| request_in(&i).session.clone()).unwrap_or_else(|| self.page.session.clone())
    }

    fn save_har(&self) {
        let text = serde_json::to_vec_pretty(&self.har()).unwrap_or_default();
        super::save_file(&self.root, "requests.har", text);
    }

    /// Whether a request passes the search and type filters.
    fn shown(&self, r: &Request) -> bool {
        let words = self.search.text().to_lowercase();
        if !words.is_empty() && !r.url.to_lowercase().contains(&words) {
            return false;
        }
        let (_, kinds) = TYPES[(self.types.selected() as usize).min(TYPES.len() - 1)];
        kinds.is_empty() || kinds.contains(&r.kind.as_str())
    }

    /// The line at the bottom, a moment from now: once for all that comes
    /// until then.
    fn update_summary(self: &Rc<Self>) {
        self.empty.set_visible(self.store.n_items() == 0);
        if self.summary_due.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(100), move || {
            if let Some(n) = weak.upgrade() {
                n.summary_due.set(false);
                n.show_summary();
            }
        });
    }

    fn show_summary(&self) {
        let count = self.filtered.n_items();
        let (mut bytes, mut end) = (0.0, 0.0f64);
        for item in self.filtered.iter::<glib::Object>().flatten() {
            let r = request_in(&item);
            bytes += r.size.unwrap_or_default();
            end = end.max(r.end.unwrap_or_default());
        }
        let mut text =
            format!("{count} request{} · {} transferred", if count == 1 { "" } else { "s" }, size_text(bytes));
        let start = self.request(0).map_or(0.0, |item| request_in(&item).start);
        if end > 0.0 && start > 0.0 {
            text.push_str(&format!(" · finished in {}", time_text(end - start)));
        }
        self.summary.set_label(&text);
    }

    /// Another page: its own list, unless the log is preserved.
    pub fn navigated(self: &Rc<Self>, loader: &str) {
        if !self.keep.is_active() {
            self.clear(Some(loader));
        }
    }

    /// Empties the list; `keep_loader` keeps that navigation's requests.
    pub fn clear(self: &Rc<Self>, keep_loader: Option<&str>) {
        let kept: Vec<glib::Object> = self
            .store
            .iter::<glib::Object>()
            .flatten()
            .filter(|item| keep_loader.is_some_and(|l| !l.is_empty() && l == request_in(item).loader))
            .collect();
        self.first.set(0);
        let numbers = kept.iter().enumerate().map(|(i, item)| (request_in(item).id.clone(), i)).collect();
        self.numbers.replace(numbers);
        self.store.splice(0, self.store.n_items(), &kept);
        self.update_summary();
    }

    fn request(&self, index: usize) -> Option<glib::Object> {
        self.store.item(index as u32)
    }

    fn index_of(&self, id: &str) -> Option<usize> {
        self.numbers.borrow().get(id)?.checked_sub(self.first.get())
    }

    fn add(self: &Rc<Self>, request: Request) {
        let number = self.first.get() + self.store.n_items() as usize;
        self.numbers.borrow_mut().insert(request.id.clone(), number);
        self.store.append(&glib::BoxedAnyObject::new(request));
        if self.store.n_items() as usize > MAX_REQUESTS {
            let oldest = self.request(0).map(|item| request_in(&item).id.clone()).unwrap_or_default();
            // (a redirect has its request's id: the newest has the number)
            if self.index_of(&oldest) == Some(0) {
                self.numbers.borrow_mut().remove(&oldest);
            }
            self.first.set(self.first.get() + 1);
            self.store.remove(0);
        }
        self.update_summary();
    }

    fn with_request(self: &Rc<Self>, id: &str, f: impl FnOnce(&mut Request)) {
        let Some((index, item)) = self.index_of(id).and_then(|i| Some((i, self.request(i)?))) else { return };
        if let Some(item) = item.downcast_ref::<glib::BoxedAnyObject>() {
            f(&mut item.borrow_mut::<Request>());
        }
        // filtered by what it is now, and its row filled again (GTK does not
        // for an item it has already)
        self.store.items_changed(index as u32, 1, 1);
        let row = self.rows.borrow().iter().find(|row| row.item().as_ref() == Some(&item)).cloned();
        if let Some(row) = row {
            fill_row(&row);
        }
        self.update_summary();
        if self.selected.borrow().as_deref() == Some(id) {
            self.show_headers();
        }
    }

    pub fn on_event(self: &Rc<Self>, from: &Rc<DevTools>, method: &str, p: &Value) {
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
                    session: Some(from.clone()),
                    wall: p.get("wallTime").and_then(Value::as_f64).unwrap_or(0.0),
                    has_data: request.and_then(|r| r.get("hasPostData")).and_then(Value::as_bool).unwrap_or(false),
                    data: request.and_then(|r| r.get("postData")?.as_str()).map(str::to_string),
                    ..Default::default()
                };
                self.add(r);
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
                    r.timing = response.get("timing").cloned().unwrap_or_default();
                    if response.get("fromDiskCache").and_then(Value::as_bool).unwrap_or(false) {
                        r.from_cache = true;
                    }
                    if let Some(kind) = p.get("type").and_then(Value::as_str) {
                        r.kind = kind.to_string();
                    }
                });
            }
            "Network.loadingFinished" => {
                self.with_request(&id, |r| {
                    r.end = p.get("timestamp").and_then(Value::as_f64);
                    r.size = p.get("encodedDataLength").and_then(Value::as_f64);
                });
                self.on_finished.borrow().iter().for_each(|f| f(&id));
            }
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
                self.add(r);
            }
            "Network.webSocketFrameSent" | "Network.webSocketFrameReceived" => {
                let Some(frame) = p.get("response") else { return };
                // (1: text)
                let text = if frame.get("opcode").and_then(Value::as_i64) == Some(1) {
                    str_of(frame, "payloadData").to_string()
                } else {
                    format!("({} of data)", size_text(str_of(frame, "payloadData").len() as f64 * 0.75))
                };
                let sent = method.ends_with("Sent");
                // (nothing in its row changes: a socket may say much)
                let Some(item) = self.index_of(&id).and_then(|i| self.request(i)) else { return };
                if let Some(item) = item.downcast_ref::<glib::BoxedAnyObject>() {
                    let messages = &mut item.borrow_mut::<Request>().messages;
                    messages.push((sent, text.clone()));
                    if messages.len() > MAX_MESSAGES {
                        messages.remove(0);
                    }
                }
                if self.selected.borrow().as_deref() == Some(id.as_str()) {
                    self.add_message(sent, &text);
                }
            }
            "Network.webSocketClosed" => self.with_request(&id, |r| {
                r.end = p.get("timestamp").and_then(Value::as_f64);
            }),
            "Network.webSocketHandshakeResponseReceived" => self.with_request(&id, |r| {
                r.status = p.pointer("/response/status").and_then(Value::as_i64);
                r.response_headers = headers(p.pointer("/response/headers"));
            }),
            _ => {}
        }
    }

    fn selected_request(&self) -> Option<glib::Object> {
        self.request(self.index_of(self.selected.borrow().as_deref()?)?)
    }

    fn show_details(self: &Rc<Self>) {
        self.show_headers();
        self.show_payload();
        self.messages.remove_all();
        let page = |child: &gtk::Widget| child.parent().and_then(|c| c.parent()).map(|c| self.stack.page(&c));
        if let Some(item) = self.selected_request() {
            let r = request_in(&item);
            let socket = r.kind == "WebSocket";
            r.messages.iter().for_each(|(sent, text)| self.add_message(*sent, text));
            if let Some(p) = page(self.messages.upcast_ref()) {
                p.set_visible(socket);
            }
            if let Some(p) = page(self.payload.upcast_ref()) {
                p.set_visible(r.has_data || r.data.is_some() || r.url.contains('?') && !r.url.starts_with("data:"));
            }
            self.stack.page(&self.body).set_visible(!socket);
        }
        self.body_for.borrow_mut().take();
        self.show_body();
    }

    fn add_message(&self, sent: bool, text: &str) {
        let row = gtk::Box::builder().spacing(8).margin_start(8).margin_end(8).margin_top(3).margin_bottom(3).build();
        let icon = gtk::Image::from_icon_name(if sent { "go-up-symbolic" } else { "go-down-symbolic" });
        icon.set_tooltip_text(Some(if sent { "Sent" } else { "Received" }));
        icon.set_valign(gtk::Align::Start);
        row.append(&icon);
        let cut: String = text.chars().take(4000).collect();
        let more = if cut.len() < text.len() { "…" } else { "" };
        let label = gtk::Label::builder().label(format!("{cut}{more}")).xalign(0.0).wrap(true).selectable(true);
        row.append(&label.wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["monospace", "caption"]).build());
        self.messages.append(&gtk::ListBoxRow::builder().child(&row).activatable(false).build());
        if let Some(first) = self.messages.row_at_index(MAX_MESSAGES as i32).and(self.messages.row_at_index(0)) {
            self.messages.remove(&first);
        }
    }

    /// Asks for what a request sent, too much to come along with it.
    fn load_data(self: &Rc<Self>, id: &str, done: impl FnOnce() + 'static) {
        let (weak, wanted) = (Rc::downgrade(self), id.to_string());
        self.session_of(id).call("Network.getRequestPostData", json!({ "requestId": id }), move |r| {
            let Some(n) = weak.upgrade() else { return };
            let data = r.map_or_else(|e| format!("({e})"), |r| str_of(&r, "postData").to_string());
            let item = n.index_of(&wanted).and_then(|i| n.request(i));
            if let Some(item) = item.and_downcast_ref::<glib::BoxedAnyObject>() {
                item.borrow_mut::<Request>().data = Some(data);
            }
            done();
        });
    }

    /// What the selected request sent: in its address, and in its body.
    fn show_payload(self: &Rc<Self>) {
        while let Some(c) = self.payload.first_child() {
            self.payload.remove(&c);
        }
        let Some(item) = self.selected_request() else { return };
        let r = request_in(&item);
        let parameters = query(&r.url);
        if !parameters.is_empty() {
            self.payload.append(&section("Query Parameters"));
            parameters.iter().for_each(|(name, value)| self.payload.append(&line(name, value)));
        }
        if r.has_data && r.data.is_none() {
            let (weak, id) = (Rc::downgrade(self), r.id.clone());
            return self.load_data(&r.id, move || {
                if let Some(n) = weak.upgrade().filter(|n| n.selected.borrow().as_deref() == Some(id.as_str())) {
                    n.show_payload();
                }
            });
        }
        let Some(data) = &r.data else { return };
        self.payload.append(&section("Request Body"));
        let json = serde_json::from_str::<Value>(data).ok().filter(|v| v.is_object() || v.is_array());
        let text = json.and_then(|v| serde_json::to_string_pretty(&v).ok()).unwrap_or_else(|| data.clone());
        let mut cut: String = text.chars().take(MAX_BODY / 4).collect();
        if cut.len() < text.len() {
            cut.push('…');
        }
        let view = super::text_view(&cut);
        view.set_left_margin(0);
        self.payload.append(&view);
    }

    fn show_headers(&self) {
        while let Some(c) = self.headers.first_child() {
            self.headers.remove(&c);
        }
        let Some(item) = self.selected_request() else { return };
        let r = request_in(&item);
        let section = |title: &str| self.headers.append(&section(title));
        let line = |name: &str, value: &str| self.headers.append(&line(name, value));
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
        let parts = r.parts();
        if !parts.is_empty() {
            section("Timing");
            for (name, ms) in parts {
                line(name, &time_text(ms / 1000.0));
            }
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
        let mime = self.selected_request().map(|item| request_in(&item).mime.clone()).unwrap_or_default();
        let body = self.body.clone();
        let wanted = id.clone();
        let selected = Rc::downgrade(&self.body_for);
        self.content(&id, move |r| {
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
            let view = super::text_view(&text);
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
    fn as_an_archive() {
        use super::*;
        let mut r =
            Request { url: "https://a.example/?q=1".into(), method: "POST".into(), start: 2.0, ..Default::default() };
        assert!(r.har().is_none());
        r.end = Some(2.5);
        r.data = Some("x".into());
        r.wall = 0.25;
        r.response_headers = vec![("Location".into(), "/b".into())];
        let h = r.har().unwrap();
        assert_eq!(h["startedDateTime"], "1970-01-01T00:00:00.250Z");
        assert_eq!(
            (&h["time"], &h["timings"]["wait"], &h["timings"]["dns"]),
            (&json!(500.0), &json!(500.0), &json!(-1.0))
        );
        assert_eq!(h["request"]["queryString"], json!([{"name": "q", "value": "1"}]));
        assert_eq!((&h["request"]["postData"]["text"], &h["response"]["redirectURL"]), (&json!("x"), &json!("/b")));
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

    #[test]
    fn a_command_for_a_terminal() {
        use super::*;
        let mut r = Request { url: "https://a.example/?a=1".into(), method: "GET".into(), ..Default::default() };
        assert_eq!(r.curl(), "curl 'https://a.example/?a=1'");
        r.method = "PUT".into();
        r.request_headers = vec![(":path".into(), "/".into()), ("X-It".into(), "it's".into())];
        r.data = Some("{}".into());
        let expected = r#"curl 'https://a.example/?a=1' -X 'PUT' \
  -H 'X-It: it'\''s' \
  --data-raw '{}'"#;
        assert_eq!(r.curl(), expected);
    }

    #[test]
    fn what_an_address_asks() {
        use super::query;
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(
            query("https://a.example/?a=b+c&d=%C3%A9&e#?f=g"),
            [pair("a", "b c"), pair("d", "é"), pair("e", "")]
        );
        assert_eq!(query("https://a.example/x%"), []);
        assert_eq!(query("https://a.example/?a=50%"), [pair("a", "50%")]);
    }

    #[test]
    fn parts_of_a_requests_time() {
        use super::*;
        let timing = json!({"requestTime": 10.5, "dnsStart": 1, "dnsEnd": 3, "connectStart": 3, "connectEnd": 10, "sslStart": 5,
                            "sslEnd": 10, "sendStart": 10, "sendEnd": 11, "receiveHeadersEnd": 100, "proxyStart": -1});
        let r = Request { start: 10.0, end: Some(10.75), timing, ..Default::default() };
        let times: Vec<f64> = r.parts().iter().map(|p| p.1).collect();
        assert_eq!(times, [501.0, 2.0, 2.0, 5.0, 1.0, 89.0, 150.0]);
        assert!(Request::default().parts().is_empty());
    }

    #[gtk::test]
    fn every_kind_of_request() {
        use super::*;
        adw::init().unwrap();
        let network = Network::new(Page::new(DevTools::without_page()), || {});
        let send = |id: &str, kind: &str| {
            let request = json!({"url": format!("https://a.example/{id}"), "method": "GET"});
            let p = json!({"requestId": id, "type": kind, "timestamp": 1.0, "request": request});
            network.on_event(&network.page.session, "Network.requestWillBeSent", &p);
        };
        send("cached", "Script");
        send("blocked", "Image");
        network.on_event(&network.page.session, "Network.requestServedFromCache", &json!({"requestId": "cached"}));
        let failed = json!({"requestId": "blocked", "timestamp": 2.0, "errorText": "net::ERR", "blockedReason": "csp"});
        network.on_event(&network.page.session, "Network.loadingFailed", &failed);
        network.on_event(
            &network.page.session,
            "Network.webSocketCreated",
            &json!({"requestId": "ws", "url": "wss://a.example/ws"}),
        );
        let answer = json!({"requestId": "ws", "response": {"status": 101, "headers": {"Upgrade": "websocket"}}});
        network.on_event(&network.page.session, "Network.webSocketHandshakeResponseReceived", &answer);
        network.on_event(&network.page.session, "Network.loadingFinished", &json!({"requestId": "nobody"}));
        network.on_event(&network.page.session, "Network.other", &json!({}));
        let get = |i: usize, f: &dyn Fn(&Request)| f(&request_in(&network.request(i).unwrap()));
        get(0, &|r| assert!(r.from_cache));
        get(1, &|r| assert_eq!(r.failed.as_deref(), Some("net::ERR (blocked: csp)")));
        get(2, &|r| assert_eq!((r.status, r.response_headers.len()), (Some(101), 1)));
        // one picked: what it is, and no body without a page
        let has = |text: &str| crate::test_widgets::has(&network.headers, text);
        network.selection.set_selected(1);
        assert!(has("blocked: csp"));
        network.stack.set_visible_child_name("response");
        assert!(crate::test_widgets::has(&network.body, "No response body"));
        network.selection.set_selected(0);
        assert!(has("pending"));
        network.on_event(
            &network.page.session,
            "Network.responseReceived",
            &json!({"requestId": "cached", "response": {"status": 304}}),
        );
        assert!(has("304"));
        // a web socket's messages, and what a request sent
        let frame =
            |text: &str, opcode: i64| json!({"requestId": "ws", "response": {"opcode": opcode, "payloadData": text}});
        network.on_event(&network.page.session, "Network.webSocketFrameSent", &frame("hello", 1));
        network.selection.set_selected(2);
        network.on_event(&network.page.session, "Network.webSocketFrameReceived", &frame("AAAA", 2));
        assert_eq!(crate::test_widgets::texts(&network.messages), ["hello", "(3 B of data)"]);
        let request =
            json!({"url": "https://a.example/?q=1", "method": "POST", "hasPostData": true, "postData": "{\"a\":1}"});
        network.on_event(
            &network.page.session,
            "Network.requestWillBeSent",
            &json!({"requestId": "sent", "type": "Fetch", "request": request}),
        );
        network.selection.set_selected(3);
        assert_eq!(crate::test_widgets::texts(&network.payload), ["Query Parameters", "q", "1", "Request Body"]);
        network.keep.set_active(true);
        let before = network.store.n_items();
        network.navigated("other");
        assert_eq!(network.store.n_items(), before);
        network.selection.set_selected(0);
        // of one type only
        let all = network.selection.n_items();
        network.types.set_selected(1);
        assert!(network.selection.n_items() < all);
        network.selection.set_selected(gtk::INVALID_LIST_POSITION);
        assert!(!network.details.is_visible());
    }
}
