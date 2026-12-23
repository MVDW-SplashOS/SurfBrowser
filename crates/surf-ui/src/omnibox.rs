//! The address bar's suggestions: a list under it while typing, with what
//! Enter does, matching bookmarks and history, and the search engine's
//! suggestions (when the setting allows, never in private windows). Up and
//! Down choose, Enter opens, Escape closes. Typing the start of a visited
//! site completes it in place, as Chrome does ("yout" → "youtube.com/").
//! An extension's keyword and a space hand the address bar to it: it gets
//! what is typed and makes the suggestions (chrome.omnibox).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::prefs::Prefs;
use crate::{address, bookmarks, favicons, history};

const MATCHES: usize = 6;
const SEARCHES: usize = 4;

#[derive(Clone, Debug, PartialEq)]
enum Suggestion {
    /// Open an address.
    Go { url: String, title: String, starred: bool },
    /// Search for words.
    Search(String),
    /// For the extension whose keyword was typed.
    Extension { id: String, keyword: String, content: String, label: String, name: String },
}

impl Suggestion {
    /// What the address bar shows while it is chosen.
    fn text(&self) -> String {
        match self {
            Self::Go { url, .. } => url.clone(),
            Self::Search(words) => words.clone(),
            Self::Extension { keyword, content, .. } => format!("{keyword} {content}"),
        }
    }
}

thread_local! {
    /// The address bars, for extensions' answers.
    static BARS: RefCell<Vec<std::rc::Weak<Inner>>> = const { RefCell::new(Vec::new()) };
}

/// An extension's suggestions arrived ("omnibox_suggestions").
pub(crate) fn extension_suggestions(m: &serde_json::Value) {
    let text = |v: &serde_json::Value, k: &str| v[k].as_str().unwrap_or_default().to_owned();
    let extension = text(m, "extension");
    let bars = BARS.with_borrow(|l| l.iter().filter_map(std::rc::Weak::upgrade).collect::<Vec<_>>());
    let Some(bar) = bars.into_iter().find(|b| b.extension.borrow().as_deref() == Some(&extension)) else { return };
    if m["id"].as_u64() != Some(bar.generation.get()) {
        return;
    }
    let mut rows: Vec<Suggestion> = bar.rows.borrow().iter().take(1).cloned().collect();
    let Some(Suggestion::Extension { id, keyword, name, .. }) = rows.first().cloned() else { return };
    for s in m["suggestions"].as_array().into_iter().flatten().take(MATCHES + SEARCHES) {
        rows.push(Suggestion::Extension {
            id: id.clone(),
            keyword: keyword.clone(),
            content: text(s, "content"),
            label: text(s, "description"),
            name: name.clone(),
        });
    }
    bar.show(rows);
}

struct Inner {
    entry: gtk::Entry,
    /// The list, floating over the window under the address bar (an
    /// overlay, not a popover: those do not reliably show on Wayland without
    /// taking the keyboard).
    panel: gtk::Box,
    layer: gtk::Overlay,
    list: gtk::ListBox,
    prefs: Prefs,
    private: bool,
    go: Rc<dyn Fn(&str)>,
    rows: RefCell<Vec<Suggestion>>,
    /// What the user typed (the address bar may show a completion or the
    /// chosen row instead).
    typed: RefCell<String>,
    /// The address completed in place: (what was typed, the whole address).
    inline: RefCell<Option<(String, String)>>,
    /// Our own changes to the text are not typing.
    quiet: Cell<bool>,
    /// Requests for search suggestions; answers to older ones are dropped.
    generation: Cell<u64>,
    pending: RefCell<Option<glib::SourceId>>,
    /// The extension that has the address bar now.
    extension: RefCell<Option<String>>,
}

const CSS: &str = "
.omnibox { background: @popover_bg_color; color: @popover_fg_color; border-radius: 12px; padding: 6px;
  box-shadow: 0 1px 5px 1px alpha(black, .09), 0 2px 14px 3px alpha(black, .12), 0 0 0 1px alpha(black, .05); }
