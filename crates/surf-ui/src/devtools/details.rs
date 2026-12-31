//! More about the element chosen in Elements: how large it is, what a screen
//! reader says of it, which events it listens to, and its properties.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use serde_json::{Value, json};
use surf_engine::DevTools;

use super::elements::Elements;
use super::remote;

/// Objects are let go of together, when another element is chosen.
const OBJECTS: &str = "details";

pub(crate) struct Details {
    pub root: gtk::ScrolledWindow,
    size: gtk::Label,
    accessibility: gtk::Label,
    listeners: gtk::Box,
    properties: gtk::Box,
    /// The element, not shown yet while the page is not looked at.
    chosen: RefCell<Option<(Rc<DevTools>, i64)>>,
    shown: Cell<bool>,
    /// Counts the elements: answers about an earlier one come too late.
    number: Cell<u32>,
}

/// "120 × 40, inside of it 100 × 20", by a box model.
fn size(model: &Value) -> String {
    let of = |v: &Value| v.as_f64().unwrap_or(0.0).round();
    let quad = |key: &str, a: usize, b: usize| of(&model[key][a]) - of(&model[key][b]);
    let (width, height) = (of(&model["width"]), of(&model["height"]));
    let mut text = format!("{width} × {height}");
    // (corners: from the top left one, clockwise)
    let inside = (quad("content", 2, 0), quad("content", 7, 1));
    if inside != (width, height) {
        text.push_str(&format!(", its content {} × {}", inside.0, inside.1));
    }
    let above = of(&model["border"][1]) - of(&model["margin"][1]);
    let right = of(&model["margin"][2]) - of(&model["border"][2]);
    let below = of(&model["margin"][5]) - of(&model["border"][5]);
    let left = of(&model["border"][0]) - of(&model["margin"][0]);
    if [above, right, below, left].iter().any(|m| *m != 0.0) {
        text.push_str(&format!("\nMargin {above} above, {right} right, {below} below, {left} left"));
    }
    text
}

