//! What the page can pause on besides lines: requests, events, and changes
//! to an element. A part of the Sources panel; Elements adds the elements.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use gtk::prelude::*;
use serde_json::{Value, json};
use surf_engine::DevTools;

use super::code::line as line_label;
use super::page::Page;

/// Events by what they are about, as Chromium calls them. Those with a dot
/// or below "Scripts" are no events of elements but what scripts do.
const EVENTS: [(&str, &[&str]); 9] = [
    (
        "Mouse",
        &["click", "dblclick", "auxclick", "contextmenu", "mousedown", "mouseup", "mousemove", "mouseover", "wheel"],
    ),
    (
        "Pointer and Touch",
        &["pointerdown", "pointerup", "pointermove", "pointercancel", "touchstart", "touchmove", "touchend"],
    ),
    ("Keyboard", &["keydown", "keyup", "beforeinput", "input"]),
    ("Forms", &["submit", "change", "focus", "blur", "invalid", "reset"]),
    ("Clipboard and Dragging", &["copy", "cut", "paste", "dragstart", "dragover", "drop"]),
    (
        "Page",
        &["DOMContentLoaded", "load", "beforeunload", "pagehide", "visibilitychange", "scroll", "resize", "message"],
    ),
    ("History", &["popstate", "hashchange"]),
    ("Media", &["play", "pause", "ended", "error"]),
    (
        SCRIPTS,
        &[
            "scriptFirstStatement",
            "setTimeout.callback",
            "setInterval.callback",
            "requestAnimationFrame.callback",
            "Element.setInnerHTML",
        ],
    ),
];
const SCRIPTS: &str = "Scripts";

/// What a script does, in words.
fn event_name(event: &str) -> &str {
    match event {
        "scriptFirstStatement" => "A script starts",
        "setTimeout.callback" => "setTimeout runs",
        "setInterval.callback" => "setInterval runs",
        "requestAnimationFrame.callback" => "An animation frame runs",
        "Element.setInnerHTML" => "innerHTML is set",
        event => event,
    }
}

/// What can happen to an element.
pub(crate) const CHANGES: [(&str, &str); 3] = [
    ("subtree-modified", "Something in It Changes"),
    ("attribute-modified", "Its Attributes Change"),
    ("node-removed", "It Is Removed"),
];

#[derive(Clone)]
enum What {
    /// A part of its address; all of them when empty.
    Request(String),
    Element {
        session: Rc<DevTools>,
        node: i64,
        change: &'static str,
        name: String,
    },
}

impl What {
    fn text(&self) -> String {
        match self {
            Self::Request(part) if part.is_empty() => "Any request".into(),
            Self::Request(part) => format!("Requests with {part}"),
            Self::Element { change, name, .. } => {
                let what = match *change {
                    "subtree-modified" => "changes in",
                    "attribute-modified" => "attributes of",
                    _ => "removal of",
                };
                format!("{what} {name}")
            }
        }
    }
}

