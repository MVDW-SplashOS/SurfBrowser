//! JavaScript values as the DevTools protocol gives them (RemoteObject),
//! shown as Chrome's console shows them: `"text"`, `42`, `[1, 2, 3]`,
//! `{a: 1, b: "x"}`, with objects expandable into their properties.

use std::rc::Rc;

use gtk::prelude::*;
use serde_json::{Value, json};
use surf_engine::DevTools;

/// Most properties listed when an object is expanded.
const MAX_PROPERTIES: usize = 200;

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() > max {
        format!("{}…", text.chars().take(max).collect::<String>())
    } else {
        text.to_string()
    }
}

/// A primitive's text: strings quoted when `quote`.
fn primitive(o: &Value, quote: bool) -> String {
    match str_of(o, "type") {
        "string" => {
            let s = str_of(o, "value");
            if quote { format!("{:?}", s) } else { s.to_string() }
        }
        "undefined" => "undefined".into(),
        _ => {
            if let Some(u) = o.get("unserializableValue").and_then(Value::as_str) {
                return u.to_string();
            }
            match o.get("value") {
                Some(Value::Null) if str_of(o, "subtype") == "null" => "null".into(),
                Some(v) if !v.is_null() => v.to_string(),
                _ => str_of(o, "description").to_string(),
            }
        }
    }
}

/// An ObjectPreview: `[1, 2]` or `Name {a: 1, …}`.
fn preview(p: &Value) -> String {
    let props = p.get("properties").and_then(Value::as_array).cloned().unwrap_or_default();
    let overflow = p.get("overflow").and_then(Value::as_bool).unwrap_or(false);
    let value = |prop: &Value| match str_of(prop, "type") {
        "string" => format!("{:?}", str_of(prop, "value")),
        "object" if str_of(prop, "subtype") == "null" => "null".into(),
        "object" => str_of(prop, "value").to_string(),
        "function" => "ƒ".into(),
        _ => str_of(prop, "value").to_string(),
    };
    let mut parts: Vec<String> = Vec::new();
    let array = matches!(str_of(p, "subtype"), "array" | "typedarray");
    for prop in &props {
        if array && str_of(prop, "name").parse::<usize>().is_ok() {
            parts.push(value(prop));
        } else {
            parts.push(format!("{}: {}", str_of(prop, "name"), value(prop)));
        }
    }
    if overflow {
        parts.push("…".into());
    }
    let body = parts.join(", ");
    let description = str_of(p, "description").lines().next().unwrap_or("");
    if str_of(p, "subtype") == "error" {
        return description.to_string();
    }
    if array {
        format!("{description} [{body}]")
    } else if description.is_empty() || description == "Object" {
        format!("{{{body}}}")
    } else {
        format!("{description} {{{body}}}")
    }
}

/// One line for a value: primitives as they are, objects by their preview.
pub fn short(o: &Value, quote: bool) -> String {
    match str_of(o, "type") {
        "object" if str_of(o, "subtype") == "null" => "null".into(),
        "object" => match o.get("preview") {
            Some(p) => preview(p),
            // an Error's description is its stack: the first line
            None => str_of(o, "description").lines().next().unwrap_or("").to_string(),
        },
        "function" => {
            let d = str_of(o, "description");
            let first = d.lines().next().unwrap_or("");
            format!("ƒ {}", truncate(first.trim_start_matches("function "), 80))
        }
        "symbol" | "bigint" => str_of(o, "description").to_string(),
        _ => primitive(o, quote),
    }
}

/// Console arguments as one message, with the format string's `%s`, `%d`,
/// `%i`, `%f`, `%o`, `%O` filled in and `%c` (styles) dropped.
pub fn message(args: &[Value]) -> String {
    let mut out = String::new();
    let mut rest = args.iter();
    if let Some(first) = args.first().filter(|a| str_of(a, "type") == "string") {
        rest.next();
        let format = str_of(first, "value");
        let mut chars = format.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '%' {
                out.push(c);
                continue;
            }
            match chars.peek().copied() {
                Some('s') | Some('o') | Some('O') => {
                    chars.next();
                    out.push_str(&rest.next().map(|a| short(a, false)).unwrap_or_default());
                }
                Some('d') | Some('i') => {
                    chars.next();
                    let n = rest.next().map(|a| primitive(a, false)).unwrap_or_default();
                    out.push_str(&n.parse::<f64>().map(|f| (f.trunc() as i64).to_string()).unwrap_or(n));
                }
                Some('f') => {
                    chars.next();
                    out.push_str(&rest.next().map(|a| primitive(a, false)).unwrap_or_default());
                }
                Some('c') => {
                    chars.next();
                    rest.next();
                }
                Some('%') => {
                    chars.next();
                    out.push('%');
                }
                _ => out.push('%'),
            }
        }
    }
    for a in rest {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&short(a, false));
    }
    out
}

