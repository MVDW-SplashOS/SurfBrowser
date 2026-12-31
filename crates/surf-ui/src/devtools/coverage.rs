//! The Coverage panel: how much of the scripts and style sheets the page
//! loads it uses. A file opens in Sources, with what was not used marked.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use gtk::prelude::*;
use serde_json::{Value, json};
use surf_engine::DevTools;

use super::network;
use super::page::{Frame, Page};

/// Files listed.
const MAX_FILES: usize = 300;

/// Parts of a text: from and to, in UTF-16 units.
pub(crate) type Parts = Vec<(u32, u32)>;

#[derive(Clone, Debug, Default, PartialEq)]
struct Used {
    style: bool,
    length: u64,
    unused: u64,
    parts: Parts,
}

struct Sheet {
    session: Option<String>,
    id: String,
    url: String,
    length: u64,
}

pub(crate) type Show = Box<dyn Fn(&str)>;

pub(crate) struct Coverage {
    pub root: gtk::Box,
    page: Rc<Page>,
    record: gtk::ToggleButton,
    summary: gtk::Label,
    filter: gtk::SearchEntry,
    list: gtk::ListBox,
    sheets: RefCell<Vec<Sheet>>,
    files: RefCell<BTreeMap<String, Used>>,
    /// Answers that have yet to come.
    waiting: Cell<u32>,
    /// Shows a file in Sources.
    pub show: RefCell<Option<Show>>,
}

/// The parts of a script that did not run. Each function tells how often its
/// parts did; an inner one counts before the one around it.
fn not_run(script: &Value) -> (u64, Parts) {
    let functions = script["functions"].as_array().into_iter().flatten();
    let ranges = functions.flat_map(|f| f["ranges"].as_array().into_iter().flatten());
    let of = |r: &Value, key: &str| r[key].as_u64().unwrap_or(0) as u32;
    let mut ranges: Vec<(u32, u32, bool)> =
        ranges.map(|r| (of(r, "startOffset"), of(r, "endOffset"), of(r, "count") > 0)).collect();
    ranges.sort_by_key(|(from, to, _)| (*from, std::cmp::Reverse(*to)));
    let mut parts: Parts = Vec::new();
    let mut add = |from: u32, to: u32, ran: bool| {
        if ran || from >= to {
            return;
        }
        match parts.last_mut() {
            Some(last) if last.1 == from => last.1 = to,
            _ => parts.push((from, to)),
        }
    };
    let mut around: Vec<(u32, bool)> = Vec::new();
    let (mut at, mut length) = (0, 0);
    for (from, to, ran) in ranges {
        while let Some((end, before)) = around.last().copied().filter(|a| a.0 <= from) {
            add(at, end, before);
            at = at.max(end);
            around.pop();
        }
        if let Some((_, before)) = around.last() {
            add(at, from, *before);
        }
        at = at.max(from);
        length = length.max(to);
        around.push((to, ran));
    }
    while let Some((end, before)) = around.pop() {
        add(at, end, before);
        at = at.max(end);
    }
    (length.into(), parts)
}

/// What is between the used parts of a text.
fn between(mut used: Parts, length: u32) -> Parts {
    used.sort();
    let (mut at, mut parts) = (0, Vec::new());
    for (from, to) in used {
        if from > at {
            parts.push((at, from));
        }
        at = at.max(to);
    }
    if at < length {
        parts.push((at, length));
    }
    parts
}

fn size(parts: &Parts) -> u64 {
    parts.iter().map(|(from, to)| u64::from(to - from)).sum()
}

fn percent(part: u64, of: u64) -> f64 {
    if of == 0 { 0.0 } else { part as f64 * 100.0 / of as f64 }
}

