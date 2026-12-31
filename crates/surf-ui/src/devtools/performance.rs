//! The Performance panel: how busy the page is now, how long it took to
//! load, and a recording of what it did: a timeline, and which of its
//! functions took the time.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};
use serde_json::{Value, json};
use surf_engine::DevTools;

use super::network;
use super::page::Page;
use super::timeline::{Graph, colour};
use super::trace::{self, KINDS, Timeline};

/// Functions listed of a recording, those that took the most.
const MAX_FUNCTIONS: usize = 300;
/// Long tasks listed.
const MAX_TASKS: usize = 50;
/// Seconds recorded after a page has loaded.
const AFTER_LOAD: u64 = 3;

/// When the page had loaded, in milliseconds since it was asked for, and how
/// much it moved about. (What is not known: null.)
const LOADING: &str = "new Promise(done => {
    const at = {}, nav = performance.getEntriesByType('navigation')[0] || {};
    at.answer = nav.responseStart; at.ready = nav.domContentLoadedEventEnd; at.loaded = nav.loadEventEnd;
    at.paint = (performance.getEntriesByName('first-contentful-paint')[0] || {}).startTime;
    at.shift = 0;
    const watch = (type, f) => {
        try { new PerformanceObserver(l => l.getEntries().forEach(f)).observe({type, buffered: true}) } catch (e) {}
    };
    watch('largest-contentful-paint', e => at.largest = e.startTime);
    watch('layout-shift', e => { if (!e.hadRecentInput) at.shift += e.value });
    setTimeout(() => done(at), 100);
})";

const LIVE: [&str; 6] = ["CPU", "JavaScript Memory", "DOM Nodes", "Event Listeners", "Layouts", "Style Updates"];
const TIMES: [(&str, &str); 6] = [
    ("answer", "First Byte"),
    ("paint", "First Contentful Paint"),
    ("largest", "Largest Contentful Paint"),
    ("ready", "DOM Ready"),
    ("loaded", "Loaded"),
    ("shift", "Layout Shift"),
];

#[derive(Clone, Debug, Default, PartialEq)]
struct Function {
    name: String,
    url: String,
    line: i64,
    column: i64,
    /// Microseconds in it alone, and with what it called.
    own: f64,
    total: f64,
}

/// The functions of a CPU profile, the busiest first; and all of its time.
fn functions(profile: &Value) -> (Vec<Function>, f64) {
    let empty = Vec::new();
    let array = |key: &str| profile.get(key).and_then(Value::as_array).unwrap_or(&empty);
    let nodes = array("nodes");
    let index: HashMap<i64, usize> =
        nodes.iter().enumerate().filter_map(|(i, n)| Some((n.get("id")?.as_i64()?, i))).collect();
    // a sample stands for the time until the next one
    let mut own = vec![0.0; nodes.len()];
    let (samples, deltas) = (array("samples"), array("timeDeltas"));
    for (i, sample) in samples.iter().enumerate() {
        let time = deltas.get(i + 1).and_then(Value::as_f64).unwrap_or(0.0).max(0.0);
        if let Some(&at) = sample.as_i64().and_then(|id| index.get(&id)) {
            own[at] += time;
        }
    }
    let children = |at: usize| {
        let ids = nodes[at].get("children").and_then(Value::as_array).into_iter().flatten();
        ids.filter_map(|id| index.get(&id.as_i64()?).copied()).collect::<Vec<_>>()
    };
    // nodes are calls in a place; a function has one for each
    let mut found: Vec<Function> = Vec::new();
    let mut known: HashMap<(String, String, i64, i64), usize> = HashMap::new();
    let function: Vec<usize> = nodes
        .iter()
        .map(|n| {
            let frame = n.get("callFrame").cloned().unwrap_or_default();
            let text = |key: &str| frame.get(key).and_then(Value::as_str).unwrap_or("").to_string();
            let number = |key: &str| frame.get(key).and_then(Value::as_i64).unwrap_or(-1);
            let key = (text("functionName"), text("url"), number("lineNumber"), number("columnNumber"));
            *known.entry(key.clone()).or_insert_with(|| {
                found.push(Function { name: key.0, url: key.1, line: key.2, column: key.3, ..Default::default() });
                found.len() - 1
            })
        })
        .collect();
    // Down the tree and up again, without recursion (it is as deep as the
    // page's calls were). A function that calls itself counts once.
    let mut open = vec![0u32; found.len()];
    let mut below = own.clone();
    let mut stack: Vec<(usize, usize, Vec<usize>)> = Vec::new();
    let is_child: std::collections::HashSet<usize> = (0..nodes.len()).flat_map(children).collect();
    for top in (0..nodes.len()).filter(|i| !is_child.contains(i)) {
        open[function[top]] += 1;
        stack.push((top, usize::MAX, children(top)));
        while let Some((at, parent, rest)) = stack.last_mut() {
            let (at, parent) = (*at, *parent);
            if let Some(next) = rest.pop() {
                open[function[next]] += 1;
                stack.push((next, at, children(next)));
                continue;
            }
            stack.pop();
            let f = function[at];
            open[f] -= 1;
            found[f].own += own[at];
            if open[f] == 0 {
                found[f].total += below[at];
            }
            if parent != usize::MAX {
                below[parent] += below[at];
            }
        }
    }
    let all = own.iter().sum();
    found.retain(|f| f.name != "(root)" && f.total > 0.0);
    found.sort_by(|a, b| b.own.total_cmp(&a.own).then(b.total.total_cmp(&a.total)));
    (found, all)
}

