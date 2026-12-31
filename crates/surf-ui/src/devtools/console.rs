//! The Console: the page's `console.*` messages, uncaught errors and the
//! browser's own log entries (failed loads, CSP), and a JavaScript prompt
//! in the page (with `$0`, `$$` and the other console helpers).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use serde_json::{Value, json};
use surf_engine::DevTools;

use super::console_selection::Selection;
use super::page::Page;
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
    page: Rc<Page>,
    /// Where what is typed runs: the page, a frame, an extension's scripts
    /// (by what tells them from others; none: the page).
    places: gtk::DropDown,
    place_names: gtk::StringList,
    place_ids: RefCell<Vec<String>>,
    history: RefCell<Vec<String>>,
    /// Position in the history while stepping through it with Up/Down.
    history_at: Cell<usize>,
    rows: Cell<usize>,
    /// Messages since the panel was last looked at (for its badge).
    pub unseen_errors: Cell<u32>,
    /// Shows a line (from 0) of a script in Sources.
    pub open_source: RefCell<Option<super::OpenSource>>,
    /// The call the page is paused in: what is typed runs there.
    pub frame: RefCell<Option<(Rc<DevTools>, String)>>,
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

/// A script's URL, line and column (from 0).
type From<'a> = (&'a str, Option<i64>, i64);

const NOWHERE: From<'static> = ("", None, 0);

fn place_of(v: &Value) -> From<'_> {
    let of = |key: &str| v.get(key).and_then(Value::as_i64);
    (str_of(v, "url"), of("lineNumber"), of("columnNumber").unwrap_or(0))
}