/// What a screen reader gets to know.
fn spoken(node: &Value) -> String {
    let of = |v: &Value| match &v["value"] {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    if node["ignored"] == true {
        return "Left out for screen readers".into();
    }
    let mut lines = vec![format!("Role: {}", of(&node["role"]))];
    for (key, title) in [("name", "Name"), ("description", "Description"), ("value", "Value")] {
        let text = of(&node[key]);
        if !text.is_empty() {
            lines.push(format!("{title}: {text}"));
        } else if key == "name" {
            lines.push("No name".into());
        }
    }
    for p in node["properties"].as_array().into_iter().flatten() {
        lines.push(format!("{}: {}", p["name"].as_str().unwrap_or(""), of(&p["value"])));
    }
    lines.join("\n")
}

fn clear(parent: &gtk::Box) {
    while let Some(c) = parent.first_child() {
        parent.remove(&c);
    }
}

impl Details {
    pub fn new(elements: &Elements) -> Rc<Self> {
        let text = || {
            gtk::Label::builder()
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .selectable(true)
                .build()
        };
        let list = || gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).build();
        let (size, accessibility, listeners, properties) = (text(), text(), list(), list());
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_start(8)
            .margin_end(8)
            .margin_top(8)
            .margin_bottom(8)
            .build();
        let parts: [(&str, &gtk::Widget); 4] = [
            ("Size", size.upcast_ref()),
            ("Accessibility", accessibility.upcast_ref()),
            ("Event Listeners", listeners.upcast_ref()),
            ("Properties", properties.upcast_ref()),
        ];
        for (title, part) in parts {
            content.append(&gtk::Label::builder().label(title).xalign(0.0).css_classes(["heading"]).build());
            content.append(part);
        }
        let root = gtk::ScrolledWindow::builder()
            .child(&content)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let details = Rc::new(Self {
            root,
            size,
            accessibility,
            listeners,
            properties,
            chosen: RefCell::default(),
            shown: Cell::new(false),
            number: Cell::new(0),
        });
        elements.side.add_titled(&details.root, Some("details"), "Details");
        let weak = Rc::downgrade(&details);
        elements.on_select.borrow_mut().push(Box::new(move |session, node| {
            if let Some(d) = weak.upgrade() {
                *d.chosen.borrow_mut() = Some((session.clone(), node));
                d.shown.set(false);
                if d.root.is_mapped() {
                    d.show();
                }
            }
        }));
        let weak = Rc::downgrade(&details);
        details.root.connect_map(move |_| {
            if let Some(d) = weak.upgrade() {
                d.show();
            }
        });
        details
    }

    fn show(self: &Rc<Self>) {
        let Some((session, node)) = self.chosen.borrow().clone() else { return };
        if self.shown.replace(true) {
            return;
        }
        let number = self.number.get() + 1;
        self.number.set(number);
        self.size.set_label("Not drawn");
        self.accessibility.set_label("");
        clear(&self.listeners);
        clear(&self.properties);
        session.send("Runtime.releaseObjectGroup", json!({ "objectGroup": OBJECTS }));
        let ask = |method: &str, params: Value, f: fn(&Self, &Rc<DevTools>, &Value)| {
            let (weak, from): (Weak<Self>, _) = (Rc::downgrade(self), session.clone());
            session.call(method, params, move |r| {
                if let (Some(d), Ok(r)) = (weak.upgrade(), r)
                    && d.number.get() == number
                {
                    f(&d, &from, &r);
                }
            });
        };
        ask("DOM.getBoxModel", json!({ "nodeId": node }), |d, _, r| d.size.set_label(&size(&r["model"])));
        ask("Accessibility.getPartialAXTree", json!({ "nodeId": node, "fetchRelatives": false }), |d, _, r| {
            d.accessibility.set_label(&spoken(&r["nodes"][0]));
        });
        let weak = Rc::downgrade(self);
        let from = session.clone();
        session.call("DOM.resolveNode", json!({ "nodeId": node, "objectGroup": OBJECTS }), move |r| {
            let (Some(d), Ok(r)) = (weak.upgrade(), r) else { return };
            if d.number.get() != number {
                return;
            }
            d.properties.append(&remote::widget(&from, None, &r["object"], true));
            let (weak, of) = (Rc::downgrade(&d), from.clone());
            let params = json!({ "objectId": r["object"]["objectId"] });
            from.call("DOMDebugger.getEventListeners", params, move |r| {
                if let (Some(d), Ok(r)) = (weak.upgrade(), r)
                    && d.number.get() == number
                {
                    d.show_listeners(&of, &r["listeners"]);
                }
            });
        });
    }

    fn show_listeners(&self, session: &Rc<DevTools>, listeners: &Value) {
        clear(&self.listeners);
        for l in listeners.as_array().into_iter().flatten() {
            let mut text = l["type"].as_str().unwrap_or("").to_string();
            for (key, says) in [("useCapture", "capture"), ("passive", "passive"), ("once", "once")] {
                if l[key] == true {
                    text.push_str(&format!(", {says}"));
                }
            }
            self.listeners.append(&super::code::line(&text));
            if l["handler"].is_object() {
                let handler = remote::widget(session, None, &l["handler"], true);
                handler.set_margin_start(18);
                self.listeners.append(&handler);
            }
        }
        if self.listeners.first_child().is_none() {
            let none = gtk::Label::builder().label("None of its own").xalign(0.0).css_classes(["dim-label"]);
            self.listeners.append(&none.build());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        let model = json!({"width": 120, "height": 40,
            "content": [15, 18, 115, 18, 115, 38, 15, 38], "border": [5, 8, 125, 8, 125, 48, 5, 48],
            "margin": [0, 0, 125, 0, 125, 50, 0, 50]});
        assert_eq!(size(&model), "120 × 40, its content 100 × 20\nMargin 8 above, 0 right, 2 below, 5 left");
    }

    #[test]
    fn what_is_spoken() {
        let node = json!({"role": {"value": "button"}, "name": {"value": "Send"},
            "properties": [{"name": "focusable", "value": {"value": true}}]});
        assert_eq!(spoken(&node), "Role: button\nName: Send\nfocusable: true");
        assert_eq!(spoken(&json!({"role": {"value": "link"}})), "Role: link\nNo name");
        assert_eq!(spoken(&json!({"ignored": true})), "Left out for screen readers");
    }
}