fn milliseconds(ms: f64) -> String {
    // (sums of parts end a little below nothing)
    let ms = if ms < 0.05 { 0.0 } else { ms };
    if ms >= 1000.0 { format!("{:.2} s", ms / 1000.0) } else { format!("{ms:.1} ms") }
}

pub(crate) struct Performance {
    pub root: gtk::Box,
    session: Rc<DevTools>,
    /// The events of the recording, as they come.
    events: RefCell<Vec<Value>>,
    recording: Cell<bool>,
    /// It ends by itself, once the page has loaded.
    until_loaded: Cell<bool>,
    line: RefCell<Rc<Timeline>>,
    graph: Graph,
    result: gtk::Box,
    chosen: gtk::Box,
    totals: gtk::Box,
    tasks: gtk::ListBox,
    reload: gtk::Button,
    save: gtk::Button,
    live: Vec<gtk::Label>,
    times: Vec<gtk::Label>,
    record: gtk::ToggleButton,
    summary: gtk::Label,
    list: gtk::ListBox,
    /// The figures of a second ago.
    before: RefCell<HashMap<String, f64>>,
    timer: Cell<Option<glib::SourceId>>,
    pub open_source: RefCell<Option<super::OpenSource>>,
}

/// Captions with a figure each, two beside each other.
fn figures(names: impl Iterator<Item = &'static str>) -> (gtk::Grid, Vec<gtk::Label>) {
    let grid = gtk::Grid::builder().column_spacing(12).row_spacing(8).column_homogeneous(true).build();
    let mut values = Vec::new();
    for (i, name) in names.enumerate() {
        let cell = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        let value = gtk::Label::builder().label("–").xalign(0.0).css_classes(["title-4", "numeric"]).build();
        cell.append(&gtk::Label::builder().label(name).xalign(0.0).css_classes(["caption", "dim-label"]).build());
        cell.append(&value);
        grid.attach(&cell, (i % 2) as i32, (i / 2) as i32, 1, 1);
        values.push(value);
    }
    (grid, values)
}

