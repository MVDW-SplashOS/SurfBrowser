//! A source text with line numbers, breakpoints beside them and JavaScript's
//! colours: what the Sources panel shows a script in.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, pango};

/// Longest line shown in one piece (see the Network panel's).
const MAX_LINE: usize = 2000;
/// Longer texts stay without colours.
const MAX_COLOURED: usize = 1 << 20;

/// `text` with its longer lines broken up, and the line each of the lines
/// shown is a part of.
fn broken_up(text: &str) -> (String, Vec<u32>) {
    let mut out = String::with_capacity(text.len() + text.len() / MAX_LINE);
    let mut lines = Vec::new();
    for (number, line) in text.split('\n').enumerate() {
        let mut rest = line.trim_end_matches('\r');
        loop {
            if !lines.is_empty() {
                out.push('\n');
            }
            lines.push(number as u32);
            let end = rest.char_indices().nth(MAX_LINE).map(|(at, _)| at);
            out.push_str(&rest[..end.unwrap_or(rest.len())]);
            match end {
                Some(end) => rest = &rest[end..],
                None => break,
            }
        }
    }
    (out, lines)
}

/// The line each of the lines shown is a part of.
fn lines_of(buffer: &gtk::TextBuffer) -> Vec<u32> {
    let broken = buffer.tag_table().lookup("broken");
    let mut number = 0;
    let line = |at: i32| {
        let mut end = buffer.iter_at_line(at)?;
        // (the end of the line before)
        if at > 0 && end.backward_char() && !broken.as_ref().is_some_and(|t| end.has_tag(t)) {
            number += 1;
        }
        Some(number)
    };
    (0..buffer.line_count()).map_while(line).collect()
}

/// Where parts of a text (in UTF-16 units, in order) are in what
/// `broken_up` makes of it (in characters).
fn shown_parts(text: &str, parts: &[(u32, u32)]) -> Vec<(i32, i32)> {
    let mut ends = parts.iter().flat_map(|(from, to)| [*from, *to]).peekable();
    let mut found = Vec::new();
    let (mut unit, mut shown) = (0, 0);
    'lines: for line in text.split_inclusive('\n') {
        let kept = line.trim_end_matches('\n').trim_end_matches('\r').chars().count();
        for (n, c) in line.chars().enumerate() {
            while ends.next_if(|end| *end <= unit).is_some() {
                found.push(shown);
            }
            if ends.peek().is_none() {
                break 'lines;
            }
            // (one more where a long line is broken)
            if n > 0 && n < kept && n % MAX_LINE == 0 {
                shown += 1;
            }
            unit += c.len_utf16() as u32;
            shown += i32::from(n < kept || c == '\n');
        }
    }
    found.extend(ends.map(|_| shown));
    found.as_chunks::<2>().0.iter().map(|p| (p[0], p[1])).filter(|(from, to)| from < to).collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Keyword,
    Text,
    Number,
    Comment,
}

const KEYWORDS: [&str; 47] = [
    "as",
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "from",
    "function",
    "get",
    "if",
    "import",
    "in",
    "instanceof",
    "let",
    "new",
    "null",
    "of",
    "return",
    "set",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "undefined",
    "var",
    "void",
    "while",
    "with",
    "yield",
    "enum",
];

