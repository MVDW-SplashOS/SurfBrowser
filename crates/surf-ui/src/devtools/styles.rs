//! The text edits behind the Elements panel's style editing: a rule's
//! declarations as the protocol gives them (their text, and the place of
//! each in its stylesheet), with one changed, switched off or added.

use serde_json::Value;

/// A place in a stylesheet's text: line and column (in UTF-16, as Chromium
/// counts), both from 0.
type Place = (i64, i64);

fn place(range: &Value, line: &str, column: &str) -> Option<Place> {
    Some((range.get(line)?.as_i64()?, range.get(column)?.as_i64()?))
}

/// The byte in `text`, which starts at `start` of its sheet, of a place.
fn offset(text: &str, start: Place, at: Place) -> Option<usize> {
    let mut line_start = 0;
    for _ in 0..at.0.checked_sub(start.0).filter(|n| *n >= 0)? {
        line_start += text[line_start..].find('\n')? + 1;
    }
    let column = if at.0 == start.0 { at.1 - start.1 } else { at.1 };
    let mut units = 0;
    for (i, c) in text[line_start..].char_indices() {
        if units >= column {
            return (units == column).then_some(line_start + i);
        }
        units += c.len_utf16() as i64;
    }
    (units == column).then_some(text.len())
}

/// Where a declaration of `style` is in its `cssText`.
fn span(style: &Value, property: &Value) -> Option<(usize, usize)> {
    let text = style.get("cssText")?.as_str()?;
    let start = place(style.get("range")?, "startLine", "startColumn")?;
    let range = property.get("range")?;
    let from = offset(text, start, place(range, "startLine", "startColumn")?)?;
    let to = offset(text, start, place(range, "endLine", "endColumn")?)?;
    (from <= to).then_some((from, to))
}

/// `declaration` as it is written into a rule: with its semicolon.
fn closed(declaration: &str) -> String {
    let declaration = declaration.trim().trim_end_matches(';').trim_end();
    if declaration.is_empty() { String::new() } else { format!("{declaration};") }
}

/// The rule's text with `property` as `declaration` (`color: red`), or
/// without it when that is empty.
pub(super) fn replaced(style: &Value, property: &Value, declaration: &str) -> Option<String> {
    let text = style.get("cssText")?.as_str()?;
    let (from, to) = span(style, property)?;
    Some(format!("{}{}{}", &text[..from], closed(declaration), &text[to..]))
}

/// The rule's text with `property` switched off (a comment, as Chromium
/// reads it) or on again.
pub(super) fn switched(style: &Value, property: &Value, on: bool) -> Option<String> {
    let text = style.get("cssText")?.as_str()?;
    let (from, to) = span(style, property)?;
    let own = text[from..to].trim();
    let bare = own.strip_prefix("/*").and_then(|t| t.strip_suffix("*/")).unwrap_or(own);
    let new = if on { closed(bare) } else { format!("/* {} */", closed(bare)) };
    Some(format!("{}{new}{}", &text[..from], &text[to..]))
}

/// The rule's text with `declaration` after its last one.
pub(super) fn added(style: &Value, declaration: &str) -> Option<String> {
    let text = style.get("cssText")?.as_str()?;
    let new = closed(declaration);
    let last = style.get("cssProperties").and_then(Value::as_array).into_iter().flatten();
    // (not at the end of the text: rules nested in this one come there)
    let Some((from, to)) = last.filter_map(|p| span(style, p)).max_by_key(|(_, to)| *to) else {
        return Some(format!("{new}{text}"));
    };
    let gap = if text[from..to].trim_end().ends_with([';', '/']) || text[to..].trim_start().starts_with(';') {
        ""
    } else {
        ";"
    };
    // (its semicolon may be left out of the range)
    let to = if gap.is_empty() && text[to..].starts_with(';') { to + 1 } else { to };
    Some(format!("{}{gap} {new}{}", &text[..to], &text[to..]))
}

/// Whether children get this property from their parent.
pub(super) fn inherited(name: &str) -> bool {
    const NAMES: [&str; 29] = [
        "border-collapse",
        "border-spacing",
        "caption-side",
        "caret-color",
        "color",
        "color-scheme",
        "cursor",
        "direction",
        "empty-cells",
        "fill",
        "hyphens",
        "letter-spacing",
        "line-height",
        "orphans",
        "overflow-wrap",
        "pointer-events",
        "quotes",
        "stroke",
        "tab-size",
        "text-indent",
        "text-rendering",
        "text-shadow",
        "text-transform",
        "visibility",
        "white-space",
        "widows",
        "word-break",
        "word-spacing",
        "writing-mode",
    ];
    NAMES.contains(&name)
        || name.starts_with("--")
        || name.starts_with("font")
        || name.starts_with("list-style")
        || name.starts_with("text-align")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn range(from: Place, to: Place) -> Value {
        json!({"startLine": from.0, "startColumn": from.1, "endLine": to.0, "endColumn": to.1})
    }

    #[test]
    fn declarations_change() {
        // `p {` before it, on line 3
        let text = "\n  color: red;\n  /* top: 0; */\n  content: '😀'; margin: 0\n";
        let p = |from, to| json!({"range": range(from, to)});
        let props = [p((4, 2), (4, 13)), p((5, 2), (5, 15)), p((6, 2), (6, 16)), p((6, 17), (6, 26))];
        let style = json!({"cssText": text, "range": range((3, 3), (7, 0)), "cssProperties": props});
        let is = |new: Option<String>, from: &str, to: &str| assert_eq!(new.unwrap(), text.replace(from, to));
        is(replaced(&style, &props[0], "color: blue"), "color: red;", "color: blue;");
        is(replaced(&style, &props[0], " "), "color: red;", "");
        is(replaced(&style, &props[3], "margin: 1px;"), "margin: 0", "margin: 1px;");
        is(switched(&style, &props[0], false), "color: red;", "/* color: red; */");
        is(switched(&style, &props[1], true), "/* top: 0; */", "top: 0;");
        is(added(&style, "top: 1px"), "margin: 0", "margin: 0; top: 1px;");
        // a place outside of it
        assert_eq!(replaced(&style, &p((2, 0), (2, 1)), "x: y"), None);
        assert_eq!(replaced(&style, &p((9, 0), (9, 1)), "x: y"), None);
        assert_eq!(replaced(&style, &json!({}), "x: y"), None);
    }

    #[test]
    fn declarations_are_added() {
        let style = |text: &str, end: i64| {
            json!({"cssText": text, "range": range((0, 0), (0, text.len() as i64)),
                   "cssProperties": [{"range": range((0, 0), (0, end))}, {"name": "no-range"}]})
        };
        assert_eq!(added(&style("a: b", 4), "c: d").unwrap(), "a: b; c: d;");
        assert_eq!(added(&style("a: b;", 4), "c: d").unwrap(), "a: b; c: d;");
        assert_eq!(added(&style("a: b; & i { x: y }", 5), "c: d").unwrap(), "a: b; c: d; & i { x: y }");
        assert_eq!(added(&json!({"cssText": "", "range": range((0, 0), (0, 0))}), "c: d;").unwrap(), "c: d;");
        assert_eq!(added(&json!({}), "c: d"), None);
    }

    #[test]
    fn what_children_get() {
        assert!(inherited("color") && inherited("font-size") && inherited("--x"));
        assert!(!inherited("margin") && !inherited("text-overflow"));
    }
}
