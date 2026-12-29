//! The Memory panel: how much the page's JavaScript holds now, and
//! snapshots of what it is: how many objects of each kind, and how many
//! more than in the snapshot before (what a page leaks grows).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gtk::prelude::*;
use gtk::{gio, glib};
use serde::Deserialize;
use serde_json::{Value, json};
use surf_engine::DevTools;

use super::network;

/// Kinds of objects listed, those that hold the most.
const MAX_KINDS: usize = 300;

/// V8's heap snapshot, as far as it is read here.
#[derive(Deserialize)]
struct Snapshot {
    snapshot: Head,
    /// A row of numbers for each object, one after the other.
    nodes: Vec<u64>,
    strings: Vec<String>,
}

#[derive(Deserialize)]
struct Head {
    meta: Meta,
}

#[derive(Deserialize)]
struct Meta {
    node_fields: Vec<String>,
    /// For the first field the names of its values, for others a word.
    node_types: Vec<Value>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Held {
    count: i64,
    bytes: i64,
}

type Kinds = HashMap<String, Held>;

/// How many objects of each kind a snapshot has, and how large they are.
fn kinds(text: &str) -> Result<Kinds, String> {
    let s: Snapshot = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let field = |name: &str| s.snapshot.meta.node_fields.iter().position(|f| f == name);
    let (Some(kind), Some(name), Some(size)) = (field("type"), field("name"), field("self_size")) else {
        return Err("an unknown kind of snapshot".into());
    };
    let types: Vec<&str> = s
        .snapshot
        .meta
        .node_types
        .get(kind)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|t| t.as_str().unwrap_or(""))
        .collect();
    let mut found = Kinds::new();
    for node in s.nodes.chunks_exact(s.snapshot.meta.node_fields.len().max(1)) {
        let label = match types.get(node[kind] as usize).copied().unwrap_or("") {
            "object" | "native" => s.strings.get(node[name] as usize).map_or("", String::as_str),
            "string" | "concatenated string" | "sliced string" => "(text)",
            "closure" => "(functions)",
            "array" => "(arrays)",
            "code" => "(compiled code)",
            "number" | "heap number" => "(numbers)",
            "regexp" => "(regular expressions)",
            _ => "(internal)",
        };
        // (`<div class="…">`: by their tag)
        let label = match label.split_once(' ') {
            Some((tag, _)) if tag.starts_with('<') => format!("{tag}>"),
            _ => label.to_string(),
        };
        let held = found.entry(label).or_default();
        held.count += 1;
        held.bytes += node[size] as i64;
    }
    Ok(found)
}

/// "+12", "−3", or nothing.
fn change(now: i64, before: i64) -> String {
    match now - before {
        0 => String::new(),
        n if n > 0 => format!("+{n}"),
        n => format!("−{}", -n),
    }
}

pub(crate) struct Memory {
    pub root: gtk::Box,
    session: Rc<DevTools>,
    usage: gtk::Label,
    take: gtk::Button,
    save: gtk::Button,
    summary: gtk::Label,
    filter: gtk::SearchEntry,
    list: gtk::ListBox,
    /// The snapshot being sent, in parts; None when none is.
    parts: RefCell<Option<String>>,
    /// The last one, to save.
    last: RefCell<Arc<String>>,
    /// What was in it, and in the one before.
    now: RefCell<Kinds>,
    before: RefCell<Option<Kinds>>,
    timer: Cell<Option<glib::SourceId>>,
}

impl Memory {
    pub fn new(session: Rc<DevTools>) -> Rc<Self> {
        let usage = gtk::Label::builder().label("–").xalign(0.0).css_classes(["title-2", "numeric"]).build();
        let take = gtk::Button::builder().label("Take Snapshot").css_classes(["suggested-action"]).build();
        let collect = gtk::Button::builder().label("Collect Garbage").build();
        let save = crate::ui::icon_button("document-save-symbolic", "Save Snapshot…");
        save.set_sensitive(false);
        let buttons = gtk::Box::builder().spacing(6).build();
        for b in [&take, &collect, &save] {
            buttons.append(b);
        }
        let summary = gtk::Label::builder()
            .label("A snapshot lists what the page's JavaScript holds. Take another later to see what grew.")
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label"])
            .build();
        let filter = gtk::SearchEntry::builder().placeholder_text("Filter").visible(false).build();
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["card"])
            .visible(false)
            .build();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_start(12)
            .margin_end(12)
            .margin_top(12)
            .margin_bottom(12)
            .build();
        content.append(&usage);
        content.append(&super::row(&buttons));
        content.append(&summary);
        content.append(&filter);
        content.append(&list);
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        let scroller = gtk::ScrolledWindow::builder().child(&content).vexpand(true);
        root.append(&scroller.hscrollbar_policy(gtk::PolicyType::Never).build());