/// A script with a statement on each line, indented by its brackets (what
/// is sent to browsers has it all on one), and where each line begins in the
/// script: its line and column (in UTF-16 units, as Chromium counts).
pub(super) fn laid_out(text: &str) -> (String, Vec<(u32, u32)>) {
    let chars: Vec<char> = text.chars().collect();
    // each character's place in the script
    let mut places = Vec::with_capacity(chars.len());
    let (mut line, mut column) = (0u32, 0u32);
    for c in &chars {
        places.push((line, column));
        if *c == '\n' { (line, column) = (line + 1, 0) } else { column += c.len_utf16() as u32 }
    }
    let mut out = String::with_capacity(text.len() * 5 / 4);
    let mut lines = Vec::new();
    // the brackets open, and whether a line is to begin
    let (mut open, mut fresh) = (Vec::<char>::new(), true);
    let begin = |out: &mut String, lines: &mut Vec<(u32, u32)>, depth: usize, at: usize| {
        if !lines.is_empty() {
            out.push('\n');
        }
        lines.push(places[at]);
        out.push_str(&"  ".repeat(depth.min(60)));
    };
    let blocks = |open: &[char]| open.iter().filter(|c| **c == '{').count();
    let mut parts = coloured(text).into_iter().peekable();
    let mut i = 0;
    while i < chars.len() {
        while parts.next_if(|p| (p.0 as usize) < i).is_some() {}
        // texts, comments and names as they are
        if let Some((from, to, kind)) = parts.peek().copied().filter(|p| p.0 as usize == i) {
            if fresh {
                begin(&mut out, &mut lines, blocks(&open), i);
            }
            for (n, c) in chars.iter().enumerate().take(to as usize).skip(from as usize) {
                if *c == '\n' {
                    lines.push(places.get(n + 1).copied().unwrap_or(places[n]));
                }
                out.push(*c);
            }
            fresh = kind == Kind::Comment && chars[from as usize..to as usize].starts_with(&['/', '/']);
            i = to as usize;
            continue;
        }
        let c = chars[i];
        let next = chars[i + 1..].iter().find(|c| !c.is_whitespace()).copied().unwrap_or('\0');
        match c {
            '\n' => fresh = true,
            c if c.is_whitespace() => {
                if !fresh && !out.ends_with([' ', '\n']) {
                    out.push(' ');
                }
            }
            '}' => {
                while open.pop().is_some_and(|o| o != '{') {}
                if !out.trim_end_matches(' ').ends_with('{') || fresh {
                    begin(&mut out, &mut lines, blocks(&open), i);
                }
                out.push('}');
                // (`})`, `},` and `}.then` go on)
                fresh = !matches!(next, ')' | ',' | ';' | '.' | ']' | '(' | '\0');
            }
            _ => {
                if fresh {
                    begin(&mut out, &mut lines, blocks(&open), i);
                    fresh = false;
                }
                match c {
                    '{' => {
                        if !out.ends_with([' ', '(', '[', '{', '$', '!']) {
                            out.push(' ');
                        }
                        out.push(c);
                        open.push(c);
                        fresh = next != '}';
                    }
                    '(' | '[' => {
                        out.push(c);
                        open.push(c);
                    }
                    ')' | ']' => {
                        open.pop_if(|o| *o != '{');
                        out.push(c);
                    }
                    ';' => {
                        out.push(c);
                        // (not in the head of a `for`)
                        fresh = open.last().is_none_or(|o| *o == '{');
                    }
                    ',' => {
                        out.push(c);
                        fresh = open.last().is_none_or(|o| *o == '{');
                        if !fresh {
                            out.push(' ');
                        }
                    }
                    c => out.push(c),
                }
            }
        }
        i += 1;
    }
    (out, lines)
}