.omnibox list { background: none; }
.omnibox row { border-radius: 6px; }
";

/// Adds suggestions to `entry`, shown in `layer` (an overlay over the
/// window's content). `go` opens an address. They work as long as what is
/// returned is kept (it holds the entry: not by the entry itself).
#[must_use]
pub fn attach(
    entry: &gtk::Entry,
    layer: &gtk::Overlay,
    prefs: Prefs,
    private: bool,
    go: Rc<dyn Fn(&str)>,
    page: impl Fn() -> Option<String> + 'static,
) -> Rc<dyn std::any::Any> {
    thread_local!(static STYLED: Cell<bool> = const { Cell::new(false) });
    if !STYLED.replace(true) {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(CSS);
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
    }
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::Single)
        .activate_on_single_click(true)
        .focusable(false)
        .hexpand(true)
        .css_classes(["navigation-sidebar"])
        .build();
    let panel = gtk::Box::builder()
        .css_classes(["omnibox"])
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Start)
        .visible(false)
        .build();
    panel.append(&list);
    layer.add_overlay(&panel);
    let inner = Rc::new(Inner {
        entry: entry.clone(),
        panel,
        layer: layer.clone(),
        list,
        prefs,
        private,
        go,
        rows: RefCell::new(Vec::new()),
        typed: RefCell::new(String::new()),
        inline: RefCell::new(None),
        quiet: Cell::new(false),
        generation: Cell::new(0),
        pending: RefCell::new(None),
        extension: RefCell::new(None),
    });
    BARS.with_borrow_mut(|l| {
        l.retain(|b| b.strong_count() > 0);
        l.push(Rc::downgrade(&inner));
    });

    let weak = Rc::downgrade(&inner);
    entry.connect_changed(move |entry| {
        let Some(inner) = weak.upgrade() else { return };
        if inner.quiet.get() || !entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN) {
            return;
        }
        let mut text = entry.text().to_string();
        // typing replaces the completed part, which is selected; when the
        // selection was lost (an input method that missed our change), the
        // keys went in before it ("di" + "scor" + "scord.com/"): drop it
        let inline = inner.inline.take();
        if let Some(fixed) = inline.and_then(|(typed, full)| without_stale_completion(&text, &typed, &full)) {
            inner.set_text(&fixed);
            text = fixed;
        }
        let grew = {
            let typed = inner.typed.borrow();
            text.len() > typed.len() && text.starts_with(typed.as_str())
        };
        *inner.typed.borrow_mut() = text.clone();
        if grew && entry.position() as usize == text.chars().count() {
            inner.complete_later(&text);
        }
        inner.update(&text);
    });

    let weak = Rc::downgrade(&inner);
    inner.list.connect_row_activated(move |_, row| {
        if let Some(inner) = weak.upgrade() {
            inner.open(row.index());
        }
    });

    // Up, Down, Enter, Escape while typing
    let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
    let weak = Rc::downgrade(&inner);
    keys.connect_key_pressed(move |_, key, _, state| {
        let Some(inner) = weak.upgrade() else { return glib::Propagation::Proceed };
        // the second Escape takes back what was typed, as in Chrome
        if key == gtk::gdk::Key::Escape
            && !inner.panel.is_visible()
            && let Some(address) = page().filter(|a| *a != inner.entry.text())
        {
            inner.set_text(&address);
            inner.entry.select_region(0, -1);
            return glib::Propagation::Stop;
        }
        if !inner.panel.is_visible()
            || state.intersects(gtk::gdk::ModifierType::CONTROL_MASK | gtk::gdk::ModifierType::ALT_MASK)
        {
            return glib::Propagation::Proceed;
        }
        use gtk::gdk::Key;
        match key {
            Key::Down | Key::KP_Down => inner.step(1),
            Key::Up | Key::KP_Up => inner.step(-1),
            Key::Escape => {
                let typed = inner.typed.borrow().clone();
                inner.set_text(&typed);
                inner.hide();
            }
            Key::Return | Key::KP_Enter | Key::ISO_Enter => match inner.list.selected_row() {
                Some(row) => inner.open(row.index()),
                None if inner.extension.borrow().is_some() => inner.open(0),
                None => {
                    inner.hide();
                    return glib::Propagation::Proceed;
                }
            },
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    });
    entry.add_controller(keys);

    // leaving the address bar closes the list (a moment later, so a click
    // on a row still counts)
    let focus = gtk::EventControllerFocus::new();
    let weak = Rc::downgrade(&inner);
    focus.connect_leave(move |_| {
        let weak = weak.clone();
        glib::timeout_add_local_once(Duration::from_millis(150), move || {
            if let Some(inner) =
                weak.upgrade().filter(|i| !i.entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN))
            {
                inner.hide();
            }
        });
    });
    let weak = Rc::downgrade(&inner);
    focus.connect_enter(move |_| {
        if let Some(inner) = weak.upgrade() {
            *inner.typed.borrow_mut() = inner.entry.text().to_string();
        }
    });
    entry.add_controller(focus);
    let weak = Rc::downgrade(&inner);
    entry.connect_activate(move |_| {
        if let Some(inner) = weak.upgrade() {
            inner.hide();
        }
    });
    inner
}