impl Coverage {
    pub fn new(page: Rc<Page>, reload_page: impl Fn() + 'static) -> Rc<Self> {
        let record = gtk::ToggleButton::with_label("Record");
        let reload = gtk::Button::with_label("Reload and Record");
        let buttons = gtk::Box::builder().spacing(6).build();
        buttons.append(&reload);
        buttons.append(&record);
        let summary = gtk::Label::builder()
            .label("Records which parts of the scripts and style sheets the page uses, while you use it.")
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label"])
            .build();
        let filter = gtk::SearchEntry::builder().placeholder_text("Filter").visible(false).build();
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        list.set_visible(false);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_start(12)
            .margin_end(12)
            .margin_top(12)
            .margin_bottom(12)
            .build();
        content.append(&super::row(&buttons));
        content.append(&summary);
        content.append(&filter);
        content.append(&list);
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        let scroller = gtk::ScrolledWindow::builder().child(&content).vexpand(true);
        root.append(&scroller.hscrollbar_policy(gtk::PolicyType::Never).build());
        let coverage = Rc::new(Self {
            root,
            page,
            record,
            summary,
            filter,
            list,
            sheets: RefCell::default(),
            files: RefCell::default(),
            waiting: Cell::new(0),
            show: RefCell::default(),
        });
        let weak = Rc::downgrade(&coverage);
        coverage.record.connect_toggled(move |r| {
            if let Some(c) = weak.upgrade() {
                if r.is_active() { c.start() } else { c.stop() }
            }
        });
        let weak = Rc::downgrade(&coverage);
        reload.connect_clicked(move |_| {
            if let Some(c) = weak.upgrade() {
                c.record.set_active(true);
                reload_page();
            }
        });
        let weak = Rc::downgrade(&coverage);
        coverage.filter.connect_search_changed(move |_| {
            if let Some(c) = weak.upgrade() {
                c.list_files();
            }
        });
        let weak = Rc::downgrade(&coverage);
        coverage.list.connect_row_activated(move |_, row| {
            if let Some(c) = weak.upgrade()
                && let Some(show) = &*c.show.borrow()
            {
                show(&row.widget_name());
            }
        });
        coverage
    }

    fn start(&self) {
        self.record.set_label("Stop");
        self.summary.set_label("Recording… Use the page, then stop.");
        self.files.borrow_mut().clear();
        self.list_files();
        self.page.all().iter().for_each(|s| follow(s));
        self.page.send_documents("CSS.startRuleUsageTracking", json!({}));
    }

    /// A frame or worker that came is recorded as well.
    pub fn attached(&self, frame: &Frame) {
        if self.record.is_active() {
            follow(&frame.session);
            if !frame.worker {
                frame.session.send("CSS.startRuleUsageTracking", json!({}));
            }
        }
    }

    pub fn detached(&self, frame: &Frame) {
        self.sheets.borrow_mut().retain(|s| s.session.as_deref() != frame.session.id());
    }

    fn stop(self: &Rc<Self>) {
        self.record.set_label("Record");
        self.record.set_sensitive(false);
        self.summary.set_label("Reading what was recorded…");
        for session in self.page.all() {
            self.ask(&session, "Profiler.takePreciseCoverage", |c, _, r| {
                for script in r["result"].as_array().into_iter().flatten() {
                    let url = script["url"].as_str().unwrap_or("");
                    // (what is typed in the console, and what extensions run)
                    if !url.is_empty() && !url.starts_with("chrome-extension:") {
                        let (length, parts) = not_run(script);
                        c.add(url, Used { style: false, length, unused: size(&parts), parts });
                    }
                }
            });
            session.send("Profiler.stopPreciseCoverage", json!({}));
            session.send("Profiler.disable", json!({}));
        }
        for session in self.page.documents() {
            self.ask(&session, "CSS.stopRuleUsageTracking", |c, from, r| c.styles(from, &r["ruleUsage"]));
        }
    }

    fn ask(self: &Rc<Self>, session: &Rc<DevTools>, method: &str, f: fn(&Self, Option<&str>, &Value)) {
        self.waiting.set(self.waiting.get() + 1);
        let (weak, from) = (Rc::downgrade(self), session.id().map(str::to_string));
        session.call(method, json!({}), move |r| {
            let Some(c) = weak.upgrade() else { return };
            if let Ok(r) = r {
                f(&c, from.as_deref(), &r);
            }
            c.waiting.set(c.waiting.get() - 1);
            if c.waiting.get() == 0 {
                c.ready();
            }
        });
    }