        let memory = Rc::new(Self {
            root,
            session,
            usage,
            take,
            save,
            summary,
            filter,
            list,
            parts: RefCell::default(),
            last: RefCell::default(),
            now: RefCell::default(),
            before: RefCell::default(),
            timer: Cell::new(None),
        });
        let weak = Rc::downgrade(&memory);
        memory.root.connect_map(move |_| {
            let Some(m) = weak.upgrade() else { return };
            m.measure();
            let weak = weak.clone();
            let timer = glib::timeout_add_seconds_local(1, move || match weak.upgrade() {
                Some(m) => {
                    m.measure();
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            });
            if let Some(old) = m.timer.replace(Some(timer)) {
                old.remove();
            }
        });
        let weak = Rc::downgrade(&memory);
        memory.root.connect_unmap(move |_| {
            if let Some(timer) = weak.upgrade().and_then(|m| m.timer.take()) {
                timer.remove();
            }
        });
        let weak = Rc::downgrade(&memory);
        memory.take.connect_clicked(move |_| {
            if let Some(m) = weak.upgrade() {
                m.snapshot();
            }
        });
        let weak = Rc::downgrade(&memory);
        collect.connect_clicked(move |_| {
            let Some(m) = weak.upgrade() else { return };
            let weak = weak.clone();
            m.session.call("HeapProfiler.collectGarbage", json!({}), move |_| {
                if let Some(m) = weak.upgrade() {
                    m.measure();
                }
            });
        });
        let weak = Rc::downgrade(&memory);
        memory.save.connect_clicked(move |_| {
            if let Some(m) = weak.upgrade() {
                m.save();
            }
        });
        let weak = Rc::downgrade(&memory);
        memory.filter.connect_search_changed(move |_| {
            if let Some(m) = weak.upgrade() {
                m.show();
            }
        });
        memory
    }

    fn measure(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.session.call("Runtime.getHeapUsage", json!({}), move |r| {
            let (Some(m), Ok(r)) = (weak.upgrade(), r) else { return };
            let of = |key: &str| network::size_text(r.get(key).and_then(Value::as_f64).unwrap_or(0.0));
            m.usage.set_label(&format!("{} of {}", of("usedSize"), of("totalSize")));
        });
    }

    fn snapshot(self: &Rc<Self>) {
        self.take.set_sensitive(false);
        self.summary.set_label("Taking a snapshot…");
        *self.parts.borrow_mut() = Some(String::new());
        let weak = Rc::downgrade(self);
        let params = json!({ "reportProgress": false });
        self.session.call("HeapProfiler.takeHeapSnapshot", params, move |r| {
            let Some(m) = weak.upgrade() else { return };
            let text = m.parts.take().unwrap_or_default();
            if let Err(e) = r {
                return m.done(Err(e));
            }
            let text = Arc::new(text);
            *m.last.borrow_mut() = text.clone();
            // (tens of megabytes: not on the thread the windows are on)
            let weak = Rc::downgrade(&m);
            glib::spawn_future_local(async move {
                let found = gio::spawn_blocking(move || kinds(&text)).await.unwrap_or_else(|_| Err("failed".into()));
                if let Some(m) = weak.upgrade() {
                    m.done(found);
                }
            });
        });
    }

    fn done(&self, found: Result<Kinds, String>) {
        self.take.set_sensitive(true);
        self.save.set_sensitive(!self.last.borrow().is_empty());
        match found {
            Ok(found) => {
                let old = self.now.replace(found);
                *self.before.borrow_mut() = Some(old).filter(|o| !o.is_empty());
                self.show();
            }
            Err(e) => self.summary.set_label(&format!("No snapshot: {e}")),
        }
    }