impl Console {
    pub fn new(page: Rc<Page>) -> Rc<Self> {
        let list = gtk::ListBox::builder().css_classes(["devtools-console"]).build();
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
        let place_names = gtk::StringList::new(&[]);
        let places = gtk::DropDown::builder()
            .model(&place_names)
            .factory(&super::sources::file_factory())
            .width_request(110)
            .visible(false)
            .build();
        super::name(&places, "Where Code Runs");
        bar.append(&places);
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
            page,
            places,
            place_names,
            place_ids: RefCell::default(),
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
                c.discard();
            }
        });
        let weak = Rc::downgrade(&console);
        let selection = Selection::new(&console.root, &console.list, &console.scroller, move || {
            if let Some(c) = weak.upgrade() {
                c.discard();
            }
        });
        // (as long as the list is there)
        let selection = Cell::new(Some(selection));
        console.list.connect_destroy(move |_| drop(selection.take()));
        // at its end the list stays there when more comes (its height changes
        // later than its rows do)
        let adj = console.scroller.vadjustment();
        let follows = Rc::new(Cell::new(true));
        let f = follows.clone();
        adj.connect_value_changed(move |a| f.set(a.value() + a.page_size() >= a.upper() - 8.0));
        adj.connect_changed(move |a| {
            if follows.get() {
                // (now it is being laid out, and would not move)
                let a = a.clone();
                glib::idle_add_local_once(move || a.set_value(a.upper()));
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

    /// Empties it, and the browser's own list of messages.
    fn discard(&self) {
        self.clear();
        self.page.all().iter().for_each(|s| s.send("Runtime.discardConsoleEntries", json!({})));
    }

    pub fn clear(&self) {
        self.list.remove_all();
        self.rows.set(0);
        self.unseen_errors.set(0);
    }

    /// Adds a row: an icon for its level, the text, its source (a URL and a
    /// line, from 0), and the objects to open.
    fn add(&self, level: Level, text: &str, from: From, objects: Vec<gtk::Widget>) {
        let row = gtk::Box::builder().spacing(6).margin_start(6).margin_end(6).margin_top(3).margin_bottom(3).build();
        let icon = match level {
            Level::Error => Some("dialog-error-symbolic"),
            Level::Warning => Some("dialog-warning-symbolic"),
            Level::Input => Some("go-next-symbolic"),
            Level::Result => Some("go-previous-symbolic"),
            _ => None,
        };
        let image = gtk::Image::builder().pixel_size(16).valign(gtk::Align::Start).build();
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
                    let (open, url, column) = (open.clone(), from.0.to_string(), from.2.max(0) as u32);
                    button.connect_clicked(move |_| open(&url, line.max(0) as u32, column));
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
    }

    /// Lists where code can run, when that is not the page alone.
    pub fn show_places(&self) {
        let mut places = vec![(String::new(), "top".to_string())];
        let contexts = self.page.contexts.borrow();
        let first = contexts.iter().find(|c| c.main && c.session.is_none()).map(|c| c.frame.clone());
        for c in contexts.iter().filter(|c| !(c.session.is_none() && c.main && Some(&c.frame) == first.as_ref())) {
            let origin = c.origin.split_once("://").map_or(c.origin.as_str(), |(_, host)| host);
            // (Surf's own worlds have no use here)
            let label = match (c.main, c.name.as_str(), origin) {
                (true, _, "") => "frame".to_string(),
                (true, _, origin) => origin.to_string(),
                (false, name, _) if c.origin.starts_with("chrome-extension:") && !name.is_empty() => name.to_string(),
                _ => continue,
            };
            places.push((c.unique.clone(), label));
        }
        drop(contexts);
        let (ids, labels): (Vec<String>, Vec<String>) = places.into_iter().unzip();
        if *self.place_ids.borrow() == ids {
            return;
        }
        let chosen = self.place_ids.borrow().get(self.places.selected() as usize).cloned().unwrap_or_default();
        let at = ids.iter().position(|id| *id == chosen).unwrap_or(0);
        self.places.set_visible(ids.len() > 1);
        *self.place_ids.borrow_mut() = ids;
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        self.place_names.splice(0, self.place_names.n_items(), &labels);
        self.places.set_selected(at as u32);
    }

    fn evaluate(self: &Rc<Self>, expression: &str) {
        {
            let mut history = self.history.borrow_mut();
            if history.last().map(String::as_str) != Some(expression) {
                history.push(expression.to_string());
            }
            self.history_at.set(history.len());
        }
        self.add(Level::Input, expression, NOWHERE, Vec::new());
        let place = self.place_ids.borrow().get(self.places.selected() as usize).cloned().unwrap_or_default();
        let context = self.page.contexts.borrow().iter().find(|c| c.unique == place && !place.is_empty()).cloned();
        let mut session = context
            .as_ref()
            .and_then(|c| self.page.of(c.session.as_deref()))
            .unwrap_or_else(|| self.page.session.clone());
        let this = Rc::downgrade(self);
        let mut params = json!({
            "expression": expression,
            "objectGroup": "console",
            "includeCommandLineAPI": true,
            "generatePreview": true,
        });
        let method = match &*self.frame.borrow() {
            Some((paused, frame)) => {
                session = paused.clone();
                params["callFrameId"] = frame.as_str().into();
                "Debugger.evaluateOnCallFrame"
            }
            None => {
                params["userGesture"] = true.into();
                params["replMode"] = true.into();
                if let Some(c) = &context {
                    params["uniqueContextId"] = c.unique.as_str().into();
                }
                "Runtime.evaluate"
            }
        };
        session.clone().call(method, params, move |r| {
            let Some(console) = this.upgrade() else { return };
            match r {
                Err(e) => console.add(Level::Error, &e, NOWHERE, Vec::new()),
                Ok(r) => {
                    if let Some(details) = r.get("exceptionDetails") {
                        let text = details
                            .get("exception")
                            .map(|e| str_of(e, "description").to_string())
                            .filter(|d| !d.is_empty())
                            .unwrap_or_else(|| str_of(details, "text").to_string());
                        console.add(Level::Error, &format!("Uncaught {text}"), NOWHERE, Vec::new());
                    } else if let Some(result) = r.get("result") {
                        if remote::expandable(result) {
                            let w = remote::widget(&session, None, result, true);
                            console.add(Level::Result, "", NOWHERE, vec![w]);
                        } else {
                            console.add(Level::Result, &remote::short(result, true), NOWHERE, Vec::new());
                        }
                    }
                }
            }
        });
    }

    /// The protocol's Runtime and Log events.
    pub fn on_event(self: &Rc<Self>, from: &Rc<DevTools>, method: &str, params: &Value) {
        match method {
            "Runtime.consoleAPICalled" => {
                let args = params.get("args").and_then(Value::as_array).cloned().unwrap_or_default();
                let kind = str_of(params, "type");
                if kind == "clear" {
                    self.clear();
                    self.add(Level::Verbose, "Console was cleared", NOWHERE, Vec::new());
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
                let src = frame.map_or(NOWHERE, place_of);
                let objects = remote::widgets(from, &args);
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
                let src = place_of(details);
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
                let src = place_of(entry);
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
        let console = Console::new(Page::new(DevTools::without_page()));
        let page = console.page.session.clone();
        let has = |text: &str| crate::test_widgets::has(&console.list, text);
        for level in ["error", "warning", "verbose", "info"] {
            let entry = json!({"level": level, "text": format!("log {level}"), "url": "https://a.example/x.js", "lineNumber": 1});
            console.on_event(&page, "Log.entryAdded", &json!({"entry": entry}));
            assert!(has(&format!("log {level}")));
        }
        console.on_event(&page, "Log.entryAdded", &json!({}));
        console.on_event(&page, "Runtime.exceptionThrown", &json!({}));
        console.on_event(&page, "Runtime.exceptionThrown", &json!({"exceptionDetails": {"text": "Uncaught 5"}}));
        assert!(has("Uncaught 5"));
        console.on_event(&page, "Page.other", &json!({}));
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
            console.add(Level::Info, &format!("row {n}"), NOWHERE, Vec::new());
        }
        assert_eq!(console.rows.get(), MAX_ROWS);
        assert!(!has("log error"));
        // where code runs: listed when there is a choice
        let context = |id: i64, origin: &str, name: &str, main: bool| {
            json!({"context": {"id": id, "uniqueId": id.to_string(), "origin": origin, "name": name,
                               "auxData": {"isDefault": main, "frameId": id.to_string()}}})
        };
        console.page.on_event(None, "Runtime.executionContextCreated", &context(1, "https://a.example", "", true));
        console.show_places();
        assert!(!console.places.is_visible());
        for c in [
            context(2, "https://b.example", "", true),
            context(3, "chrome-extension://x", "Tool", false),
            context(4, "", "surf", false),
        ] {
            console.page.on_event(None, "Runtime.executionContextCreated", &c);
        }
        console.show_places();
        assert_eq!(*console.place_ids.borrow(), ["", "2", "3"]);
        console.places.set_selected(2);
        console.page.on_event(None, "Runtime.executionContextDestroyed", &json!({"executionContextId": 2}));
        console.show_places();
        assert_eq!(console.places.selected(), 1);
        console.on_event(&page, "Runtime.consoleAPICalled", &json!({"type": "clear", "args": []}));
        assert!(has("Console was cleared"));
    }
}