/// `text` after typing on while `typed` was completed to `full`: what was
/// typed, when the completed part stayed behind the new keys.
fn without_stale_completion(text: &str, typed: &str, full: &str) -> Option<String> {
    let tail = full.get(typed.len()..)?;
    (!tail.is_empty() && text.len() > full.len() && text.starts_with(typed) && text.ends_with(tail))
        .then(|| text[..text.len() - tail.len()].to_string())
}

impl Inner {
    fn set_text(&self, text: &str) {
        self.quiet.set(true);
        self.entry.set_text(text);
        self.entry.set_position(-1);
        self.quiet.set(false);
    }

    fn hide(&self) {
        self.generation.set(self.generation.get() + 1);
        if let Some(id) = self.pending.take() {
            id.remove();
        }
        self.panel.set_visible(false);
        self.leave_extension();
    }

    /// The extension that had the address bar no longer has it.
    fn leave_extension(&self) {
        if let Some(id) = self.extension.take() {
            crate::extension_host::omnibox_event(&id, "cancelled", "", 0);
        }
    }

    /// `text` starts with an extension's keyword: the extension gets the
    /// rest.
    fn to_extension(&self, text: &str) -> bool {
        let found = (!self.private).then(|| text.split_once(' ')).flatten().and_then(|(word, rest)| {
            let word = word.to_lowercase();
            let e = crate::extensions::loaded().into_iter().find(|e| e.manifest.keyword.as_deref() == Some(&word))?;
            Some((e.id, e.manifest.name, word, rest.to_owned()))
        });
        let Some((id, name, keyword, content)) = found else {
            self.leave_extension();
            return false;
        };
        if self.extension.borrow().as_deref() != Some(&id) {
            self.leave_extension();
            *self.extension.borrow_mut() = Some(id.clone());
            crate::extension_host::omnibox_event(&id, "started", "", 0);
        }
        if let Some(p) = self.pending.take() {
            p.remove();
        }
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        let label = surf_engine::query_host(&serde_json::json!({"type": "omnibox_default", "extension": id}))
            .and_then(|v| v["description"].as_str().map(|d| d.replace("%s", &content)))
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| content.clone());
        let first = Suggestion::Extension { id: id.clone(), keyword, content: content.clone(), label, name };
        self.show(vec![first]);
        crate::extension_host::omnibox_event(&id, "changed", &content, generation as i32);
        true
    }

    /// Completes a visited site's address in place, the added part selected
    /// so the next key replaces it.
    fn complete_later(self: &Rc<Self>, text: &str) {
        if self.private {
            return;
        }
        let Some(full) = history::store().complete(text) else { return };
        let (this, text) = (Rc::downgrade(self), text.to_string());
        glib::idle_add_local_once(move || {
            let Some(this) = this.upgrade() else { return };
            // typed on in the meantime
            if this.entry.text() != text {
                return;
            }
            this.set_text(&full);
            this.entry.select_region(text.chars().count() as i32, -1);
            *this.inline.borrow_mut() = Some((text, full));
        });
    }

    fn update(self: &Rc<Self>, text: &str) {
        if text.trim().is_empty() {
            self.hide();
            return;
        }
        if self.to_extension(text) {
            return;
        }
        let mut rows = vec![self.default_row(text)];
        rows.extend(self.matches(text));
        self.show(rows.clone());
        // the search engine's suggestions, a moment after typing stops
        let Some(template) = (!self.private).then(|| self.prefs.suggest_template()).flatten() else { return };
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        if let Some(id) = self.pending.take() {
            id.remove();
        }
        let (this, words) = (Rc::downgrade(self), text.trim().to_string());
        let id = glib::timeout_add_local_once(Duration::from_millis(150), move || {
            let Some(this) = this.upgrade() else { return };
            this.pending.take();
            let url = address::search(&words, &template);
            glib::spawn_future_local(async move {
                let found = gio::spawn_blocking(move || fetch(&url)).await.unwrap_or_default();
                if this.generation.get() != generation {
                    return;
                }
                let mut rows = rows;
                for s in found.into_iter().filter(|s| !s.eq_ignore_ascii_case(&words)).take(SEARCHES) {
                    let s = Suggestion::Search(s);
                    if !rows.contains(&s) {
                        rows.push(s);
                    }
                }
                this.show(rows);
            });
        });
        *self.pending.borrow_mut() = Some(id);
    }

    /// What Enter does with the typed text.
    fn default_row(&self, text: &str) -> Suggestion {
        let template = self.prefs.search_template();
        match address::to_uri(text, &template) {
            Some(uri) if uri != address::search(text, &template) => {
                Suggestion::Go { url: uri, title: String::new(), starred: false }
            }
            _ => Suggestion::Search(text.trim().to_string()),
        }
    }

    /// Bookmarks, then history.
    fn matches(&self, text: &str) -> Vec<Suggestion> {
        let words: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
        let hit = |s: &str, t: &str| {
            let (s, t) = (s.to_lowercase(), t.to_lowercase());
            words.iter().all(|w| s.contains(w.as_str()) || t.contains(w.as_str()))
        };
        let mut out: Vec<Suggestion> = Vec::new();
        let marks = bookmarks::store().items();
        for b in marks.iter().filter(|b| hit(&b.url, &b.title)).take(3) {
            out.push(Suggestion::Go { url: b.url.clone(), title: b.title.clone(), starred: true });
        }
        if !self.private {
            for e in history::store().search(text, MATCHES) {
                if out.len() >= MATCHES {
                    break;
                }
                if !out.iter().any(|s| matches!(s, Suggestion::Go { url, .. } if *url == e.url)) {
                    let starred = marks.iter().any(|b| b.url == e.url);
                    out.push(Suggestion::Go { url: e.url, title: e.title, starred });
                }
            }
        }
        out
    }

    fn show(&self, rows: Vec<Suggestion>) {
        while let Some(c) = self.list.first_child() {
            self.list.remove(&c);
        }
        let engine = self.prefs.search_engine_name();
        for (i, s) in rows.iter().enumerate() {
            self.list.append(&row(s, i == 0, &engine));
        }
        *self.rows.borrow_mut() = rows;
        if !self.panel.is_visible() {
            // under the address bar, as wide
            if let Some(b) = self.entry.compute_bounds(&self.layer) {
                self.panel.set_margin_start(b.x() as i32);
                self.panel.set_margin_top((b.y() + b.height()) as i32 + 4);
                self.panel.set_width_request(b.width() as i32);
            }
            self.panel.set_visible(true);
        }
    }

    fn step(&self, by: i32) {
        let n = self.rows.borrow().len() as i32;
        if n == 0 {
            return;
        }
        let i = self.list.selected_row().map_or(if by > 0 { -1 } else { n }, |r| r.index()) + by;
        if i < 0 || i >= n {
            // back to what was typed
            self.list.unselect_all();
            let typed = self.typed.borrow().clone();
            self.set_text(&typed);
            return;
        }
        if let Some(row) = self.list.row_at_index(i) {
            self.list.select_row(Some(&row));
        }
        let text = self.rows.borrow()[i as usize].text();
        self.set_text(&text);
    }

    fn open(&self, index: i32) {
        let Some(s) = self.rows.borrow().get(index as usize).cloned() else { return };
        if let Suggestion::Extension { id, content, .. } = &s {
            self.extension.take();
            self.hide();
            self.set_text(&crate::extension_host::leave_address_bar());
            return crate::extension_host::omnibox_event(id, "entered", content, 0);
        }
        self.hide();
        let url = match &s {
            Suggestion::Go { url, .. } => url.clone(),
            Suggestion::Search(words) => address::search(words, &self.prefs.search_template()),
            Suggestion::Extension { .. } => return,
        };
        self.set_text(&url);
        (self.go)(&url);
    }
}

