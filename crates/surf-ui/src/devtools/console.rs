//! The Console: the page's `console.*` messages, uncaught errors and the
//! browser's own log entries (failed loads, CSP), and a JavaScript prompt
//! in the page (with `$0`, `$$` and the other console helpers).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use serde_json::{Value, json};
use surf_engine::DevTools;

use super::remote;

/// Messages kept; older ones go.
const MAX_ROWS: usize = 1000;

#[derive(Clone, Copy, PartialEq)]
enum Level {
    Verbose,
    Info,
    Warning,
    Error,
    Input,
    Result,
}

pub(crate) struct Console {
    pub root: gtk::Box,
    list: gtk::ListBox,
    scroller: gtk::ScrolledWindow,
    pub entry: gtk::Entry,
    filter: gtk::SearchEntry,
    session: Rc<DevTools>,
    history: RefCell<Vec<String>>,
    /// Position in the history while stepping through it with Up/Down.
    history_at: Cell<usize>,
    rows: Cell<usize>,
    /// Messages since the panel was last looked at (for its badge).
    pub unseen_errors: Cell<u32>,
    /// Shows a line (from 0) of a script in Sources.
    pub open_source: RefCell<Option<super::OpenSource>>,
    /// The call the page is paused in: what is typed runs there.
    pub frame: RefCell<Option<String>>,
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// "script.js:12" of a URL and 0-based line.
fn source(url: &str, line: Option<i64>) -> String {
    if url.is_empty() {
        return String::new();
    }
    let name = url.trim_end_matches('/').rsplit('/').next().unwrap_or(url);
    let name = if name.is_empty() { url } else { name };
    match line {
        Some(l) => format!("{name}:{}", l + 1),
        None => name.to_string(),
    }
}

impl Console {
    pub fn new(session: Rc<DevTools>) -> Rc<Self> {
        let list =
            gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["devtools-console"]).build();
        let scroller =
            gtk::ScrolledWindow::builder().child(&list).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
        let entry = gtk::Entry::builder()
            .placeholder_text("JavaScript")
            .css_classes(["monospace", "devtools-prompt"])
            .primary_icon_name("go-next-symbolic")
            .build();
        let filter = gtk::SearchEntry::builder().placeholder_text("Filter").hexpand(true).build();
        let clear = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text("Clear Console")
            .css_classes(["flat"])
            .build();
        let bar = gtk::Box::builder().spacing(6).margin_start(6).margin_end(6).margin_top(6).margin_bottom(6).build();
        bar.append(&filter);
        bar.append(&clear);
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        root.append(&bar);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&scroller);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&entry);
        let console = Rc::new(Self {
            root,
            list,
            scroller,
            entry,
            filter,
            session,
            history: RefCell::default(),
            history_at: Cell::new(0),
            rows: Cell::new(0),
            unseen_errors: Cell::new(0),
            open_source: RefCell::default(),
            frame: RefCell::default(),
        });
        let weak = Rc::downgrade(&console);
        clear.connect_clicked(move |_| {
            if let Some(c) = weak.upgrade() {
                c.clear();
                c.session.send("Runtime.discardConsoleEntries", json!({}));
            }
        });
        let weak = Rc::downgrade(&console);
        console.filter.connect_search_changed(move |_| {
            if let Some(c) = weak.upgrade() {
                c.list.invalidate_filter();
            }
        });
        let f = console.filter.clone();
        console.list.set_filter_func(move |row| {
            let words = f.text().to_lowercase();
            words.is_empty() || row.widget_name().to_lowercase().contains(&words)
        });
        let weak = Rc::downgrade(&console);
        console.entry.connect_activate(move |e| {
            if let Some(c) = weak.upgrade() {
                let text = e.text().to_string();
                if !text.trim().is_empty() {
                    e.set_text("");
                    c.evaluate(&text);
                }
            }
        });
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&console);
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(c) = weak.upgrade() else { return glib::Propagation::Proceed };
            match key {
                gdk::Key::Up => c.step_history(true),
                gdk::Key::Down => c.step_history(false),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        console.entry.add_controller(keys);
        console
    }

    fn step_history(&self, back: bool) {
        let history = self.history.borrow();
        if history.is_empty() {
            return;
        }
        let at = self.history_at.get();
        let at = if back { at.saturating_sub(1) } else { (at + 1).min(history.len()) };
        self.history_at.set(at);
        let text = history.get(at).cloned().unwrap_or_default();
        self.entry.set_text(&text);
        self.entry.set_position(-1);
    }

    pub fn clear(&self) {
        self.list.remove_all();
        self.rows.set(0);
        self.unseen_errors.set(0);
    }

    /// Adds a row: an icon for its level, the text, its source (a URL and a
    /// line, from 0), and the objects to open.
    fn add(&self, level: Level, text: &str, from: (&str, Option<i64>), objects: Vec<gtk::Widget>) {
        let at_end = {
            let adj = self.scroller.vadjustment();
            adj.value() + adj.page_size() >= adj.upper() - 8.0
        };
        let row = gtk::Box::builder().spacing(8).margin_start(8).margin_end(8).margin_top(3).margin_bottom(3).build();
        let icon = match level {
            Level::Error => Some("dialog-error-symbolic"),
            Level::Warning => Some("dialog-warning-symbolic"),
            Level::Input => Some("go-next-symbolic"),
            Level::Result => Some("go-previous-symbolic"),
            _ => None,
        };
        let image = gtk::Image::builder().pixel_size(14).valign(gtk::Align::Start).margin_top(2).build();
        if let Some(icon) = icon {
            image.set_icon_name(Some(icon));
        }
        row.append(&image);
        let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).build();
        if !text.is_empty() || objects.is_empty() {
            let label = gtk::Label::builder()
                .label(text)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .selectable(true)
                .css_classes(["monospace"])
                .build();
            body.append(&label);
        }
        for o in objects {
            body.append(&o);
        }
        row.append(&body);
        let source = source(from.0, from.1);
        if !source.is_empty() {
            let label = gtk::Label::builder()
                .label(source)
                .valign(gtk::Align::Start)
                .ellipsize(gtk::pango::EllipsizeMode::Start)
                .max_width_chars(24)
                .css_classes(["dim-label", "caption"])
                .build();
            match (from.1, &*self.open_source.borrow()) {
                (Some(line), Some(open)) => {
                    let button = gtk::Button::builder()
                        .child(&label)
                        .tooltip_text("Show in Sources")
                        .valign(gtk::Align::Start)
                        .css_classes(["flat", "devtools-declaration"])
                        .build();
                    let (open, url) = (open.clone(), from.0.to_string());
                    button.connect_clicked(move |_| open(&url, line.max(0) as u32));
                    row.append(&button);
                }
                _ => row.append(&label),
            }
        }
        let list_row = gtk::ListBoxRow::builder().child(&row).activatable(false).build();
        list_row.set_widget_name(text);
        match level {
            Level::Error => list_row.add_css_class("error-row"),
            Level::Warning => list_row.add_css_class("warning-row"),
            Level::Verbose | Level::Input => list_row.add_css_class("dim-label"),
            _ => {}
        }
        if level == Level::Error {
            self.unseen_errors.set(self.unseen_errors.get() + 1);
        }
        self.list.append(&list_row);
        self.rows.set(self.rows.get() + 1);
        while self.rows.get() > MAX_ROWS {
            if let Some(first) = self.list.row_at_index(0) {
                self.list.remove(&first);
            }
            self.rows.set(self.rows.get() - 1);
        }
        if at_end {
            let adj = self.scroller.vadjustment();
            glib::idle_add_local_once(move || adj.set_value(adj.upper()));
        }
    }

    fn evaluate(self: &Rc<Self>, expression: &str) {
        {
            let mut history = self.history.borrow_mut();
            if history.last().map(String::as_str) != Some(expression) {
                history.push(expression.to_string());
            }
            self.history_at.set(history.len());
        }
        self.add(Level::Input, expression, ("", None), Vec::new());
        let session = self.session.clone();
        let this = Rc::downgrade(self);
        let mut params = json!({
            "expression": expression,
            "objectGroup": "console",
            "includeCommandLineAPI": true,
            "generatePreview": true,
        });
        let method = match &*self.frame.borrow() {
            Some(frame) => {
                params["callFrameId"] = frame.as_str().into();
                "Debugger.evaluateOnCallFrame"
            }
            None => {
                params["userGesture"] = true.into();
                params["replMode"] = true.into();
                "Runtime.evaluate"
            }
        };
        self.session.call(method, params, move |r| {
            let Some(console) = this.upgrade() else { return };
            match r {
                Err(e) => console.add(Level::Error, &e, ("", None), Vec::new()),
                Ok(r) => {
                    if let Some(details) = r.get("exceptionDetails") {
                        let text = details
                            .get("exception")
                            .map(|e| str_of(e, "description").to_string())
                            .filter(|d| !d.is_empty())
                            .unwrap_or_else(|| str_of(details, "text").to_string());
                        console.add(Level::Error, &format!("Uncaught {text}"), ("", None), Vec::new());
                    } else if let Some(result) = r.get("result") {
                        if remote::expandable(result) {
                            let w = remote::widget(&session, None, result, true);
                            console.add(Level::Result, "", ("", None), vec![w]);
                        } else {
                            console.add(Level::Result, &remote::short(result, true), ("", None), Vec::new());
                        }
                    }
                }
            }
        });
    }

    /// The protocol's Runtime and Log events.
    pub fn on_event(self: &Rc<Self>, method: &str, params: &Value) {
        match method {
            "Runtime.consoleAPICalled" => {
                let args = params.get("args").and_then(Value::as_array).cloned().unwrap_or_default();
                let kind = str_of(params, "type");
                if kind == "clear" {
                    self.clear();
                    self.add(Level::Verbose, "Console was cleared", ("", None), Vec::new());
                    return;
                }
                // (console.groupEnd(): nothing to say)
                if kind == "endGroup" {
                    return;
                }
                let level = match kind {
                    "error" | "assert" => Level::Error,
                    "warning" => Level::Warning,
                    "debug" => Level::Verbose,
                    _ => Level::Info,
                };
                let frame = params.pointer("/stackTrace/callFrames/0");
                let src = frame.map_or(("", None), |f| (str_of(f, "url"), f.get("lineNumber").and_then(Value::as_i64)));
                let objects = remote::widgets(&self.session, &args);
                // a format string takes the objects into the text; otherwise
                // objects are shown by their widgets, the rest as text
                let formatted = args.first().is_some_and(|a| a.get("type").and_then(Value::as_str) == Some("string"))
                    && str_of(&args[0], "value").contains('%');
                let mut text = if formatted || objects.is_empty() {
                    remote::message(&args)
                } else {
                    let plain: Vec<Value> = args.iter().filter(|a| !remote::expandable(a)).cloned().collect();
                    remote::message(&plain)
                };
                if kind == "assert" {
                    text = format!("Assertion failed: {text}");
                }
                self.add(level, &text, src, objects);
            }
            "Runtime.exceptionThrown" => {
                let Some(details) = params.get("exceptionDetails") else { return };
                let text = details
                    .get("exception")
                    .map(|e| str_of(e, "description").to_string())
                    .filter(|d| !d.is_empty())
                    .map(|d| format!("Uncaught {d}"))
                    .unwrap_or_else(|| str_of(details, "text").to_string());
                let src = (str_of(details, "url"), details.get("lineNumber").and_then(Value::as_i64));
                self.add(Level::Error, &text, src, Vec::new());
            }
            "Log.entryAdded" => {
                let Some(entry) = params.get("entry") else { return };
                let level = match str_of(entry, "level") {
                    "error" => Level::Error,
                    "warning" => Level::Warning,
                    "verbose" => Level::Verbose,
                    _ => Level::Info,
                };
                let src = (str_of(entry, "url"), entry.get("lineNumber").and_then(Value::as_i64));
                self.add(level, str_of(entry, "text"), src, Vec::new());
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn sources() {
        assert_eq!(super::source("https://a.example/js/app.js", Some(11)), "app.js:12");
        assert_eq!(super::source("https://a.example/", None), "a.example");
        assert_eq!(super::source("", Some(1)), "");
    }

    #[gtk::test]
    fn what_a_page_says() {
        use super::*;
        adw::init().unwrap();
        let console = Console::new(Rc::new(DevTools::without_page()));
        let has = |text: &str| crate::test_widgets::has(&console.list, text);
        for level in ["error", "warning", "verbose", "info"] {
            let entry = json!({"level": level, "text": format!("log {level}"), "url": "https://a.example/x.js", "lineNumber": 1});
            console.on_event("Log.entryAdded", &json!({"entry": entry}));
            assert!(has(&format!("log {level}")));
        }
        console.on_event("Log.entryAdded", &json!({}));
        console.on_event("Runtime.exceptionThrown", &json!({}));
        console.on_event("Runtime.exceptionThrown", &json!({"exceptionDetails": {"text": "Uncaught 5"}}));
        assert!(has("Uncaught 5"));
        console.on_event("Page.other", &json!({}));
        // no page: it says why
        let before = console.rows.get();
        console.step_history(true);
        console.evaluate("1 + 1");
        console.evaluate("1 + 1");
        assert_eq!((console.history.borrow().len(), console.rows.get()), (1, before + 4));
        console.step_history(true);
        assert_eq!(console.entry.text(), "1 + 1");
        // the oldest go
        for n in 0..MAX_ROWS {
            console.add(Level::Info, &format!("row {n}"), ("", None), Vec::new());
        }
        assert_eq!(console.rows.get(), MAX_ROWS);
        assert!(!has("log error"));
        console.on_event("Runtime.consoleAPICalled", &json!({"type": "clear", "args": []}));
        assert!(has("Console was cleared"));
    }
}