    fn show(&self) {
        let (now, before) = (self.now.borrow(), self.before.borrow());
        let total = |kinds: &Kinds| {
            let bytes: i64 = kinds.values().map(|h| h.bytes).sum();
            (kinds.values().map(|h| h.count).sum::<i64>(), network::size_text(bytes as f64))
        };
        let (count, bytes) = total(&now);
        let mut text = format!("{count} objects, {bytes}");
        if let Some(before) = &*before {
            let (count, bytes) = total(before);
            text.push_str(&format!(" (before: {count} objects, {bytes})"));
        }
        self.summary.set_label(&text);
        let words = self.filter.text().to_lowercase();
        let mut rows: Vec<(&String, &Held)> = now.iter().filter(|(k, _)| k.to_lowercase().contains(&words)).collect();
        rows.sort_by(|a, b| b.1.bytes.cmp(&a.1.bytes).then(a.0.cmp(b.0)));
        self.filter.set_visible(true);
        self.list.set_visible(!rows.is_empty());
        self.list.remove_all();
        for (kind, held) in rows.into_iter().take(MAX_KINDS) {
            let row =
                gtk::Box::builder().spacing(8).margin_start(8).margin_end(8).margin_top(2).margin_bottom(2).build();
            let label = super::code::line(if kind.is_empty() { "(no name)" } else { kind });
            label.set_hexpand(true);
            row.append(&label);
            let old = before.as_ref().map(|b| b.get(kind).copied().unwrap_or_default());
            let grown = old.map(|old| change(held.count, old.count)).unwrap_or_default();
            for (text, width) in [(grown, 7), (held.count.to_string(), 8), (network::size_text(held.bytes as f64), 9)] {
                let label = gtk::Label::builder().label(text).xalign(1.0).width_chars(width);
                row.append(&label.css_classes(["caption", "numeric"]).build());
            }
            self.list.append(&gtk::ListBoxRow::builder().child(&row).activatable(false).build());
        }
    }

    fn save(&self) {
        let dialog =
            gtk::FileDialog::builder().title("Save Snapshot").modal(true).initial_name("page.heapsnapshot").build();
        let text = self.last.borrow().clone();
        let window = self.root.root().and_downcast::<gtk::Window>();
        let summary = self.summary.downgrade();
        dialog.save(window.as_ref(), gio::Cancellable::NONE, move |file| {
            let Some(path) = file.ok().and_then(|f| f.path()) else { return };
            glib::spawn_future_local(async move {
                let saved = gio::spawn_blocking(move || std::fs::write(path, text.as_bytes())).await;
                if let (Ok(Err(e)), Some(summary)) = (saved, summary.upgrade()) {
                    summary.set_label(&format!("Not saved: {e}"));
                }
            });
        });
    }

    pub fn on_event(&self, method: &str, p: &Value) {
        if method == "HeapProfiler.addHeapSnapshotChunk"
            && let (Some(text), Some(part)) = (&mut *self.parts.borrow_mut(), p.get("chunk").and_then(Value::as_str))
        {
            text.push_str(part);
        }
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(things: usize) -> String {
        let mut nodes = vec![0, 1, 1, 100, 0, 1, 2, 2, 30, 0, 2, 3, 3, 8, 0];
        for i in 0..things {
            nodes.extend([1, 0, 10 + i, 16, 0]);
        }
        json!({"snapshot": {"meta": {"node_fields": ["type", "name", "id", "self_size", "edge_count"],
                                     "node_types": [["hidden", "object", "string"], "string", "number", "number", "number"]}},
               "nodes": nodes, "edges": [1, 2, 3], "strings": ["Thing", "x", "<div class=\"a\">", "text"]})
        .to_string()
    }

    #[test]
    fn what_a_snapshot_holds() {
        let found = kinds(&snapshot(3)).unwrap();
        assert_eq!(found["Thing"], Held { count: 3, bytes: 48 });
        assert_eq!(found["<div>"], Held { count: 1, bytes: 30 });
        assert_eq!((found["(text)"].bytes, found["(internal)"].bytes), (8, 100));
        assert!(kinds("{}").is_err());
        assert!(
            kinds(r#"{"snapshot": {"meta": {"node_fields": [], "node_types": []}}, "nodes": [], "strings": []}"#)
                .is_err()
        );
        assert_eq!((change(3, 1), change(1, 3), change(1, 1)), ("+2".into(), "−2".into(), String::new()));
    }

    #[gtk::test]
    fn two_snapshots() {
        adw::init().unwrap();
        let memory = Memory::new(Rc::new(DevTools::without_page()));
        memory.on_event("HeapProfiler.addHeapSnapshotChunk", &json!({"chunk": "nobody asked"}));
        memory.done(kinds(&snapshot(3)));
        assert!(memory.summary.label().starts_with("6 objects") && !memory.summary.label().contains("before"));
        memory.done(kinds(&snapshot(5)));
        assert!(memory.summary.label().contains("(before: 6 objects"));
        assert!(crate::test_widgets::has(&memory.list, "+2"));
        memory.filter.set_text("nothing like it");
        memory.show();
        assert!(!memory.list.is_visible());
        // no page: it says why, and can be asked again
        memory.take.emit_clicked();
        assert!(memory.summary.label().starts_with("No snapshot") && memory.take.is_sensitive());
    }
}
