//! The Memory panel: how much the page’s JavaScript holds now, and
//! snapshots of what it is: how many objects of each kind, and how many
//! more than in the snapshot before (what a page leaks grows). Of each
//! object it tells what keeps it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gtk::prelude::*;
use gtk::{gio, glib};
use serde_json::{Value, json};
use surf_engine::DevTools;

use super::heap::{Heap, Held, Kinds};
use super::page::{Frame, Page};
use super::{network, remote};

/// Kinds of objects listed, those that hold the most.
const MAX_KINDS: usize = 300;
/// Objects listed of a kind, those that keep the most.
const MAX_OBJECTS: usize = 100;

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
    page: Rc<Page>,
    /// Whose memory it is: the page's, a frame's, a worker's.
    whose: gtk::DropDown,
    whose_names: gtk::StringList,
    heap: RefCell<Option<Arc<Heap>>>,
    details: gtk::Box,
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
    pub fn new(page: Rc<Page>) -> Rc<Self> {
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
            .label("A snapshot lists what the page’s JavaScript holds. Take another later to see what grew.")
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label"])
            .build();
        let filter = gtk::SearchEntry::builder().placeholder_text("Filter").visible(false).build();
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Single)
            .css_classes(["boxed-list"])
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
        let whose_names = gtk::StringList::new(&["Page"]);
        let whose = gtk::DropDown::builder()
            .model(&whose_names)
            .factory(&super::sources::file_factory())
            .visible(false)
            .build();
        super::name(&whose, "Whose Memory");
        content.append(&whose);
        content.append(&usage);
        content.append(&super::row(&buttons));
        content.append(&summary);
        content.append(&filter);
        content.append(&list);
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        let scroller = gtk::ScrolledWindow::builder().child(&content).vexpand(true);
        // the objects of the kind chosen, and what keeps the one chosen
        let details = gtk::Box::builder().orientation(gtk::Orientation::Vertical).visible(false).build();
        root.append(&super::split(&scroller.hscrollbar_policy(gtk::PolicyType::Never).build(), &details, 50));

        let memory = Rc::new(Self {
            root,
            page,
            whose,
            whose_names,
            heap: RefCell::default(),
            details,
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
            m.session().call("HeapProfiler.collectGarbage", json!({}), move |_| {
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
        let weak = Rc::downgrade(&memory);
        memory.whose.connect_selected_notify(move |_| {
            if let Some(m) = weak.upgrade() {
                // (another's objects are nothing to compare with)
                m.now.borrow_mut().clear();
                m.before.take();
                m.measure();
            }
        });
        let weak = Rc::downgrade(&memory);
        memory.list.connect_row_selected(move |_, row| {
            if let (Some(m), Some(row)) = (weak.upgrade(), row) {
                m.show_objects(&row.widget_name());
            }
        });
        memory
    }

    fn session(&self) -> Rc<DevTools> {
        let frames = self.page.frames();
        let frame = (self.whose.selected() as usize).checked_sub(1).and_then(|at| frames.get(at));
        frame.map_or_else(|| self.page.session.clone(), |f| f.session.clone())
    }

    pub fn attached(&self, frame: &Frame) {
        let kind = if frame.worker { "Worker" } else { "Frame" };
        self.whose_names.append(&format!("{kind}: {}", network::name_of(&frame.url.borrow())));
        self.whose.set_visible(true);
    }

    /// (`at`: which one it was)
    pub fn detached(&self, at: usize) {
        self.whose_names.remove(at as u32 + 1);
        self.whose.set_visible(self.whose_names.n_items() > 1);
    }

    fn measure(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.session().call("Runtime.getHeapUsage", json!({}), move |r| {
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
        self.session().call("HeapProfiler.takeHeapSnapshot", params, move |r| {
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
                let found =
                    gio::spawn_blocking(move || Heap::read(&text)).await.unwrap_or_else(|_| Err("failed".into()));
                if let Some(m) = weak.upgrade() {
                    m.done(found);
                }
            });
        });
    }

    fn done(self: &Rc<Self>, found: Result<Heap, String>) {
        self.take.set_sensitive(true);
        self.save.set_sensitive(!self.last.borrow().is_empty());
        match found {
            Ok(found) => {
                let old = self.now.replace(found.kinds());
                *self.heap.borrow_mut() = Some(Arc::new(found));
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
                gtk::Box::builder().spacing(6).margin_start(12).margin_end(12).margin_top(3).margin_bottom(3).build();
            let label = super::code::line(if kind.is_empty() { "(no name)" } else { kind });
            label.set_hexpand(true);
            row.append(&label);
            let old = before.as_ref().map(|b| b.get(kind).copied().unwrap_or_default());
            let grown = old.map(|old| change(held.count, old.count)).unwrap_or_default();
            for (text, width) in [(grown, 7), (held.count.to_string(), 8), (network::size_text(held.bytes as f64), 9)] {
                let label = gtk::Label::builder().label(text).xalign(1.0).width_chars(width);
                row.append(&label.css_classes(["caption", "numeric"]).build());
            }
            let list_row = gtk::ListBoxRow::builder().child(&row).tooltip_text("Show What Keeps Them").build();
            list_row.set_widget_name(kind);
            self.list.append(&list_row);
        }
        self.details.set_visible(false);
    }

    /// The objects of a kind, below; and of the one chosen what keeps it.
    fn show_objects(self: &Rc<Self>, kind: &str) {
        let Some(heap) = self.heap.borrow().clone() else { return };
        while let Some(c) = self.details.first_child() {
            self.details.remove(&c);
        }
        let objects = heap.objects(kind, MAX_OBJECTS);
        let bar = gtk::Box::builder().spacing(6).margin_start(12).margin_end(6).margin_top(6).build();
        let title = super::code::line(kind);
        title.set_hexpand(true);
        title.add_css_class("heading");
        bar.append(&title);
        let close = crate::ui::icon_button("window-close-symbolic", "Close");
        close.add_css_class("flat");
        let weak = Rc::downgrade(self);
        close.connect_clicked(move |_| {
            if let Some(m) = weak.upgrade() {
                m.details.set_visible(false);
                m.list.unselect_all();
            }
        });
        bar.append(&close);
        self.details.append(&bar);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(12)
            .build();
        for object in objects {
            let row = gtk::Box::builder().spacing(6).build();
            let label = super::code::line(&format!("{} @{}", object.name, object.id));
            label.set_hexpand(true);
            row.append(&label);
            let keeps = network::size_text(object.retained as f64);
            let size =
                gtk::Label::builder().label(format!("keeps {keeps}")).css_classes(["caption", "numeric"]).build();
            size.set_tooltip_text(Some(&format!("{} itself", network::size_text(object.size as f64))));
            row.append(&size);
            let ways = gtk::Box::builder().orientation(gtk::Orientation::Vertical).margin_start(18).build();
            let expander = gtk::Expander::builder().label_widget(&row).child(&ways).build();
            row.set_hexpand(true);
            let (weak, heap) = (Rc::downgrade(self), heap.clone());
            expander.connect_expanded_notify(move |_| {
                if let Some(m) = weak.upgrade().filter(|_| ways.first_child().is_none()) {
                    m.show_ways(&ways, &heap, object.at, object.id);
                }
            });
            content.append(&expander);
        }
        let scroller = gtk::ScrolledWindow::builder().child(&content).vexpand(true);
        self.details.append(&scroller.hscrollbar_policy(gtk::PolicyType::Never).build());
        self.details.set_visible(true);
    }

    fn show_ways(&self, ways: &gtk::Box, heap: &Heap, at: usize, id: u64) {
        let way = heap.kept_by(at);
        if way.is_empty() {
            ways.append(&super::code::line("Nothing: it goes with the next collection"));
        }
        for (how, who) in way {
            let line = super::code::line(&format!("{how} of {who}"));
            line.set_tooltip_text(Some(&format!("{how} of {who}")));
            ways.append(&line);
        }
        // itself, as it is now
        let (session, ways) = (self.session(), ways.downgrade());
        let params = json!({ "objectId": id.to_string(), "objectGroup": "heap" });
        session.clone().call("HeapProfiler.getObjectByHeapObjectId", params, move |r| {
            if let (Some(ways), Ok(r)) = (ways.upgrade(), r) {
                ways.prepend(&remote::widget(&session, None, &r["result"], true));
            }
        });
    }

    fn save(&self) {
        super::save_file(&self.root, "page.heapsnapshot", self.last.borrow().as_bytes().to_vec());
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

    #[test]
    fn changes() {
        assert_eq!((change(3, 1), change(1, 3), change(1, 1)), ("+2".into(), "−2".into(), String::new()));
    }

    #[gtk::test]
    fn two_snapshots() {
        adw::init().unwrap();
        let memory = Memory::new(Page::new(DevTools::without_page()));
        memory.on_event("HeapProfiler.addHeapSnapshotChunk", &json!({"chunk": "nobody asked"}));
        let page = super::super::heap::tests::page();
        memory.done(Heap::read(&page));
        assert!(memory.summary.label().starts_with("8 objects") && !memory.summary.label().contains("before"));
        memory.now.borrow_mut().get_mut("Leaked").unwrap().count = 0;
        memory.done(Heap::read(&page));
        assert!(memory.summary.label().contains("(before: 6 objects"));
        assert!(crate::test_widgets::has(&memory.list, "+2"));
        memory.show_objects("Leaked");
        assert!(crate::test_widgets::has(&memory.details, "Leaked @9") && memory.details.is_visible());
        let ways = gtk::Box::builder().build();
        let heap = memory.heap.borrow().clone().unwrap();
        memory.show_ways(&ways, &heap, heap.objects("Leaked", 1)[0].at, 9);
        assert!(crate::test_widgets::has(&ways, ".cache of Window"));
        memory.filter.set_text("nothing like it");
        memory.show();
        assert!(!memory.list.is_visible());
        // no page: it says why, and can be asked again
        memory.take.emit_clicked();
        assert!(memory.summary.label().starts_with("No snapshot") && memory.take.is_sensitive());
    }
}