/// Whether a value has properties to show.
pub fn expandable(o: &Value) -> bool {
    o.get("objectId").is_some() && matches!(str_of(o, "type"), "object" | "function")
}

fn mono_label(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .selectable(true)
        .css_classes(["monospace"])
        .build()
}

/// A value as a widget: a label, or an expander that loads the object's
/// own properties when opened. `name` goes before it (`key: value`).
pub fn widget(session: &DevTools, name: Option<&str>, o: &Value, quote: bool) -> gtk::Widget {
    let text = match name {
        Some(n) => format!("{n}: {}", short(o, true)),
        None => short(o, quote),
    };
    let text = truncate(&text, 4000);
    if !expandable(o) {
        return mono_label(&text).upcast();
    }
    // one line (wrapped labels overlap the rows below an expander)
    let label = mono_label(&text);
    label.set_wrap(false);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_selectable(false);
    let expander = gtk::Expander::builder().label_widget(&label).build();
    // no preview sent (messages logged before DevTools opened): made from
    // the object's properties
    if o.get("preview").is_none() && str_of(o, "type") == "object" && matches!(str_of(o, "subtype"), "" | "array") {
        let (label, name) = (label.clone(), name.map(str::to_string));
        let array = str_of(o, "subtype") == "array";
        let description = str_of(o, "description").to_string();
        session.call(
            "Runtime.getProperties",
            json!({ "objectId": str_of(o, "objectId"), "ownProperties": true }),
            move |r| {
                let Ok(r) = r else { return };
                let props = r.get("result").and_then(Value::as_array).cloned().unwrap_or_default();
                let enumerable: Vec<&Value> =
                    props.iter().filter(|p| p.get("enumerable").and_then(Value::as_bool).unwrap_or(false)).collect();
                let mut parts: Vec<String> = Vec::new();
                for p in enumerable.iter().take(5) {
                    let Some(v) = p.get("value") else { continue };
                    let v = match str_of(v, "type") {
                        "object" if str_of(v, "subtype") == "null" => "null".to_string(),
                        "object" => str_of(v, "description").lines().next().unwrap_or("").to_string(),
                        "function" => "ƒ".to_string(),
                        _ => primitive(v, true),
                    };
                    parts.push(if array { v } else { format!("{}: {v}", str_of(p, "name")) });
                }
                if enumerable.len() > 5 {
                    parts.push("…".into());
                }
                let body = parts.join(", ");
                let text = if array {
                    format!("{description} [{body}]")
                } else if description == "Object" {
                    format!("{{{body}}}")
                } else {
                    format!("{description} {{{body}}}")
                };
                label.set_label(&match name {
                    Some(n) => format!("{n}: {text}"),
                    None => text,
                });
            },
        );
    }
    let children = gtk::Box::builder().orientation(gtk::Orientation::Vertical).margin_start(16).build();
    expander.set_child(Some(&children));
    let object_id = str_of(o, "objectId").to_string();
    let session = session.clone();
    let loaded = std::cell::Cell::new(false);
    expander.connect_expanded_notify(move |e| {
        if !e.is_expanded() || loaded.replace(true) {
            return;
        }
        let children = children.clone();
        let s = session.clone();
        session.call(
            "Runtime.getProperties",
            json!({ "objectId": object_id, "ownProperties": true, "generatePreview": true }),
            move |r| {
                let Ok(r) = r else { return };
                let props = r.get("result").and_then(Value::as_array).cloned().unwrap_or_default();
                let total = props.len();
                for p in props.iter().take(MAX_PROPERTIES) {
                    let Some(value) = p.get("value") else { continue };
                    children.append(&widget(&s, Some(str_of(p, "name")), value, true));
                }
                if total > MAX_PROPERTIES {
                    children.append(&mono_label(&format!("… {} more", total - MAX_PROPERTIES)));
                }
                if let Some(proto) = r
                    .get("internalProperties")
                    .and_then(Value::as_array)
                    .and_then(|i| i.iter().find(|p| str_of(p, "name") == "[[Prototype]]"))
                    .and_then(|p| p.get("value"))
                {
                    children.append(&widget(&s, Some("[[Prototype]]"), proto, true));
                }
            },
        );
    });
    expander.upcast()
}