pub(crate) struct Pauses {
    pub root: gtk::Box,
    page: Rc<Page>,
    list: gtk::ListBox,
    set: RefCell<Vec<What>>,
    events: RefCell<BTreeSet<(bool, &'static str)>>,
    checks: RefCell<Vec<gtk::CheckButton>>,
    events_button: gtk::MenuButton,
}

/// Why the page is paused, when it is for one of these.
pub(crate) fn reason(p: &Value) -> Option<String> {
    let data = &p["data"];
    match p["reason"].as_str()? {
        "XHR" => Some(format!("Paused on a request: {}", data["url"].as_str().unwrap_or(""))),
        "EventListener" | "instrumentation" => {
            let event = data["eventName"].as_str().unwrap_or("");
            let event = event.split_once(':').map_or(event, |(_, event)| event);
            Some(format!("Paused on event: {}", event_name(event)))
        }
        "DOM" => Some(
            match data["type"].as_str().unwrap_or("") {
                "attribute-modified" => "Paused: an element’s attribute changes",
                "node-removed" => "Paused: an element is removed",
                _ => "Paused: something in an element changes",
            }
            .into(),
        ),
        _ => None,
    }
}

fn tell_event(session: &DevTools, (script, event): (bool, &str), on: bool) {
    let domain = if script { "EventBreakpoints" } else { "DOMDebugger" };
    let kind = if script { "Instrumentation" } else { "EventListener" };
    let verb = if on { "set" } else { "remove" };
    session.send(&format!("{domain}.{verb}{kind}Breakpoint"), json!({ "eventName": event }));
}

impl Pauses {
    pub fn new(page: Rc<Page>) -> Rc<Self> {
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        list.set_visible(false);
        let entry = gtk::Entry::builder().placeholder_text("Part of a Request’s Address").hexpand(true).build();
        entry.set_width_chars(6);
        let add = crate::ui::icon_button("list-add-symbolic", "Pause on These Requests");
        let events_button = gtk::MenuButton::builder().label("Events").build();
        super::name(&events_button, "Events to Pause On");
        let bar = gtk::Box::builder().spacing(6).build();
        bar.append(&entry);
        bar.append(&add);
        bar.append(&events_button);
        root.append(&bar);
        root.append(&list);
        let pauses = Rc::new(Self {
            root,
            page,
            list,
            set: RefCell::default(),
            events: RefCell::default(),
            checks: RefCell::default(),
            events_button,
        });
        let content = crate::ui::popover_content(-1);
        for (group, events) in EVENTS {
            let inside = gtk::Box::builder().orientation(gtk::Orientation::Vertical).margin_start(18).build();
            for event in events {
                let check = gtk::CheckButton::with_label(event_name(event));
                let weak = Rc::downgrade(&pauses);
                let key = (group == SCRIPTS, *event);
                check.connect_toggled(move |c| {
                    if let Some(p) = weak.upgrade() {
                        p.set_event(key, c.is_active());
                    }
                });
                inside.append(&check);
                pauses.checks.borrow_mut().push(check);
            }
            content.append(&gtk::Expander::builder().label(group).child(&inside).build());
        }
        let scroller = gtk::ScrolledWindow::builder()
            .child(&content)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(360)
            .build();
        pauses.events_button.set_popover(Some(&gtk::Popover::builder().child(&scroller).build()));
        let (weak, e) = (Rc::downgrade(&pauses), entry.clone());
        let ask = move || {
            if let Some(p) = weak.upgrade() {
                p.add_request(e.text().trim());
                e.set_text("");
            }
        };
        let a = ask.clone();
        entry.connect_activate(move |_| a());
        add.connect_clicked(move |_| ask());
        pauses
    }