impl Performance {
    pub fn new(page: Rc<Page>, reload_page: impl Fn() + 'static) -> Rc<Self> {
        let session = page.session.clone();
        let heading = |text: &str| gtk::Label::builder().label(text).xalign(0.0).css_classes(["heading"]).build();
        let (live_grid, live) = figures(LIVE.into_iter());
        let (times_grid, times) = figures(TIMES.into_iter().map(|(_, name)| name));
        let record = gtk::ToggleButton::builder().label("Record").halign(gtk::Align::Start).build();
        let summary = gtk::Label::builder()
            .label("Record while the page does something slow, to see what takes the time.")
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label"])
            .build();
        let list = gtk::ListBox::builder().css_classes(["card"]).visible(false).build();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_start(12)
            .margin_end(12)
            .margin_top(12)
            .margin_bottom(12)
            .build();
        content.append(&heading("Now"));
        content.append(&live_grid);
        content.append(&heading("Loading the Page"));
        content.append(&times_grid);
        content.append(&heading("Recording"));
        let reload = gtk::Button::with_label("Record Loading");
        let save = crate::ui::icon_button("document-save-symbolic", "Save Recording…");
        save.set_sensitive(false);
        let buttons = gtk::Box::builder().spacing(6).build();
        buttons.append(&record);
        buttons.append(&reload);
        buttons.append(&save);
        content.append(&super::row(&buttons));
        content.append(&summary);
        let me: Rc<RefCell<std::rc::Weak<Performance>>> = Rc::default();
        let m = me.clone();
        let graph = Graph::new(move |call| {
            if let Some(p) = m.borrow().upgrade() {
                p.show_call(call);
            }
        });
        let result = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).visible(false).build();
        result.append(&graph);
        let chosen = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).build();
        result.append(&chosen);
        let totals = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).build();
        result.append(&totals);
        result.append(&heading("Long Tasks"));
        let tasks = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["card"]).build();
        let none = gtk::Label::builder().label("None: the page answered at once").css_classes(["dim-label"]);
        tasks.set_placeholder(Some(&none.margin_top(6).margin_bottom(6).build()));
        result.append(&tasks);
        result.append(&heading("Functions: Time in Each Alone, and With What It Called"));
        result.append(&list);
        content.append(&result);
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        let scroller = gtk::ScrolledWindow::builder().child(&content).vexpand(true);
        root.append(&scroller.hscrollbar_policy(gtk::PolicyType::Never).build());

        let panel = Rc::new(Self {
            root,
            session,
            events: RefCell::default(),
            recording: Cell::new(false),
            until_loaded: Cell::new(false),
            line: RefCell::default(),
            graph,
            result,
            chosen,
            totals,
            tasks,
            reload,
            save,
            live,
            times,
            record,
            summary,
            list,
            before: RefCell::default(),
            timer: Cell::new(None),
            open_source: RefCell::default(),
        });
        *me.borrow_mut() = Rc::downgrade(&panel);
        // it measures while it is looked at
        let weak = Rc::downgrade(&panel);
        panel.root.connect_map(move |_| {
            let Some(p) = weak.upgrade() else { return };
            p.session.send("Performance.enable", json!({}));
            p.before.borrow_mut().clear();
            p.measure();
            p.load_times();
            let weak = weak.clone();
            let timer = glib::timeout_add_seconds_local(1, move || match weak.upgrade() {
                Some(p) => {
                    p.measure();
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            });
            if let Some(old) = p.timer.replace(Some(timer)) {
                old.remove();
            }
        });
        let weak = Rc::downgrade(&panel);
        panel.root.connect_unmap(move |_| {
            if let Some(p) = weak.upgrade() {
                if let Some(timer) = p.timer.take() {
                    timer.remove();
                }
                p.session.send("Performance.disable", json!({}));
            }
        });
        let weak = Rc::downgrade(&panel);
        panel.record.connect_toggled(move |b| {
            if let Some(p) = weak.upgrade() {
                if b.is_active() { p.start(|_| {}) } else { p.stop() }
            }
        });
        let weak = Rc::downgrade(&panel);
        let reload_page = Rc::new(reload_page);
        panel.reload.connect_clicked(move |_| {
            let Some(p) = weak.upgrade().filter(|p| !p.recording.get()) else { return };
            let reload_page = reload_page.clone();
            p.start(move |p| {
                p.until_loaded.set(true);
                reload_page();
            });
            p.record.set_active(p.recording.get());
        });
        let weak = Rc::downgrade(&panel);
        panel.save.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                let text = serde_json::to_vec(&json!({ "traceEvents": &*p.events.borrow() })).unwrap_or_default();
                super::save_file(&p.root, "recording.json", text);
            }
        });
        panel
    }

    fn measure(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.session.call("Performance.getMetrics", json!({}), move |r| {
            let (Some(p), Ok(r)) = (weak.upgrade(), r) else { return };
            let metrics = r.get("metrics").and_then(Value::as_array).into_iter().flatten();
            let now = metrics.filter_map(|m| Some((m.get("name")?.as_str()?.to_string(), m.get("value")?.as_f64()?)));
            p.show_metrics(now.collect());
        });
    }

    fn show_metrics(&self, now: HashMap<String, f64>) {
        let before = self.before.replace(now.clone());
        let of = |m: &HashMap<String, f64>, key: &str| m.get(key).copied();
        let since = |key: &str| Some((of(&now, key)? - of(&before, key)?).max(0.0));
        let seconds = since("Timestamp").filter(|s| *s > 0.0);
        let rate = |key: &str| Some(since(key)? / seconds?);
        let count = |key: &str| of(&now, key).map(|n| format!("{n:.0}"));
        let texts = [
            rate("TaskDuration").map(|r| format!("{:.0} %", (r * 100.0).min(100.0))),
            of(&now, "JSHeapUsedSize").map(network::size_text),
            count("Nodes"),
            count("JSEventListeners"),
            rate("LayoutCount").map(|r| format!("{r:.0} / s")),
            rate("RecalcStyleCount").map(|r| format!("{r:.0} / s")),
        ];
        for (label, text) in self.live.iter().zip(texts) {
            label.set_label(text.as_deref().unwrap_or("–"));
        }
    }

    /// The page has loaded.
    pub fn loaded(self: &Rc<Self>) {
        self.load_times();
        if self.until_loaded.replace(false) {
            let weak = Rc::downgrade(self);
            glib::timeout_add_local_once(std::time::Duration::from_secs(AFTER_LOAD), move || {
                if let Some(p) = weak.upgrade() {
                    p.record.set_active(false);
                }
            });
        }
    }

    /// (Also when a page has loaded.)
    pub fn load_times(self: &Rc<Self>) {
        if !self.root.is_mapped() {
            return;
        }
        let weak = Rc::downgrade(self);
        let params = json!({ "expression": LOADING, "awaitPromise": true, "returnByValue": true });
        self.session.call("Runtime.evaluate", params, move |r| {
            if let (Some(p), Ok(r)) = (weak.upgrade(), r) {
                p.show_times(&r["result"]["value"]);
            }
        });
    }

    fn show_times(&self, times: &Value) {
        for (label, (key, _)) in self.times.iter().zip(TIMES) {
            let text = match times.get(key).and_then(Value::as_f64) {
                Some(shift) if key == "shift" => format!("{shift:.3}"),
                // (0: not yet)
                Some(ms) if ms > 0.0 => milliseconds(ms),
                _ => "–".into(),
            };
            label.set_label(&text);
        }
    }

    /// Records what the page does; `begun` once it does.
    fn start(self: &Rc<Self>, begun: impl FnOnce(&Rc<Self>) + 'static) {
        if self.recording.replace(true) {
            return;
        }
        self.record.set_label("Stop");
        self.reload.set_sensitive(false);
        self.save.set_sensitive(false);
        self.summary.set_label("Recording…");
        self.result.set_visible(false);
        self.events.borrow_mut().clear();
        let weak = Rc::downgrade(self);
        let config = json!({
            "recordMode": "recordUntilFull", "excludedCategories": ["*"], "includedCategories": trace::CATEGORIES,
        });
        let params = json!({ "transferMode": "ReportEvents", "traceConfig": config });
        self.session.call("Tracing.start", params, move |r| {
            let Some(p) = weak.upgrade() else { return };
            match r {
                Ok(_) => begun(&p),
                Err(e) => {
                    p.recording.set(false);
                    p.record.set_active(false);
                    p.ready(&format!("Cannot record: {e}"));
                }
            }
        });
    }

    fn ready(&self, text: &str) {
        self.record.set_label("Record");
        self.record.set_sensitive(true);
        self.reload.set_sensitive(true);
        self.summary.set_label(text);
    }

    fn stop(self: &Rc<Self>) {
        if !self.recording.replace(false) {
            return;
        }
        self.until_loaded.set(false);
        self.record.set_sensitive(false);
        self.summary.set_label("Reading the recording…");
        let weak = Rc::downgrade(self);
        self.session.call("Tracing.end", json!({}), move |r| {
            if let (Some(p), Err(e)) = (weak.upgrade(), r) {
                p.ready(&format!("Nothing recorded: {e}"));
            }
        });
    }

    /// A recording that goes on when the panel closes.
    pub fn forget(&self) {
        if self.recording.replace(false) {
            self.session.send("Tracing.end", json!({}));
        }
    }

    pub fn on_event(self: &Rc<Self>, method: &str, p: &Value) {
        match method {
            "Tracing.dataCollected" => {
                self.events.borrow_mut().extend(p["value"].as_array().into_iter().flatten().cloned());
            }
            "Tracing.tracingComplete" => {
                let events = self.events.take();
                let weak = Rc::downgrade(self);
                // (easily a hundred thousand of them)
                glib::spawn_future_local(async move {
                    let read = gio::spawn_blocking(move || (trace::read(&events), events)).await;
                    if let (Some(p), Ok((line, events))) = (weak.upgrade(), read) {
                        *p.events.borrow_mut() = events;
                        p.show_line(line);
                    }
                });
            }
            _ => {}
        }
    }

    fn show_line(self: &Rc<Self>, line: Timeline) {
        self.save.set_sensitive(true);
        if line.tracks.is_empty() {
            return self.ready("The page did nothing meanwhile.");
        }
        let line = Rc::new(line);
        *self.line.borrow_mut() = line.clone();
        self.graph.set_line(line.clone());
        self.show_call(None);
        let totals = line.totals();
        let busy: f64 = totals.iter().map(|(_, ms)| ms).sum();
        self.ready(&format!("Busy for {} of {}", milliseconds(busy), milliseconds(line.length)));
        while let Some(c) = self.totals.first_child() {
            self.totals.remove(&c);
        }
        for ((kind, ms), (_, name)) in totals.into_iter().zip(KINDS) {
            let row = gtk::Box::builder().spacing(8).build();
            let c = colour(kind);
            let hex = |v: f32| (v * 255.0) as u8;
            let markup = format!(
                "<span foreground=\"#{:02x}{:02x}{:02x}\">■</span> {name}",
                hex(c.red()),
                hex(c.green()),
                hex(c.blue())
            );
            row.append(&gtk::Label::builder().label(markup).use_markup(true).xalign(0.0).hexpand(true).build());
            row.append(&gtk::Label::builder().label(milliseconds(ms)).css_classes(["numeric"]).build());
            self.totals.append(&row);
        }
        super::empty(&self.tasks);
        let calls = &line.tracks[0].calls;
        for task in line.long_tasks().into_iter().take(MAX_TASKS) {
            let at = calls.iter().position(|c| std::ptr::eq(c, task)).unwrap_or(0);
            // what took most of it
            let within = calls[at + 1..].iter().take_while(|c| c.depth > 0);
            let most = within.max_by(|a, b| a.own.total_cmp(&b.own)).map_or("", |c| c.name.as_str());
            let text = format!("{} at {}  {most}", milliseconds(task.length), milliseconds(task.start));
            let label = super::code::line(&text);
            label.set_margin_start(8);
            label.set_margin_end(8);
            let button = gtk::Button::builder().child(&label).tooltip_text("Show in the Timeline").build();
            button.add_css_class("flat");
            let graph = self.graph.downgrade();
            button.connect_clicked(move |_| {
                if let Some(g) = graph.upgrade() {
                    g.show_call(0, at);
                }
            });
            self.tasks.append(&gtk::ListBoxRow::builder().child(&button).activatable(false).build());
        }
        self.show_profile(&line.profile);
        self.result.set_visible(true);
    }

    /// What is known of a call in the timeline.
    fn show_call(&self, call: Option<(usize, usize)>) {
        while let Some(c) = self.chosen.first_child() {
            self.chosen.remove(&c);
        }
        let line = self.line.borrow().clone();
        let Some(call) = call.and_then(|(t, c)| line.tracks.get(t)?.calls.get(c)) else { return };
        let name = super::code::line(&call.name);
        name.add_css_class("heading");
        self.chosen.append(&name);
        let text = format!(
            "{}, {} of it itself, at {}",
            milliseconds(call.length),
            milliseconds(call.own),
            milliseconds(call.start)
        );
        self.chosen.append(&gtk::Label::builder().label(text).xalign(0.0).wrap(true).build());
        if let Some((url, line, column)) = &call.place {
            self.chosen.append(&self.place_button(url, *line, *column));
        }
    }

    /// A script's place, which shows it in Sources.
    fn place_button(&self, url: &str, line: u32, column: u32) -> gtk::Button {
        let label = gtk::Label::builder()
            .label(format!("{}:{}", network::name_of(url), line + 1))
            .ellipsize(gtk::pango::EllipsizeMode::Start)
            .max_width_chars(20)
            .css_classes(["caption", "dim-label"])
            .build();
        let button = gtk::Button::builder()
            .child(&label)
            .halign(gtk::Align::Start)
            .tooltip_text("Show in Sources")
            .css_classes(["flat", "devtools-declaration"])
            .build();
        if let Some(open) = self.open_source.borrow().clone() {
            let url = url.to_string();
            button.connect_clicked(move |_| open(&url, line, column));
        }
        button
    }

    fn show_profile(&self, profile: &Value) {
        let (mut found, all) = functions(profile);
        let idle: f64 = found.iter().filter(|f| f.name == "(idle)").map(|f| f.own).sum();
        found.retain(|f| f.name != "(idle)");
        let busy = all - idle;
        self.list.remove_all();
        self.list.set_visible(!found.is_empty());
        for f in found.iter().take(MAX_FUNCTIONS) {
            let row =
                gtk::Box::builder().spacing(8).margin_start(8).margin_end(8).margin_top(2).margin_bottom(2).build();
            let name = match f.name.as_str() {
                "" => "(anonymous)",
                "(program)" => "Browser (layout, painting, …)",
                "(garbage collector)" => "Garbage collector",
                name => name,
            };
            let label = super::code::line(name);
            label.set_hexpand(true);
            row.append(&label);
            if !f.url.is_empty() {
                row.append(&self.place_button(&f.url, f.line.max(0) as u32, f.column.max(0) as u32));
            }
            for time in [f.own, f.total] {
                let percent = if busy > 0.0 { time / busy * 100.0 } else { 0.0 };
                let label = gtk::Label::builder()
                    .label(milliseconds(time / 1000.0))
                    .tooltip_text(format!("{percent:.1} % of the busy time"))
                    .xalign(1.0)
                    .width_chars(9)
                    .css_classes(["caption", "numeric"])
                    .build();
                row.append(&label);
            }
            self.list.append(&gtk::ListBoxRow::builder().child(&row).activatable(false).selectable(false).build());
        }
    }
}

