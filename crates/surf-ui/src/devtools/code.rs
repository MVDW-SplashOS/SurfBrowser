//! A source text with line numbers, breakpoints beside them and JavaScript's
//! colours: what the Sources panel shows a script in.

use std::cell::RefCell;
use std::collections::HashSet;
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

mod imp {
    use super::*;

    /// The strip left of the text: line numbers and breakpoints.
    #[derive(Default)]
    pub struct Gutter {
        pub view: glib::WeakRef<gtk::TextView>,
        /// The source's line of each line shown.
        pub lines: RefCell<Vec<u32>>,
        pub marks: RefCell<HashSet<u32>>,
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
            let mark = gdk::RGBA::new(0.21, 0.52, 0.89, 1.0);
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
                    let marked = marks.contains(&line);
                    if marked {
                        let area = graphene::Rect::new(0.0, y as f32, width as f32 - 3.0, line_height as f32);
                        snapshot.append_color(&mark, &area);
                    }
                    let layout = widget.create_pango_layout(Some(&(line + 1).to_string()));
                    snapshot.save();
                    let x = width - layout.pixel_size().0 - 8;
                    snapshot.translate(&graphene::Point::new(x as f32, y as f32));
                    snapshot.append_layout(&layout, if marked { &gdk::RGBA::WHITE } else { &dim });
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
}

fn colours() -> [(&'static str, &'static str); 4] {
    if adw::StyleManager::default().is_dark() {
        [("keyword", "#c792ea"), ("text", "#f29766"), ("number", "#a5c7ff"), ("comment", "#898989")]
    } else {
        [("keyword", "#a71d8f"), ("text", "#a31515"), ("number", "#1a1aa6"), ("comment", "#236e25")]
    }
}

impl CodeView {
    /// `toggle` hears of a line (from 0) whose number was clicked, or that
    /// has the cursor when Ctrl+B is pressed.
    pub fn new(toggle: impl Fn(u32) + 'static) -> Rc<Self> {
        let view = gtk::TextView::builder().editable(false).monospace(true).left_margin(6).right_margin(8).build();
        view.add_css_class("devtools-code");
        view.update_property(&[gtk::accessible::Property::Label("Source")]);
        let buffer = view.buffer();
        for (name, colour) in colours() {
            buffer.create_tag(Some(name), &[("foreground", &colour)]);
        }
        let here = gdk::RGBA::new(0.96, 0.76, 0.07, 0.3);
        buffer.create_tag(Some("here"), &[("paragraph-background-rgba", &here)]);
        let gutter: Gutter = glib::Object::builder()
            .property("css-classes", ["monospace"].as_slice())
            .property("tooltip-text", "Click a line's number for a breakpoint (Ctrl+B)")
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
        let toggle = Rc::new(toggle);
        let click = gtk::GestureClick::new();
        let (v, g, t) = (view.downgrade(), gutter.downgrade(), toggle.clone());
        click.connect_pressed(move |gesture, _, _, y| {
            let (Some(v), Some(g)) = (v.upgrade(), g.upgrade()) else { return };
            gesture.set_state(gtk::EventSequenceState::Claimed);
            let (_, y) = v.window_to_buffer_coords(gtk::TextWindowType::Widget, 0, y as i32);
            let at = v.line_at_y(y).0.line() as usize;
            let line = g.imp().lines.borrow().get(at).copied();
            if let Some(line) = line {
                t(line);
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
                let at = v.buffer().iter_at_mark(&v.buffer().get_insert()).line() as usize;
                let line = g.imp().lines.borrow().get(at).copied();
                if let Some(line) = line {
                    toggle(line);
                }
            }
            glib::Propagation::Stop
        });
        view.add_controller(keys);
        Rc::new(Self { root, view, gutter })
    }

    pub fn set_text(&self, text: &str) {
        let (text, lines) = broken_up(text);
        let buffer = self.view.buffer();
        buffer.set_text(&text);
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
    pub fn set_marks(&self, marks: HashSet<u32>) {
        *self.gutter.imp().marks.borrow_mut() = marks;
        self.gutter.queue_draw();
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

    #[gtk::test]
    fn a_text_with_marks() {
        adw::init().unwrap();
        let code = CodeView::new(|_| {});
        code.set_text("one\ntwo\nThree two");
        assert!(code.find("two"));
        assert!(code.find("TWO"));
        let at = |code: &CodeView| code.view.buffer().iter_at_mark(&code.view.buffer().selection_bound()).line();
        assert_eq!(at(&code), 2);
        assert!(code.find("two"));
        assert_eq!(at(&code), 1);
        assert!(!code.find("four"));
        code.set_marks([1].into());
        code.set_here(Some(1));
        code.set_here(None);
        code.go_to(2);
        assert_eq!(at(&code), 2);
        code.go_to(9);
    }
}