/// The parts of a script that have a colour: from, to (in characters).
fn coloured(text: &str) -> Vec<(i32, i32, Kind)> {
    let chars: Vec<char> = text.chars().collect();
    let at = |i: usize| chars.get(i).copied().unwrap_or('\0');
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let mut found = Vec::new();
    // whether a value came before: then `/` divides, else it starts a
    // regular expression
    let (mut i, mut value) = (0, false);
    while i < chars.len() {
        let start = i;
        let c = chars[i];
        let kind = match c {
            '/' if at(i + 1) == '/' => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                Some(Kind::Comment)
            }
            '/' if at(i + 1) == '*' => {
                i += 2;
                while i < chars.len() && !(chars[i] == '*' && at(i + 1) == '/') {
                    i += 1;
                }
                i = (i + 2).min(chars.len());
                Some(Kind::Comment)
            }
            '"' | '\'' | '`' => {
                i += 1;
                while i < chars.len() && chars[i] != c && (c == '`' || chars[i] != '\n') {
                    i += if chars[i] == '\\' { 2 } else { 1 };
                }
                i = (i + 1).min(chars.len());
                value = true;
                Some(Kind::Text)
            }
            '/' if !value => {
                i += 1;
                let mut class = false;
                while i < chars.len() && chars[i] != '\n' && (class || chars[i] != '/') {
                    match chars[i] {
                        '\\' => i += 1,
                        '[' => class = true,
                        ']' => class = false,
                        _ => {}
                    }
                    i += 1;
                }
                i = (i + 1).min(chars.len());
                value = true;
                Some(Kind::Text)
            }
            c if c.is_ascii_digit() => {
                while word(at(i)) || (at(i) == '.' && at(i + 1).is_ascii_digit()) {
                    i += 1;
                }
                value = true;
                Some(Kind::Number)
            }
            c if word(c) => {
                while word(at(i)) {
                    i += 1;
                }
                let name: String = chars[start..i].iter().collect();
                // (`a.default` is a name like any other)
                let keyword = KEYWORDS.contains(&name.as_str())
                    && !(start > 0 && at(start - 1) == '.' && at(start.wrapping_sub(2)) != '.');
                value = !keyword || matches!(name.as_str(), "this" | "super" | "null" | "true" | "false" | "undefined");
                keyword.then_some(Kind::Keyword)
            }
            c => {
                i += 1;
                if !c.is_whitespace() {
                    value = matches!(c, ')' | ']' | '}');
                }
                None
            }
        };
        if let Some(kind) = kind {
            found.push((start as i32, i.min(chars.len()) as i32, kind));
        }
    }
    found
}

/// What a line has a mark for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Mark {
    Pause,
    /// Only when something is so.
    Condition,
    /// It writes something, and goes on.
    Log,
}

mod imp {
    use super::*;