fn row(s: &Suggestion, first: bool, engine: &str) -> gtk::ListBoxRow {
    let line = gtk::Box::builder().spacing(10).margin_top(2).margin_bottom(2).build();
    let (icon, title, detail) = match s {
        Suggestion::Go { url, title, starred } => {
            let icon = if *starred {
                gtk::Image::from_icon_name("starred-symbolic")
            } else if title.is_empty() {
                gtk::Image::from_icon_name("web-browser-symbolic")
            } else {
                favicons::image(url)
            };
            let label = if title.is_empty() { history::bare(url).to_string() } else { title.clone() };
            (icon, label, if title.is_empty() { String::new() } else { history::bare(url).to_string() })
        }
        Suggestion::Search(words) => (
            gtk::Image::from_icon_name("system-search-symbolic"),
            words.clone(),
            if first && !engine.is_empty() { format!("{engine} Search") } else { String::new() },
        ),
        Suggestion::Extension { label, name, .. } => (
            gtk::Image::from_icon_name("application-x-addon-symbolic"),
            if label.is_empty() { name.clone() } else { label.clone() },
            if first && !label.is_empty() { name.clone() } else { String::new() },
        ),
    };
    icon.set_pixel_size(16);
    line.append(&icon);
    line.append(&gtk::Label::builder().label(&title).ellipsize(gtk::pango::EllipsizeMode::End).xalign(0.0).build());
    if !detail.is_empty() {
        line.append(&gtk::Label::builder().label("—").css_classes(["dim-label"]).build());
        line.append(
            &gtk::Label::builder()
                .label(&detail)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .xalign(0.0)
                .hexpand(true)
                .css_classes(["dim-label"])
                .build(),
        );
    }
    gtk::ListBoxRow::builder().child(&line).focusable(false).build()
}

/// The engine's suggestions for a query (OpenSearch: `["q", ["a", "b"]]`).
fn fetch(url: &str) -> Vec<String> {
    let agent = crate::http::agent(crate::http::Timeouts { whole: Some(3), ..Default::default() }, Some("Mozilla/5.0"));
    let Ok(text) = crate::http::text(&agent, url, 1 << 20) else { return Vec::new() };
    serde_json::from_str(&text).map(|v| parse(&v)).unwrap_or_default()
}

fn parse(value: &serde_json::Value) -> Vec<String> {
    value[1].as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #[test]
    fn opensearch() {
        let v = serde_json::json!(["rust gt", ["rust gtk", "rust gtk4"]]);
        assert_eq!(super::parse(&v), ["rust gtk", "rust gtk4"]);
        assert!(super::parse(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn stale_completion() {
        let f = |t| super::without_stale_completion(t, "di", "discord.com/");
        assert_eq!(f("discorscord.com/").as_deref(), Some("discor"));
        assert_eq!(f("discord.com/"), None);
        assert_eq!(f("dis"), None);
        assert_eq!(f("di"), None);
    }
}