    fn styles(&self, from: Option<&str>, usage: &Value) {
        let mut used: HashMap<&str, Parts> = HashMap::new();
        for rule in usage.as_array().into_iter().flatten().filter(|r| r["used"] == true) {
            let of = |key: &str| rule[key].as_f64().unwrap_or(0.0) as u32;
            used.entry(rule["styleSheetId"].as_str().unwrap_or(""))
                .or_default()
                .push((of("startOffset"), of("endOffset")));
        }
        for sheet in self.sheets.borrow().iter().filter(|s| s.session.as_deref() == from) {
            let parts = between(used.remove(sheet.id.as_str()).unwrap_or_default(), sheet.length as u32);
            self.add(&sheet.url, Used { style: true, length: sheet.length, unused: size(&parts), parts });
        }
    }

    /// (Scripts in a page count together: their parts are not known by it.)
    fn add(&self, url: &str, used: Used) {
        let mut files = self.files.borrow_mut();
        match files.get_mut(url) {
            Some(there) => {
                there.length += used.length;
                there.unused += used.unused;
                there.parts.clear();
            }
            None => {
                files.insert(url.to_string(), used);
            }
        }
    }

    fn ready(&self) {
        self.record.set_sensitive(true);
        let files = self.files.borrow();
        let sum = |f: fn(&Used) -> u64| files.values().map(f).sum::<u64>();
        let (all, unused) = (sum(|f| f.length), sum(|f| f.unused));
        let text = if all == 0 {
            "The page ran no scripts and has no style sheets.".into()
        } else {
            let of = |n: u64| network::size_text(n as f64);
            format!("{} of {} was not used ({:.0} %)", of(unused), of(all), percent(unused, all))
        };
        self.summary.set_label(&text);
        drop(files);
        self.list_files();
    }

    fn list_files(&self) {
        super::empty(&self.list);
        let files = self.files.borrow();
        self.filter.set_visible(!files.is_empty());
        self.list.set_visible(!files.is_empty());
        let words = self.filter.text().to_lowercase();
        let mut rows: Vec<_> = files.iter().filter(|(url, _)| url.to_lowercase().contains(&words)).collect();
        rows.sort_by_key(|(_, f)| std::cmp::Reverse(f.unused));
        for (url, file) in rows.into_iter().take(MAX_FILES) {
            let part = percent(file.unused, file.length);
            let name = super::code::line(&network::name_of(url));
            name.set_hexpand(true);
            let text = format!(
                "{} · {} · {part:.0} % not used",
                if file.style { "styles" } else { "script" },
                network::size_text(file.length as f64)
            );
            let label = gtk::Label::builder().label(text).css_classes(["caption", "numeric", "dim-label"]).build();
            let top = gtk::Box::builder().spacing(6).build();
            top.append(&name);
            top.append(&label);
            // (how full it is: what is used)
            let bar = gtk::LevelBar::builder().max_value(100.0).value(100.0 - part).build();
            bar.update_property(&[gtk::accessible::Property::Label("Used")]);
            let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(3).build();
            content.set_margin_start(12);
            content.set_margin_end(12);
            content.set_margin_top(6);
            content.set_margin_bottom(6);
            content.append(&top);
            content.append(&bar);
            let row = gtk::ListBoxRow::builder().child(&content).tooltip_text(url).build();
            row.set_widget_name(url);
            self.list.append(&row);
        }
    }

    /// What of a file was not used.
    pub fn unused(&self, url: &str) -> Parts {
        self.files.borrow().get(url).map(|f| f.parts.clone()).unwrap_or_default()
    }