    /// The strip left of the text: line numbers and breakpoints.
    #[derive(Default)]
    pub struct Gutter {
        pub view: glib::WeakRef<gtk::TextView>,
        /// The source's line of each line shown.
        pub lines: RefCell<Vec<u32>>,
        pub(in super::super) marks: RefCell<HashMap<u32, Mark>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Gutter {
        const NAME: &'static str = "SurfCodeGutter";
        type Type = super::Gutter;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Gutter {}

    impl WidgetImpl for Gutter {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            if orientation == gtk::Orientation::Vertical {
                return (0, 0, -1, -1);
            }
            let last = self.lines.borrow().last().map_or(0, |l| l + 1);
            let width = self.obj().create_pango_layout(Some(&format!("{last}00"))).pixel_size().0 + 8;
            (width, width, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let Some(view) = self.view.upgrade() else { return };
            let widget = self.obj();
            let (width, height) = (widget.width(), widget.height());
            let (lines, marks) = (self.lines.borrow(), self.marks.borrow());
            let text = widget.color();
            let dim = gdk::RGBA::new(text.red(), text.green(), text.blue(), text.alpha() * 0.55);
            let colour = |mark: &Mark| match mark {
                Mark::Pause => gdk::RGBA::new(0.21, 0.52, 0.89, 1.0),
                Mark::Condition => gdk::RGBA::new(0.78, 0.45, 0.0, 1.0),
                Mark::Log => gdk::RGBA::new(0.75, 0.2, 0.55, 1.0),
            };
            let (_, top) = view.window_to_buffer_coords(gtk::TextWindowType::Widget, 0, 0);
            let (mut iter, _) = view.line_at_y(top);
            loop {
                let (y, line_height) = view.line_yrange(&iter);
                let (_, y) = view.buffer_to_window_coords(gtk::TextWindowType::Widget, 0, y);
                if y > height {
                    break;
                }
                let at = iter.line() as usize;
                let Some(&line) = lines.get(at) else { break };
                // (a broken-up line has its number once)
                if at == 0 || lines[at - 1] != line {
                    let mark = marks.get(&line);
                    if let Some(mark) = mark {
                        let area = graphene::Rect::new(0.0, y as f32, width as f32 - 3.0, line_height as f32);
                        snapshot.append_color(&colour(mark), &area);
                    }
                    let layout = widget.create_pango_layout(Some(&(line + 1).to_string()));
                    snapshot.save();
                    let x = width - layout.pixel_size().0 - 8;
                    snapshot.translate(&graphene::Point::new(x as f32, y as f32));
                    snapshot.append_layout(&layout, if mark.is_some() { &gdk::RGBA::WHITE } else { &dim });
                    snapshot.restore();
                }
                if !iter.forward_line() {
                    break;
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct Gutter(ObjectSubclass<imp::Gutter>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

pub(crate) struct CodeView {
    pub root: gtk::ScrolledWindow,
    pub view: gtk::TextView,
    gutter: Gutter,
    editing: Rc<Cell<bool>>,
}

fn colours() -> [(&'static str, &'static str); 4] {
    if adw::StyleManager::default().is_dark() {
        [("keyword", "#c792ea"), ("text", "#f29766"), ("number", "#a5c7ff"), ("comment", "#898989")]
    } else {
        [("keyword", "#a71d8f"), ("text", "#a31515"), ("number", "#1a1aa6"), ("comment", "#236e25")]
    }
}

impl CodeView {
    /// All of the text, its long lines whole.
    pub fn text(&self) -> String {
        let buffer = self.view.buffer();
        let (mut at, end) = buffer.bounds();
        let Some(tag) = buffer.tag_table().lookup("broken") else { return String::new() };
        let mut text = String::new();
        while at < end {
            let mut to = at;
            if !to.forward_to_tag_toggle(Some(&tag)) {
                to = end;
            }
            if !at.has_tag(&tag) {
                text.push_str(&buffer.text(&at, &to, true));
            }
            at = to;
        }
        text
    }

    /// Lets the text be changed, or no longer.
    pub fn set_editing(&self, on: bool) {
        self.editing.set(on);
        self.view.set_editable(on);
        if on {
            self.view.grab_focus();
        }
    }

    /// Marks what of the text was not used. (`text`: as it was given, whose
    /// parts these are, in UTF-16 units.)
    pub fn set_unused(&self, text: &str, parts: &[(u32, u32)]) {
        let buffer = self.view.buffer();
        let (start, end) = buffer.bounds();
        buffer.remove_tag_by_name("unused", &start, &end);
        for (from, to) in shown_parts(text, parts) {
            buffer.apply_tag_by_name("unused", &buffer.iter_at_offset(from), &buffer.iter_at_offset(to));
        }
    }

    /// `toggle` hears of a line (from 0) whose number was clicked, or that
    /// has the cursor when Ctrl+B is pressed; `edit` of one that was clicked
    /// with the other button (Ctrl+Alt+B), and where that is in the view.
    pub fn new(toggle: impl Fn(u32) + 'static, edit: impl Fn(u32, gdk::Rectangle) + 'static) -> Rc<Self> {
        let view = gtk::TextView::builder().editable(false).monospace(true).left_margin(6).right_margin(6).build();
        view.add_css_class("devtools-code");
        view.update_property(&[gtk::accessible::Property::Label("Source")]);
        let buffer = view.buffer();
        for (name, colour) in colours() {
            buffer.create_tag(Some(name), &[("foreground", &colour)]);
        }
        let here = gdk::RGBA::new(0.96, 0.76, 0.07, 0.3);
        buffer.create_tag(Some("here"), &[("paragraph-background-rgba", &here)]);
        buffer.create_tag(Some("unused"), &[("background-rgba", &gdk::RGBA::new(0.88, 0.11, 0.14, 0.18))]);
        // (on the line ends that are not the text's own)
        buffer.create_tag(Some("broken"), &[]);
        let gutter: Gutter = glib::Object::builder()
            .property("css-classes", ["monospace"].as_slice())
            .property(
                "tooltip-text",
                "Click a line’s number for a breakpoint (Ctrl+B), right-click for one with a condition",
            )
            .build();
        gutter.imp().view.set(Some(&view));
        view.set_gutter(gtk::TextWindowType::Left, Some(&gutter));
        let root = gtk::ScrolledWindow::builder().child(&view).vexpand(true).hexpand(true).build();
        let g = gutter.downgrade();
        root.vadjustment().connect_value_changed(move |_| {
            if let Some(g) = g.upgrade() {
                g.queue_draw();
            }
        });
        let (toggle, edit) = (Rc::new(toggle), Rc::new(edit));
        let line_at = |g: &Gutter, at: i32| g.imp().lines.borrow().get(at as usize).copied();
        let click = gtk::GestureClick::builder().button(0).build();
        let (v, g, t, e) = (view.downgrade(), gutter.downgrade(), toggle.clone(), edit.clone());
        click.connect_pressed(move |gesture, _, x, y| {
            let (Some(v), Some(g)) = (v.upgrade(), g.upgrade()) else { return };
            gesture.set_state(gtk::EventSequenceState::Claimed);
            let (_, top) = v.window_to_buffer_coords(gtk::TextWindowType::Widget, 0, y as i32);
            match (line_at(&g, v.line_at_y(top).0.line()), gesture.current_button()) {
                (Some(line), 1) => t(line),
                (Some(line), 3) => e(line, gdk::Rectangle::new(x as i32, y as i32, 1, 1)),
                _ => {}
            }
        });
        gutter.add_controller(click);
        let keys = gtk::EventControllerKey::new();
        let g = gutter.downgrade();
        keys.connect_key_pressed(move |keys, key, _, state| {
            if key != gdk::Key::b || !state.contains(gdk::ModifierType::CONTROL_MASK) {
                return glib::Propagation::Proceed;
            }
            if let (Some(v), Some(g)) = (keys.widget().and_downcast::<gtk::TextView>(), g.upgrade()) {
                let iter = v.buffer().iter_at_mark(&v.buffer().get_insert());
                if let Some(line) = line_at(&g, iter.line()) {
                    if state.contains(gdk::ModifierType::ALT_MASK) {
                        let place = v.iter_location(&iter);
                        let (x, y) = v.buffer_to_window_coords(gtk::TextWindowType::Widget, place.x(), place.y());
                        edit(line, gdk::Rectangle::new(x, y, 1, place.height()));
                    } else {
                        toggle(line);
                    }
                }
            }
            glib::Propagation::Stop
        });
        view.add_controller(keys);
        let editing = Rc::new(Cell::new(false));
        let (g, e) = (gutter.downgrade(), editing.clone());
        buffer.connect_changed(move |buffer| {
            // the lines are others by now
            if let Some(g) = g.upgrade().filter(|_| e.get()) {
                *g.imp().lines.borrow_mut() = lines_of(buffer);
                g.queue_resize();
            }
        });
        Rc::new(Self { root, view, gutter, editing })
    }

    pub fn set_text(&self, text: &str) {
        let (text, lines) = broken_up(text);
        let buffer = self.view.buffer();
        buffer.set_text(&text);
        for (at, pair) in lines.windows(2).enumerate() {
            if pair[0] == pair[1]
                && let Some(next) = buffer.iter_at_line(at as i32 + 1)
            {
                let mut end = next;
                end.backward_char();
                buffer.apply_tag_by_name("broken", &end, &next);
            }
        }
        *self.gutter.imp().lines.borrow_mut() = lines;
        self.gutter.queue_resize();
        if text.len() <= MAX_COLOURED {
            for (from, to, kind) in coloured(&text) {
                let tag = match kind {
                    Kind::Keyword => "keyword",
                    Kind::Text => "text",
                    Kind::Number => "number",
                    Kind::Comment => "comment",
                };
                buffer.apply_tag_by_name(tag, &buffer.iter_at_offset(from), &buffer.iter_at_offset(to));
            }
        }
        buffer.place_cursor(&buffer.start_iter());
    }

    /// The lines (from 0) with a breakpoint.
    pub fn set_marks(&self, marks: HashMap<u32, Mark>) {
        *self.gutter.imp().marks.borrow_mut() = marks;
        self.gutter.queue_draw();
    }

    /// The line of the source with the cursor.
    pub fn cursor_line(&self) -> u32 {
        let buffer = self.view.buffer();
        let at = buffer.iter_at_mark(&buffer.get_insert()).line();
        self.gutter.imp().lines.borrow().get(at as usize).copied().unwrap_or(0)
    }

    /// Scrolls to a line of the source (from 0) and puts the cursor there.
    pub fn go_to(&self, line: u32) {
        let at = self.gutter.imp().lines.borrow().iter().position(|l| *l == line);
        let buffer = self.view.buffer();
        let Some(iter) = at.and_then(|at| buffer.iter_at_line(at as i32)) else { return };
        buffer.place_cursor(&iter);
        self.show_cursor();
    }

    /// (By a mark: one works also before the text is laid out.)
    fn show_cursor(&self) {
        self.view.scroll_to_mark(&self.view.buffer().get_insert(), 0.0, true, 0.0, 0.4);
    }

    /// Marks the line the page is paused at.
    pub fn set_here(&self, line: Option<u32>) {
        let buffer = self.view.buffer();
        let (start, end) = buffer.bounds();
        buffer.remove_tag_by_name("here", &start, &end);
        let at = line.and_then(|line| self.gutter.imp().lines.borrow().iter().position(|l| *l == line));
        if let Some(from) = at.and_then(|at| buffer.iter_at_line(at as i32)) {
            let mut to = from;
            to.forward_line();
            buffer.apply_tag_by_name("here", &from, &to);
        }
    }

    /// Selects the next `words` after the cursor, from the top again at the
    /// end. Whether there are any.
    pub fn find(&self, words: &str) -> bool {
        let buffer = self.view.buffer();
        if words.is_empty() {
            return true;
        }
        let from = buffer.selection_bounds().map_or_else(|| buffer.iter_at_mark(&buffer.get_insert()), |(_, end)| end);
        let flags = gtk::TextSearchFlags::CASE_INSENSITIVE | gtk::TextSearchFlags::TEXT_ONLY;
        let found =
            from.forward_search(words, flags, None).or_else(|| buffer.start_iter().forward_search(words, flags, None));
        let Some((start, end)) = found else { return false };
        buffer.select_range(&start, &end);
        self.show_cursor();
        true
    }
}

/// A label for one line of text that may be long, cut at its end.
pub(crate) fn line(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .single_line_mode(true)
        .ellipsize(pango::EllipsizeMode::End)
        .css_classes(["monospace"])
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_keep_their_numbers() {
        let long = "é".repeat(MAX_LINE);
        assert_eq!(broken_up("a\r\nb\n"), ("a\nb\n".into(), vec![0, 1, 2]));
        assert_eq!(broken_up(&long), (long.clone(), vec![0]));
        assert_eq!(broken_up(&format!("a\n{long}b\nc")), (format!("a\n{long}\nb\nc"), vec![0, 1, 1, 2]));
    }

    #[test]
    fn parts_as_they_are_shown() {
        // (a pair of UTF-16 units is one character, a "\r" is not shown)
        assert_eq!(shown_parts("a😀b\r\ncd", &[(1, 3), (6, 8)]), [(1, 2), (4, 6)]);
        let long = "x".repeat(MAX_LINE + 5);
        let end = MAX_LINE as i32;
        assert_eq!(shown_parts(&long, &[(end as u32 + 1, end as u32 + 5)]), [(end + 2, end + 6)]);
        assert_eq!(shown_parts("ab", &[(0, 99)]), [(0, 2)]);
    }

    #[gtk::test]
    fn a_text_that_is_changed() {
        let code = CodeView::new(|_| {}, |_, _| {});
        let long = "é".repeat(MAX_LINE * 2 + 3);
        let text = format!("a\n{long}\nb\n");
        code.set_text(&text);
        assert_eq!(code.text(), text);
        code.set_editing(true);
        let buffer = code.view.buffer();
        // at the end of a part of the long line, and a line more above
        let mut at = buffer.iter_at_line(2).unwrap();
        at.backward_char();
        buffer.insert(&mut at, "Z");
        buffer.insert(&mut buffer.start_iter(), "new\n");
        assert_eq!(code.text().matches('\n').count(), 4);
        assert!(code.text().contains("éZé"));
        assert_eq!(*code.gutter.imp().lines.borrow(), [0, 1, 2, 2, 2, 3, 4]);
    }

    #[test]
    fn colours_of_a_script() {
        let of = |text: &str| -> Vec<(String, Kind)> {
            coloured(text)
                .into_iter()
                .map(|(a, b, k)| (text.chars().skip(a as usize).take((b - a) as usize).collect(), k))
                .collect()
        };
        assert_eq!(
            of("let a = 'é\\'' + 1.5; // no"),
            [
                ("let".into(), Kind::Keyword),
                ("'é\\''".into(), Kind::Text),
                ("1.5".into(), Kind::Number),
                ("// no".into(), Kind::Comment)
            ]
        );
        // dividing is no regular expression, and a quote in one no text
        assert_eq!(of("a / b / c"), []);
        assert_eq!(of("x = /[/\"]/g"), [("/[/\"]/".into(), Kind::Text)]);
        assert_eq!(of("a.default"), []);
        // not closed
        for text in ["'a", "`a\\", "/* a", "/a", "\"\\"] {
            assert_eq!(coloured(text).last().map(|c| c.1), Some(text.chars().count() as i32), "{text}");
        }
    }

    #[test]
    fn a_script_laid_out() {
        let of = |text: &str| laid_out(text);
        let (text, lines) = of("function f(a,b){for(let i=0;i<a;i++){b({x:1,y:';{'})}return{}}f(1);// end\ng()");
        assert_eq!(
            text,
            "function f(a, b) {\n  for(let i=0;i<a;i++) {\n    b({\n      x:1,\n      y:';{'\n    })\n  }\n  \
             return {}\n}\nf(1);\n// end\ng()"
        );
        assert_eq!(text.lines().count(), lines.len());
        assert_eq!((lines[0], lines[1], lines[9], lines[11]), ((0, 0), (0, 16), (0, 62), (1, 0)));
        // a text of two lines, and what is not closed
        let (text, lines) = of("a=`x\ny`;}b");
        assert_eq!(text, "a=`x\ny`;\n}\nb");
        assert_eq!(lines, [(0, 0), (1, 0), (1, 3), (1, 4)]);
        assert_eq!(of(""), (String::new(), vec![]));
        for text in ["{", "/*", "'", "é😀;a", "({[", ")]}"] {
            let (text, lines) = of(text);
            assert_eq!(text.split('\n').count(), lines.len(), "{text}");
        }
        assert_eq!(of("'😀';a").1, [(0, 0), (0, 5)]);
    }

    #[gtk::test]
    fn a_text_with_marks() {
        adw::init().unwrap();
        let code = CodeView::new(|_| {}, |_, _| {});
        code.set_text("one\ntwo\nThree two");
        assert!(code.find("two"));
        assert!(code.find("TWO"));
        let at = |code: &CodeView| code.view.buffer().iter_at_mark(&code.view.buffer().selection_bound()).line();
        assert_eq!(at(&code), 2);
        assert!(code.find("two"));
        assert_eq!(at(&code), 1);
        assert!(!code.find("four"));
        code.set_marks([(1, Mark::Log)].into());
        assert_eq!(code.text(), "one\ntwo\nThree two");
        code.set_here(Some(1));
        code.set_here(None);
        code.go_to(2);
        assert_eq!(at(&code), 2);
        code.go_to(9);
    }
}