/// Several values on one row (console arguments that are objects).
pub fn widgets(session: &Rc<DevTools>, args: &[Value]) -> Vec<gtk::Widget> {
    args.iter().filter(|a| expandable(a)).map(|a| widget(session, None, a, false)).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn formats() {
        let s = |v: &str| json!({"type": "string", "value": v});
        let n = |v: f64| json!({"type": "number", "value": v, "description": v.to_string()});
        assert_eq!(super::message(&[s("a %s b %d%%"), s("x"), n(4.7)]), "a x b 4%");
        assert_eq!(super::message(&[s("%cred"), s("color: red"), n(1.0)]), "red 1.0");
        assert_eq!(super::message(&[n(1.0), s("two")]), "1.0 two");
        let arr = json!({"type": "object", "subtype": "array", "objectId": "1", "preview":
            {"type": "object", "subtype": "array", "description": "Array(2)", "overflow": false,
             "properties": [{"name": "0", "type": "number", "value": "1"}, {"name": "1", "type": "string", "value": "b"}]}});
        assert_eq!(super::short(&arr, false), "Array(2) [1, \"b\"]");
        let obj = json!({"type": "object", "objectId": "2", "preview":
            {"type": "object", "description": "Object", "overflow": true,
             "properties": [{"name": "a", "type": "number", "value": "1"}]}});
        assert_eq!(super::short(&obj, false), "{a: 1, …}");
        assert_eq!(super::short(&json!({"type": "object", "subtype": "null", "value": null}), false), "null");
        assert_eq!(super::short(&json!({"type": "undefined"}), false), "undefined");
    }

    #[test]
    fn every_kind_of_value() {
        let short = |v| super::short(&v, true);
        assert_eq!(short(json!({"type": "string", "value": "a\"b"})), r#""a\"b""#);
        assert_eq!(short(json!({"type": "number", "unserializableValue": "-0", "description": "-0"})), "-0");
        assert_eq!(short(json!({"type": "boolean", "value": true})), "true");
        assert_eq!(short(json!({"type": "bigint", "description": "7n"})), "7n");
        assert_eq!(short(json!({"type": "symbol", "description": "Symbol(x)"})), "Symbol(x)");
        assert_eq!(short(json!({"type": "number", "description": "NaN"})), "NaN");
        assert_eq!(short(json!({"type": "function", "description": "function f(a) {\n return a }"})), "ƒ f(a) {");
        assert_eq!(short(json!({"type": "object", "description": "Error: no\n  at x"})), "Error: no");
        let long = format!("function {}", "x".repeat(200));
        assert_eq!(short(json!({"type": "function", "description": long})).chars().count(), 83);

        let of = |description: &str, subtype: &str, properties| {
            short(json!({"type": "object", "preview": {"type": "object", "subtype": subtype,
                "description": description, "properties": properties}}))
        };
        let inside = json!([
            {"name": "s", "type": "string", "value": "t"}, {"name": "n", "type": "object", "subtype": "null", "value": "null"},
            {"name": "o", "type": "object", "value": "Map(1)"}, {"name": "f", "type": "function", "value": ""}
        ]);
        assert_eq!(of("Thing", "", inside), r#"Thing {s: "t", n: null, o: Map(1), f: ƒ}"#);
        assert_eq!(of("TypeError: bad\n at y", "error", json!([])), "TypeError: bad");
        // (an array's own named property)
        assert_eq!(
            of(
                "Array(1)",
                "array",
                json!([{"name": "0", "type": "number", "value": "1"},
            {"name": "x", "type": "number", "value": "2"}])
            ),
            "Array(1) [1, x: 2]"
        );
    }

    #[test]
    fn every_mark_in_a_format() {
        let s = |v: &str| json!({"type": "string", "value": v});
        let n = json!({"type": "number", "value": 2.5});
        let o = json!({"type": "object", "description": "Thing"});
        assert_eq!(super::message(&[s("%f %i %o %O %s"), n.clone(), n, o.clone(), o, s("t")]), "2.5 2 Thing Thing t");
        assert_eq!(super::message(&[s("%d %x 5%"), s("word")]), "word %x 5%");
        // (nothing left for it)
        assert_eq!(super::message(&[s("a%s%f%dc%o")]), "ac");
        assert_eq!(super::message(&[]), "");
        assert!(super::expandable(&json!({"type": "function", "objectId": "1"})));
        assert!(!super::expandable(&json!({"type": "string", "objectId": "1"})));
    }
}