    pub fn on_event(&self, from: &DevTools, method: &str, p: &Value) {
        let session = from.id().map(str::to_string);
        match method {
            "CSS.styleSheetAdded" => {
                let of = |key: &str| p["header"][key].as_str().unwrap_or("").to_string();
                // (those of extensions and of the browser are not the page's)
                if p["header"]["origin"] == "regular" && !of("sourceURL").is_empty() {
                    let length = p["header"]["length"].as_f64().unwrap_or(0.0) as u64;
                    let sheet = Sheet { session, id: of("styleSheetId"), url: of("sourceURL"), length };
                    self.sheets.borrow_mut().push(sheet);
                }
            }
            // (another document: Chromium does not tell of each that went)
            "Runtime.executionContextsCleared" => self.sheets.borrow_mut().retain(|s| s.session != session),
            "CSS.styleSheetRemoved" => {
                let id = p["styleSheetId"].as_str().unwrap_or("");
                self.sheets.borrow_mut().retain(|s| s.session != session || s.id != id);
            }
            _ => {}
        }
    }

    /// Before the panel goes.
    pub fn forget(&self) {
        if self.record.is_active() {
            for session in self.page.all() {
                session.send("Profiler.stopPreciseCoverage", json!({}));
                session.send("Profiler.disable", json!({}));
            }
            self.page.send_documents("CSS.stopRuleUsageTracking", json!({}));
        }
    }

    /// Another page: other files.
    pub fn navigated(&self) {
        if !self.files.borrow().is_empty() {
            self.files.borrow_mut().clear();
            self.list_files();
            self.summary.set_label("The page went on. Record again.");
        }
    }
}

fn follow(session: &DevTools) {
    session.send("Profiler.enable", json!({}));
    session.send("Profiler.startPreciseCoverage", json!({ "callCount": false, "detailed": true }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script(ranges: &[(u32, u32, u32)]) -> Value {
        let ranges: Vec<Value> =
            ranges.iter().map(|(a, b, n)| json!({"startOffset": a, "endOffset": b, "count": n})).collect();
        json!({ "functions": [{ "ranges": ranges }] })
    }

    #[test]
    fn parts_that_did_not_run() {
        assert_eq!(
            not_run(&script(&[(0, 100, 1), (10, 20, 0), (30, 60, 1), (40, 50, 0)])),
            (100, vec![(10, 20), (40, 50)])
        );
        // one that ran within one that did not
        assert_eq!(not_run(&script(&[(0, 100, 0), (10, 20, 1)])), (100, vec![(0, 10), (20, 100)]));
        assert_eq!(not_run(&script(&[(0, 100, 1), (10, 20, 0), (20, 30, 0)])), (100, vec![(10, 30)]));
        assert_eq!(not_run(&json!({})), (0, vec![]));
    }

    #[test]
    fn what_is_between() {
        assert_eq!(between(vec![(20, 30), (5, 10)], 40), [(0, 5), (10, 20), (30, 40)]);
        assert_eq!(between(vec![], 7), [(0, 7)]);
        assert_eq!(between(vec![], 0), []);
    }

    #[gtk::test]
    fn files_of_a_page() {
        adw::init().unwrap();
        let c = Coverage::new(Page::new(DevTools::without_page()), || {});
        let session = c.page.session.clone();
        let header = json!({"header": {"origin": "regular", "sourceURL": "https://a.example/s.css", "styleSheetId": "1", "length": 40}});
        c.on_event(&session, "CSS.styleSheetAdded", &header);
        c.styles(None, &json!([{"styleSheetId": "1", "startOffset": 0, "endOffset": 10, "used": true}]));
        c.ready();
        assert!(crate::test_widgets::has(&c.list, "s.css") && crate::test_widgets::has(&c.list, "75 % not used"));
        assert_eq!(c.unused("https://a.example/s.css"), [(10, 40)]);
        c.on_event(&session, "CSS.styleSheetRemoved", &json!({"styleSheetId": "1"}));
        assert!(c.sheets.borrow().is_empty());
        c.navigated();
        assert!(!c.list.is_visible());
    }
}