impl Drop for Performance {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> Value {
        let node = |id: i64, name: &str, children: Value| json!({"id": id, "callFrame": {"functionName": name, "url": "https://a.example/a.js", "lineNumber": 4}, "children": children});
        // root → a → b → a, and idle
        json!({"nodes": [node(1, "(root)", json!([2, 5])), node(2, "a", json!([3])), node(3, "b", json!([4])),
                         node(4, "a", json!([])), node(5, "(idle)", json!([]))],
               "samples": [2, 3, 4, 5, 5], "timeDeltas": [7, 1000, 2000, 3000, 4000]})
    }

    #[test]
    fn time_of_functions() {
        let (found, all) = functions(&profile());
        assert_eq!(all, 10000.0);
        let times: Vec<(&str, f64, f64)> = found.iter().map(|f| (f.name.as_str(), f.own, f.total)).collect();
        // (a calls itself: its time is not counted twice)
        assert_eq!(times, [("a", 4000.0, 6000.0), ("(idle)", 4000.0, 4000.0), ("b", 2000.0, 5000.0)]);
        assert_eq!(functions(&json!({})), (Vec::new(), 0.0));
    }

    #[gtk::test]
    fn figures_of_a_page() {
        adw::init().unwrap();
        let panel = Performance::new(Page::new(DevTools::without_page()), || {});
        let metrics = |time: f64, busy: f64| {
            HashMap::from([("Timestamp".into(), time), ("TaskDuration".into(), busy), ("Nodes".into(), 12.0)])
        };
        panel.show_metrics(metrics(1.0, 0.5));
        assert_eq!((panel.live[0].label().as_str(), panel.live[2].label().as_str()), ("–", "12"));
        panel.show_metrics(metrics(3.0, 1.0));
        assert_eq!(panel.live[0].label(), "25 %");
        panel.show_times(&json!({"answer": 12.34, "loaded": 1500, "ready": 0, "shift": 0.1}));
        let times: Vec<_> = panel.times.iter().map(|l| l.label().to_string()).collect();
        assert_eq!(times, ["12.3 ms", "–", "–", "–", "1.50 s", "0.100"]);
        panel.show_profile(&profile());
        assert!(crate::test_widgets::has(&panel.list, "a.js:5"));
        panel.show_line(trace::read(&trace::tests::recording()));
        assert_eq!(panel.summary.label(), "Busy for 80.0 ms of 120.0 ms");
        assert!(crate::test_widgets::has(&panel.tasks, "80.0 ms at 10.0 ms  (anonymous)"));
        panel.show_call(Some((0, 1)));
        assert!(crate::test_widgets::has(&panel.chosen, "Function Call: go"));
        assert!(crate::test_widgets::has(&panel.chosen, "a.js:3"));
        panel.show_line(Timeline::default());
        assert_eq!(panel.summary.label(), "The page did nothing meanwhile.");
        // no page to record
        panel.record.set_active(true);
        assert!(!panel.record.is_active());
    }
}