    fn set_event(&self, event: (bool, &'static str), on: bool) {
        let mut events = self.events.borrow_mut();
        if on {
            events.insert(event)
        } else {
            events.remove(&event)
        };
        let count = events.len();
        self.events_button.set_label(&if count == 0 { "Events".into() } else { format!("Events ({count})") });
        self.page.all().iter().for_each(|s| tell_event(s, event, on));
    }

    fn add_request(self: &Rc<Self>, part: &str) {
        let there = |w: &What| matches!(w, What::Request(p) if p == part);
        if self.set.borrow().iter().any(there) {
            return;
        }
        let params = json!({ "url": part });
        self.page.all().iter().for_each(|s| s.send("DOMDebugger.setXHRBreakpoint", params.clone()));
        self.set.borrow_mut().push(What::Request(part.into()));
        self.show();
    }

    /// Pauses when that happens to an element, or no longer when it did.
    pub fn toggle_element(self: &Rc<Self>, session: &Rc<DevTools>, node: i64, change: &str, name: &str) {
        let Some((change, _)) = CHANGES.iter().find(|c| c.0 == change) else { return };
        let same = |w: &What| {
            matches!(w, What::Element { session: s, node: n, change: c, .. }
                if s.id() == session.id() && *n == node && c == change)
        };
        let there = self.set.borrow().iter().position(same);
        if let Some(at) = there {
            return self.remove(at);
        }
        let params = json!({ "nodeId": node, "type": change });
        session.send("DOMDebugger.setDOMBreakpoint", params);
        self.set.borrow_mut().push(What::Element { session: session.clone(), node, change, name: name.into() });
        self.show();
    }

    fn remove(self: &Rc<Self>, at: usize) {
        match self.set.borrow_mut().remove(at) {
            What::Request(part) => {
                let params = json!({ "url": part });
                self.page.all().iter().for_each(|s| s.send("DOMDebugger.removeXHRBreakpoint", params.clone()));
            }
            What::Element { session, node, change, .. } => {
                session.send("DOMDebugger.removeDOMBreakpoint", json!({ "nodeId": node, "type": change }));
            }
        }
        self.show();
    }

    fn show(self: &Rc<Self>) {
        super::empty(&self.list);
        let set = self.set.borrow();
        self.list.set_visible(!set.is_empty());
        for (at, what) in set.iter().enumerate() {
            let row = gtk::Box::builder().spacing(6).margin_start(12).margin_end(3).build();
            let label = line_label(&what.text());
            label.set_hexpand(true);
            row.append(&label);
            let remove = crate::ui::row_button("user-trash-symbolic", "Do Not Pause on This");
            let weak = Rc::downgrade(self);
            remove.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.remove(at);
                }
            });
            row.append(&remove);
            self.list.append(&gtk::ListBoxRow::builder().child(&row).activatable(false).build());
        }
    }

    /// A frame or worker that came pauses on the same.
    pub fn attached(&self, session: &DevTools) {
        self.events.borrow().iter().for_each(|e| tell_event(session, *e, true));
        for what in &*self.set.borrow() {
            if let What::Request(part) = what {
                session.send("DOMDebugger.setXHRBreakpoint", json!({ "url": part }));
            }
        }
    }

    /// The elements of a session are gone.
    pub fn left(self: &Rc<Self>, session: &DevTools) {
        let gone = |w: &What| matches!(w, What::Element { session: s, .. } if s.id() == session.id());
        let any = self.set.borrow().iter().any(gone);
        if any {
            self.set.borrow_mut().retain(|w| !gone(w));
            self.show();
        }
    }

    /// Before the panel goes.
    pub fn forget(self: &Rc<Self>) {
        for (script, event) in self.events.take() {
            self.page.all().iter().for_each(|s| tell_event(s, (script, event), false));
        }
        while !self.set.borrow().is_empty() {
            self.remove(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn why_it_pauses() {
        let of = |p: Value| reason(&p);
        assert_eq!(
            of(json!({"reason": "EventListener", "data": {"eventName": "listener:click"}})).unwrap(),
            "Paused on event: click"
        );
        assert_eq!(
            of(json!({"reason": "EventListener", "data": {"eventName": "instrumentation:setTimeout.callback"}}))
                .unwrap(),
            "Paused on event: setTimeout runs"
        );
        assert_eq!(of(json!({"reason": "XHR", "data": {"url": "/a"}})).unwrap(), "Paused on a request: /a");
        assert!(of(json!({"reason": "DOM", "data": {"type": "node-removed"}})).unwrap().contains("removed"));
        assert_eq!(of(json!({"reason": "other"})), None);
    }

    #[gtk::test]
    fn what_is_set() {
        adw::init().unwrap();
        let pauses = Pauses::new(Page::new(DevTools::without_page()));
        pauses.add_request("api");
        pauses.add_request("api");
        let session = pauses.page.session.clone();
        pauses.toggle_element(&session, 3, "node-removed", "<p>");
        assert_eq!(crate::test_widgets::texts(&pauses.list), ["Requests with api", "removal of <p>"]);
        pauses.toggle_element(&session, 3, "node-removed", "<p>");
        pauses.toggle_element(&session, 3, "subtree-modified", "<p>");
        pauses.left(&session);
        assert_eq!(crate::test_widgets::texts(&pauses.list), ["Requests with api"]);
        pauses.checks.borrow()[0].set_active(true);
        assert_eq!(pauses.events_button.label().unwrap(), "Events (1)");
        pauses.forget();
        assert!(pauses.set.borrow().is_empty() && !pauses.list.is_visible());
    }
}
