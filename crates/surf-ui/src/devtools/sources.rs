//! The Sources panel: the page's scripts (and the files they were made of,
//! when a source map tells), breakpoints in them, and where the page is when
//! it is paused: its calls and their variables, step by step. It is
//! Chromium's debugger, turned on when the panel is first looked at; the
//! page, its frames of other sites and its workers each have one. Scripts,
//! style sheets and pages can be changed here (`edits`).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use serde_json::{Value, json};
use surf_engine::DevTools;

use super::code::{CodeView, Mark, laid_out, line as line_label};
use super::coverage::Parts;
use super::edits::Edits;
use super::page::{Frame, Page, fetch};
use super::pauses::{self, Pauses};
use super::source_map::{MAX_MAP, SourceMap};
use super::{network, remote};

/// How a script that is laid out anew is called.
const LAID_OUT: &str = " (formatted)";

struct File {
    url: String,
    session: Rc<DevTools>,
    /// The newest script from there.
    script: String,
    frame: String,
    /// The file is that script, not a page with scripts in it.
    whole: bool,
    /// Where the script starts in the page.
    start: i64,
    /// What a script was made of.
    map: Map,
    /// The script this file is a part of, and its number in that one's map.
    part_of: Option<(String, usize)>,
    /// The style sheet this is, not a script.
    style: Option<String>,
    module: bool,
}

#[derive(Clone, Default)]
enum Map {
    #[default]
    None,
    /// It is being fetched.
    Coming,
    There(Arc<SourceMap>),
}

impl Map {
    fn get(&self) -> Option<&Arc<SourceMap>> {
        match self {
            Map::There(map) => Some(map),
            _ => None,
        }
    }
}

/// A place in a file: its URL, line and column (from 0).
type Place = (String, u32, u32);

#[derive(Clone)]
struct Breakpoint {
    /// Its number here, and what each debugger calls it.
    number: u64,
    ids: Vec<(Rc<DevTools>, String)>,
    url: String,
    line: u32,
    /// Where that is in the script Chromium runs.
    at: Place,
    /// When to pause there, or what to write.
    expression: String,
    kind: Mark,
}

impl Breakpoint {
    /// What Chromium is asked before it pauses.
    fn condition(&self) -> String {
        match self.kind {
            Mark::Pause => String::new(),
            Mark::Condition => self.expression.clone(),
            Mark::Log => format!("console.log({}), false", self.expression),
        }
    }
}

/// (the call's id, and whose debugger it is)
type OnPause = Box<dyn Fn(Option<(Rc<DevTools>, String)>)>;

/// Shows a text, and whether it is all of a file that can be changed.
type Shows = Box<dyn FnOnce(&str, bool)>;

pub(crate) struct Sources {
    pub root: gtk::Box,
    page: Rc<Page>,
    code: Rc<CodeView>,
    files: RefCell<Vec<File>>,
    /// What the files are called, in the same order.
    names: gtk::StringList,
    chooser: gtk::DropDown,
    empty: gtk::Label,
    find: gtk::SearchEntry,
    /// The URL of the text shown.
    shown: RefCell<Option<String>>,
    /// Counts the texts asked for: an older reply is dropped.
    request: Cell<u64>,
    /// A line to go to once its file is there.
    wanted: RefCell<Option<Place>>,
    enabled: Cell<bool>,
    /// Pauses on exceptions nothing catches.
    exceptions: gtk::ToggleButton,
    /// Lays the script out anew.
    format: gtk::Button,
    numbers: Cell<u64>,
    /// Whose debugger is paused.
    paused: RefCell<Option<Rc<DevTools>>>,
    breakpoints: RefCell<Vec<Breakpoint>>,
    breakpoint_list: gtk::ListBox,
    pause: gtk::Button,
    steps: Vec<gtk::Button>,
    status: gtk::Label,
    paused_box: gtk::Box,
    calls: gtk::ListBox,
    scopes: gtk::Box,
    /// The calls the page is paused in, the innermost first.
    frames: RefCell<Vec<Value>>,
    /// Hears the call shown while the page is paused, and None when it goes on.
    pub on_pause: RefCell<Option<OnPause>>,
    pauses: Rc<Pauses>,
    edits: Edits,
    reload: Box<dyn Fn()>,
    /// Style sheets that are listed once the scripts are.
    sheets: RefCell<Vec<File>>,
    listed: Cell<bool>,
    /// The file to show when it comes (back).
    back: RefCell<Option<String>>,
    /// The browser's own scripts in the page, by session, and their hashes.
    ours: RefCell<HashSet<(Option<String>, String)>>,
    our_hashes: RefCell<HashSet<String>>,
    /// What of a file was not used.
    unused: RefCell<Option<(String, Parts)>>,
    /// The text shown as it is in the page, when it can be changed.
    text: RefCell<Option<String>>,
    /// Changes that were not applied yet, by file.
    drafts: RefCell<HashMap<String, String>>,
    edit: gtk::Button,
    save: gtk::Button,
    edit_bar: gtk::Box,
    message: gtk::Label,
    changes: gtk::Box,
    change_list: gtk::ListBox,
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn number(v: &Value, key: &str) -> i64 {
    v.get(key).and_then(Value::as_i64).unwrap_or(0)
}

/// "app.js – a.example/js/app.js": the name first, the list is narrow.
fn title(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    format!("{} – {rest}", network::name_of(url))
}

/// Why the page is paused.
fn reason(p: &Value) -> String {
    if let Some(why) = pauses::reason(p) {
        return why;
    }
    match str_of(p, "reason") {
        "exception" | "promiseRejection" => {
            let what = p.pointer("/data/description").and_then(Value::as_str);
            let what = what.or_else(|| p.pointer("/data/value").and_then(Value::as_str)).unwrap_or("");
            format!("Paused on exception: {}", what.lines().next().unwrap_or(""))
        }
        _ if p.get("hitBreakpoints").and_then(Value::as_array).is_some_and(|b| !b.is_empty()) => {
            "Paused on breakpoint".into()
        }
        _ => "Paused".into(),
    }
}

fn scope_name(scope: &Value) -> String {
    let kind = match str_of(scope, "type") {
        "local" => "Local",
        "closure" => "Closure",
        "global" => "Global",
        "block" => "Block",
        "script" => "Script",
        "module" => "Module",
        "catch" => "Catch",
        "with" => "With",
        "eval" => "Eval",
        _ => "Scope",
    };
    match str_of(scope, "name") {
        "" => kind.into(),
        name => format!("{kind} ({name})"),
    }
}

/// Rows with a text cut at its end: files have long names.
pub(super) fn file_factory() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            let label = gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build();
            item.set_child(Some(&label));
        }
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        if let (Some(label), Some(text)) =
            (item.child().and_downcast::<gtk::Label>(), item.item().and_downcast::<gtk::StringObject>())
        {
            label.set_label(&text.string());
            label.set_tooltip_text(Some(&text.string()));
        }
    });
    factory
}

fn section(title: &str, child: &impl IsA<gtk::Widget>) -> gtk::Box {
    let section = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).build();
    section.append(&gtk::Label::builder().label(title).xalign(0.0).css_classes(["heading"]).build());
    section.append(child);
    section
}

impl Sources {
    pub fn new(page: Rc<Page>, reload: impl Fn() + 'static) -> Rc<Self> {
        let names = gtk::StringList::new(&[]);
        let expression =
            gtk::PropertyExpression::new(gtk::StringObject::static_type(), gtk::Expression::NONE, "string");
        let chooser = gtk::DropDown::builder()
            .model(&names)
            .expression(&expression)
            .enable_search(true)
            .search_match_mode(gtk::StringFilterMatchMode::Substring)
            .factory(&file_factory())
            .hexpand(true)
            .build();
        super::name(&chooser, "File");
        let button = |icon: &str, tooltip: &str| {
            let b = crate::ui::icon_button(icon, tooltip);
            b.add_css_class("flat");
            b
        };
        let pause = button("media-playback-pause-symbolic", "Pause");
        let steps = vec![
            button("go-next-symbolic", "Step Over"),
            button("go-down-symbolic", "Step Into"),
            button("go-up-symbolic", "Step Out"),
        ];
        let exceptions = gtk::ToggleButton::builder()
            .icon_name("dialog-warning-symbolic")
            .tooltip_text("Pause on Uncaught Exceptions")
            .css_classes(["flat"])
            .build();
        let bar = gtk::Box::builder().spacing(6).margin_start(6).margin_end(6).margin_top(6).margin_bottom(6).build();
        bar.append(&chooser);
        bar.append(&pause);
        steps.iter().for_each(|b| {
            b.set_sensitive(false);
            bar.append(b);
        });
        bar.append(&exceptions);
        let format = button("format-justify-left-symbolic", "Format This Script");
        let find = gtk::SearchEntry::builder().placeholder_text("Find in File").hexpand(true).build();
        let find_bar = gtk::Box::builder().spacing(6).margin_start(6).margin_end(6).margin_bottom(6).build();
        find_bar.append(&find);
        find_bar.append(&format);
        let edit = button("document-edit-symbolic", "Edit This File");
        let save = button("document-save-symbolic", "Save This File…");
        edit.set_sensitive(false);
        find_bar.append(&edit);
        find_bar.append(&save);

        let message = gtk::Label::builder().xalign(0.0).wrap(true).hexpand(true).build();
        message.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        let cancel = gtk::Button::builder().label("Cancel").valign(gtk::Align::Center).build();
        let apply = gtk::Button::builder().label("Apply").valign(gtk::Align::Center).build();
        apply.set_tooltip_text(Some("Apply (Ctrl+S)"));
        apply.add_css_class("suggested-action");
        let edit_bar = gtk::Box::builder().spacing(6).margin_start(6).margin_end(6).margin_bottom(6).build();
        edit_bar.append(&message);
        edit_bar.append(&cancel);
        edit_bar.append(&apply);
        edit_bar.set_visible(false);

        // set once the panel exists
        let me: Rc<RefCell<std::rc::Weak<Sources>>> = Rc::default();
        let m = me.clone();
        let n = me.clone();
        let code = CodeView::new(
            move |line| {
                if let Some(s) = m.borrow().upgrade() {
                    s.toggle_breakpoint(line);
                }
            },
            move |line, place| {
                if let Some(s) = n.borrow().upgrade() {
                    s.ask_condition(line, &place);
                }
            },
        );
        let empty = gtk::Label::builder()
            .label("The page has no scripts or style sheets")
            .css_classes(["dim-label"])
            .can_target(false)
            .build();
        let overlay = gtk::Overlay::builder().child(&code.root).vexpand(true).build();
        overlay.add_overlay(&empty);

        let status = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["heading", "warning"]).build();
        let list = || gtk::ListBox::builder().selection_mode(gtk::SelectionMode::Browse).css_classes(["card"]).build();
        let calls = list();
        let scopes = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        let paused_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).visible(false).build();
        paused_box.append(&status);
        paused_box.append(&section("Call Stack", &calls));
        paused_box.append(&section("Variables", &scopes));
        let breakpoint_list = list();
        breakpoint_list.set_selection_mode(gtk::SelectionMode::None);
        breakpoint_list.set_placeholder(Some(
            &gtk::Label::builder()
                .label("Click a line's number to pause there, right-click it for a condition")
                .wrap(true)
                .justify(gtk::Justification::Center)
                .margin_top(6)
                .margin_bottom(6)
                .css_classes(["dim-label"])
                .build(),
        ));
        let state = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_start(8)
            .margin_end(8)
            .margin_top(8)
            .margin_bottom(8)
            .build();
        state.append(&paused_box);
        state.append(&section("Breakpoints", &breakpoint_list));
        let pauses = Pauses::new(page.clone());
        state.append(&section("Pause On", &pauses.root));
        let change_list = list();
        change_list.set_selection_mode(gtk::SelectionMode::None);
        let changes = section("Changed Files", &change_list);
        changes.set_visible(false);
        state.append(&changes);
        let paned = super::split(
            &overlay,
            &gtk::ScrolledWindow::builder().child(&state).hscrollbar_policy(gtk::PolicyType::Never).build(),
            65,
        );
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        root.append(&bar);
        root.append(&find_bar);
        root.append(&edit_bar);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&paned);

        let sources = Rc::new(Self {
            root,
            pauses,
            edits: Edits::new(page.clone()),
            reload: Box::new(reload),
            sheets: RefCell::default(),
            listed: Cell::new(false),
            back: RefCell::default(),
            ours: RefCell::default(),
            our_hashes: RefCell::default(),
            unused: RefCell::default(),
            text: RefCell::default(),
            drafts: RefCell::default(),
            edit,
            save,
            edit_bar,
            message,
            changes,
            change_list,
            page,
            code,
            files: RefCell::default(),
            names,
            chooser,
            empty,
            find,
            shown: RefCell::default(),
            request: Cell::new(0),
            wanted: RefCell::default(),
            enabled: Cell::new(false),
            exceptions,
            format,
            numbers: Cell::new(0),
            paused: RefCell::default(),
            breakpoints: RefCell::default(),
            breakpoint_list,
            pause,
            steps,
            status,
            paused_box,
            calls,
            scopes,
            frames: RefCell::default(),
            on_pause: RefCell::default(),
        });
        *me.borrow_mut() = Rc::downgrade(&sources);

        let weak = Rc::downgrade(&sources);
        sources.root.connect_map(move |_| {
            if let Some(s) = weak.upgrade() {
                s.enable();
            }
        });
        let weak = Rc::downgrade(&sources);
        sources.chooser.connect_selected_notify(move |c| {
            if let Some(s) = weak.upgrade() {
                s.show_file(c.selected() as usize, None);
            }
        });
        let weak = Rc::downgrade(&sources);
        sources.pause.connect_clicked(move |_| {
            let Some(s) = weak.upgrade() else { return };
            let paused = s.paused.borrow().clone();
            match paused {
                Some(session) => session.send("Debugger.resume", json!({})),
                None => s.page.all().iter().for_each(|d| d.send("Debugger.pause", json!({}))),
            }
        });
        for (button, method) in sources.steps.iter().zip(["stepOver", "stepInto", "stepOut"]) {
            let weak = Rc::downgrade(&sources);
            button.connect_clicked(move |_| {
                let paused = weak.upgrade().and_then(|s| s.paused.borrow().clone());
                if let Some(session) = paused {
                    session.send(&format!("Debugger.{method}"), json!({}));
                }
            });
        }
        let weak = Rc::downgrade(&sources);
        sources.exceptions.connect_toggled(move |_| {
            if let Some(s) = weak.upgrade() {
                s.page.all().iter().for_each(|d| s.watch_exceptions(d));
            }
        });
        let weak = Rc::downgrade(&sources);
        sources.format.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.format_shown();
            }
        });
        let weak = Rc::downgrade(&sources);
        sources.edit.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                let shown = s.shown.borrow().clone();
                let style = shown.is_some() && s.stoppable().is_none();
                s.set_editing(
                    true,
                    if style {
                        "Changes stay until DevTools closes."
                    } else {
                        "Changes stay until DevTools closes. Applying them reloads the page."
                    },
                );
            }
        });
        let weak = Rc::downgrade(&sources);
        sources.save.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.save_shown();
            }
        });
        let weak = Rc::downgrade(&sources);
        cancel.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.show_as_is();
            }
        });
        let weak = Rc::downgrade(&sources);
        apply.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.apply();
            }
        });
        // (Ctrl+S, which the window has: it asks here first)
        let ctrl_s = gio::SimpleAction::new("save", None);
        let weak = Rc::downgrade(&sources);
        ctrl_s.connect_activate(move |_, _| {
            if let Some(s) = weak.upgrade() {
                if s.code.view.is_editable() { s.apply() } else { s.save_shown() }
            }
        });
        let group = gio::SimpleActionGroup::new();
        group.add_action(&ctrl_s);
        sources.root.insert_action_group("sources", Some(&group));
        let weak = Rc::downgrade(&sources);
        sources.find.connect_activate(move |f| {
            if let Some(s) = weak.upgrade() {
                let there = s.code.find(&f.text());
                if there { f.remove_css_class("error") } else { f.add_css_class("error") }
            }
        });
        sources.find.connect_search_changed(|f| f.remove_css_class("error"));
        let weak = Rc::downgrade(&sources);
        sources.calls.connect_row_selected(move |_, row| {
            if let (Some(s), Some(row)) = (weak.upgrade(), row) {
                s.show_call(row.index() as usize);
            }
        });
        sources
    }

    /// Before the panel goes: Chromium would keep the breakpoints for the next
    /// one, which knows nothing of them.
    pub fn forget(&self) {
        self.pauses.forget();
        self.edits.forget();
        for b in self.breakpoints.take() {
            remove(&b);
        }
        if self.enabled.get() {
            self.exceptions.set_active(false);
            self.page.all().iter().for_each(|d| self.watch_exceptions(d));
        }
    }

    fn watch_exceptions(&self, session: &DevTools) {
        let state = if self.exceptions.is_active() { "uncaught" } else { "none" };
        session.send("Debugger.setPauseOnExceptions", json!({ "state": state }));
    }

    /// Turns the debugger on: it tells of the scripts there are.
    fn enable(self: &Rc<Self>) {
        if self.enabled.replace(true) {
            return;
        }
        for frame in self.page.frames() {
            frame.session.send("Debugger.enable", json!({}));
        }
        let weak = Rc::downgrade(self);
        self.page.session.call("Debugger.enable", json!({}), move |_| {
            // (one that is in no script known now: the page itself)
            let Some(s) = weak.upgrade() else { return };
            // (after the scripts: those are looked at more)
            s.listed.set(true);
            s.sheets.take().into_iter().for_each(|f| s.add_file(f));
            if let Some((url, line, column)) = s.wanted.take() {
                s.open(&url, line, column);
            }
        });
    }

    /// Pauses when something happens to an element, or no longer.
    pub fn pause_on_element(self: &Rc<Self>, session: &Rc<DevTools>, node: i64, change: &str, name: &str) {
        self.enable();
        self.pauses.toggle_element(session, node, change, name);
    }

    /// Shows a file with what was not used of it marked.
    pub fn show_unused(self: &Rc<Self>, url: &str, parts: Parts) {
        *self.unused.borrow_mut() = Some((url.into(), parts));
        match self.file(url) {
            Some(at) => {
                if self.shown.borrow().as_deref() == Some(url) {
                    // (its text is asked for again)
                    self.put_aside();
                    self.shown.take();
                }
                self.show_file(at, None);
            }
            // (the panel was not looked at before)
            None => *self.back.borrow_mut() = Some(url.into()),
        }
    }

    /// The page is there: a file that did not come back by now will not.
    pub fn loaded(self: &Rc<Self>) {
        let (weak, back) = (Rc::downgrade(self), self.back.borrow().clone());
        // (but for the maps of its scripts)
        glib::timeout_add_local_once(std::time::Duration::from_secs(2), move || {
            if let Some(s) = weak.upgrade().filter(|s| *s.back.borrow() == back) {
                s.back.take();
            }
        });
    }

    fn add_file(self: &Rc<Self>, file: File) {
        // (a page is not taken for the styles in it)
        if file.style.is_some()
            && let Some(at) = self.file(&file.url)
        {
            let mut files = self.files.borrow_mut();
            if files[at].style.is_some() {
                files[at] = file;
            }
            return;
        }
        self.empty.set_visible(false);
        let url = file.url.clone();
        self.files.borrow_mut().push(file);
        self.names.append(&title(&url));
        if self.back.borrow().as_deref() == Some(url.as_str()) {
            self.back.take();
            let last = self.files.borrow().len() - 1;
            self.show_file(last, None);
        }
    }

    /// Lets the text shown be changed, or no longer.
    fn set_editing(&self, on: bool, message: &str) {
        self.code.set_editing(on);
        self.edit_bar.set_visible(on);
        self.say(message, false);
        self.edit.set_sensitive(!on && self.text.borrow().is_some());
        self.format.set_visible(!on);
    }

    /// Writes the file shown to one of the user's.
    fn save_shown(&self) {
        let url = self.shown.borrow().clone();
        if let Some(url) = url {
            super::save_file(&self.root, &network::name_of(&url), self.code.text().into_bytes());
        }
    }

    fn say(&self, message: &str, wrong: bool) {
        self.message.set_label(message);
        self.message.set_css_classes(if wrong { &["error"] } else { &["dim-label"] });
    }

    /// The file is shown no longer: what was typed waits for it.
    fn put_aside(&self) {
        if self.code.view.is_editable()
            && let Some(url) = self.shown.borrow().clone()
        {
            let text = self.code.text();
            if self.text.borrow().as_ref() != Some(&text) {
                self.drafts.borrow_mut().insert(url, text);
            }
        }
        self.text.take();
        self.set_editing(false, "");
    }

    /// The file as it is in the page, without what was typed.
    fn show_as_is(&self) {
        let text = self.text.borrow().clone();
        if let (Some(text), Some(url)) = (text, self.shown.borrow().clone()) {
            self.drafts.borrow_mut().remove(&url);
            let line = self.code.cursor_line();
            self.code.set_text(&text);
            self.code.go_to(line);
        }
        self.set_editing(false, "");
        self.mark_breakpoints();
        self.mark_here();
    }

    /// Gives the page what was typed.
    fn apply(self: &Rc<Self>) {
        let Some(url) = self.shown.borrow().clone() else { return };
        let Some(at) = self.file(&url) else { return };
        let (session, whole, style, module) = {
            let files = self.files.borrow();
            let f = &files[at];
            (f.session.clone(), f.whole, f.style.clone(), f.module)
        };
        let text = self.code.text();
        if self.text.borrow().as_ref() == Some(&text) {
            return self.show_as_is();
        }
        let weak = Rc::downgrade(self);
        if let Some(id) = style {
            let params = json!({ "styleSheetId": id, "text": text });
            return session.call("CSS.setStyleSheetText", params, move |r| match (weak.upgrade(), r) {
                (Some(s), Ok(_)) => s.applied(&url, text),
                (Some(s), Err(e)) => s.say(&e, true),
                _ => {}
            });
        }
        // Chromium cannot change a script that runs: the page loads again,
        // with the new one.
        let load = move |s: &Rc<Self>, text: String| {
            s.applied(&url, text);
            (s.reload)();
        };
        if !whole || module {
            return load(self, text);
        }
        // (whether it is one at all; a module is not read as a script)
        let params = json!({ "expression": text, "sourceURL": "", "persistScript": false });
        session.call("Runtime.compileScript", params, move |r| {
            let Some(s) = weak.upgrade() else { return };
            match r.as_ref().ok().and_then(|r| r.get("exceptionDetails")) {
                Some(details) => {
                    let what = details.pointer("/exception/description").and_then(Value::as_str);
                    let what = what.unwrap_or(str_of(details, "text")).lines().next().unwrap_or("");
                    s.say(&format!("Line {}: {what}", number(details, "lineNumber") + 1), true);
                }
                None => load(&s, text),
            }
        });
    }

    /// The page has that text now, also when it loads again.
    fn applied(self: &Rc<Self>, url: &str, text: String) {
        self.edits.set(url, Some(text.clone()));
        self.drafts.borrow_mut().remove(url);
        self.unused.take();
        // (made of the old one)
        let laid_out = self.file(&format!("{url}{LAID_OUT}"));
        if let Some(at) = laid_out {
            self.remove_file(at);
            if let Some(at) = self.file(url) {
                self.files.borrow_mut()[at].map = Map::None;
            }
        }
        self.show_changes();
        if self.shown.borrow().as_deref() == Some(url) {
            *self.text.borrow_mut() = Some(text);
            self.show_as_is();
            self.format.set_sensitive(self.file(url).is_some_and(|at| {
                let f = &self.files.borrow()[at];
                f.whole && f.style.is_none()
            }));
        }
    }

    fn show_changes(self: &Rc<Self>) {
        super::empty(&self.change_list);
        self.changes.set_visible(self.edits.any());
        for url in self.edits.urls() {
            let row = gtk::Box::builder().spacing(6).margin_start(8).margin_end(2).build();
            let label = line_label(&network::name_of(&url));
            label.set_tooltip_text(Some(&url));
            label.set_hexpand(true);
            row.append(&label);
            let undo = crate::ui::row_button("edit-undo-symbolic", "Undo Changes and Reload");
            let weak = Rc::downgrade(self);
            undo.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.edits.set(&url, None);
                    s.show_changes();
                    (s.reload)();
                }
            });
            row.append(&undo);
            self.change_list.append(&gtk::ListBoxRow::builder().child(&row).activatable(false).build());
        }
    }

    fn remove_file(&self, at: usize) {
        let gone = self.files.borrow_mut().remove(at);
        if self.shown.borrow().as_deref() == Some(gone.url.as_str()) {
            self.request.set(self.request.get() + 1);
            self.put_aside();
            self.shown.take();
            self.code.set_text("");
            self.mark_breakpoints();
        }
        self.names.remove(at as u32);
        self.empty.set_visible(self.files.borrow().is_empty());
    }

    /// A frame or worker that came: it pauses where the others do.
    pub fn attached(self: &Rc<Self>, frame: &Frame) {
        if !self.enabled.get() {
            return;
        }
        frame.session.send("Debugger.enable", json!({}));
        self.watch_exceptions(&frame.session);
        self.pauses.attached(&frame.session);
        if self.edits.any() {
            self.edits.watch(&frame.session);
        }
        let numbers: Vec<u64> = self.breakpoints.borrow().iter().map(|b| b.number).collect();
        numbers.into_iter().for_each(|n| self.set_in(&frame.session, n));
    }

    pub fn detached(self: &Rc<Self>, frame: &Frame) {
        self.drop_files(&frame.session);
        for b in self.breakpoints.borrow_mut().iter_mut() {
            b.ids.retain(|(s, _)| s.id() != frame.session.id());
        }
        if self.paused.borrow().as_ref().is_some_and(|s| s.id() == frame.session.id()) {
            self.set_paused(None);
        }
    }

    /// The files of a session are gone.
    fn drop_files(&self, session: &DevTools) {
        self.sheets.borrow_mut().retain(|f| f.session.id() != session.id());
        let mut at = 0;
        loop {
            let next = self.files.borrow().get(at).map(|f| f.session.id() == session.id());
            match next {
                None => break,
                Some(false) => at += 1,
                Some(true) => self.remove_file(at),
            }
        }
    }

    fn file(&self, url: &str) -> Option<usize> {
        self.files.borrow().iter().position(|f| f.url == url)
    }

    /// Shows a place of a script, or of the file it was made from.
    pub fn open(self: &Rc<Self>, url: &str, line: u32, column: u32) {
        let coming = self.files.borrow().iter().any(|f| f.url == url && matches!(f.map, Map::Coming));
        let (url, line, column) = self.original((url.into(), line, column));
        match self.file(&url).filter(|_| !coming) {
            Some(at) => self.show_file(at, Some((line, column))),
            None => *self.wanted.borrow_mut() = Some((url, line, column)),
        }
    }

    /// A place in a script as the file it was made from has it.
    fn original(&self, place: Place) -> Place {
        let files = self.files.borrow();
        let map = files.iter().find(|f| f.url == place.0).and_then(|f| f.map.get());
        let there = map.and_then(|map| Some((map, map.original(place.1, place.2)?)));
        match there {
            Some((map, (source, line, column))) => (map.sources[source].url.clone(), line, column),
            None => place,
        }
    }

    /// Where a line of a file is in the script Chromium runs, and the line
    /// it is by then (the next with something to run).
    fn generated(&self, url: &str, line: u32) -> (u32, Place) {
        let files = self.files.borrow();
        let part = files.iter().find(|f| f.url == url).and_then(|f| f.part_of.as_ref());
        let place = part.and_then(|(script, number)| {
            let map = files.iter().find(|f| f.url == *script)?.map.get()?;
            let (line, to_line, to_column) = map.generated(*number, line)?;
            Some((line, (script.clone(), to_line, to_column)))
        });
        place.unwrap_or_else(|| (line, (url.to_string(), line, 0)))
    }

    fn show_file(self: &Rc<Self>, at: usize, place: Option<(u32, u32)>) {
        let (url, session, script, frame, whole, start, part, style) = match self.files.borrow().get(at) {
            Some(f) => (
                f.url.clone(),
                f.session.clone(),
                f.script.clone(),
                f.frame.clone(),
                f.whole,
                f.start,
                f.part_of.clone(),
                f.style.clone(),
            ),
            None => return,
        };
        if let Some((line, column)) = place {
            *self.wanted.borrow_mut() = Some((url.clone(), line, column));
        }
        if self.chooser.selected() as usize != at {
            // (which comes here again)
            return self.chooser.set_selected(at as u32);
        }
        if self.shown.borrow().as_deref() == Some(url.as_str()) {
            return self.arrive();
        }
        self.put_aside();
        self.format.set_sensitive(whole && part.is_none() && style.is_none());
        let request = self.request.get() + 1;
        self.request.set(request);
        let show = {
            let (weak, url) = (Rc::downgrade(self), url.clone());
            // (`all`: it is all of a file that can be changed)
            move |text: &str, all: bool| {
                let Some(s) = weak.upgrade().filter(|s| s.request.get() == request) else { return };
                let draft = s.drafts.borrow_mut().remove(&url).filter(|_| all);
                s.code.set_text(draft.as_deref().unwrap_or(text));
                *s.shown.borrow_mut() = Some(url.clone());
                *s.text.borrow_mut() = all.then(|| text.to_string());
                s.set_editing(draft.is_some(), "These changes are not applied yet.");
                let unused = s.unused.borrow();
                if let Some((_, parts)) = unused.as_ref().filter(|(of, _)| all && whole && *of == url) {
                    s.code.set_unused(text, parts);
                }
                s.mark_breakpoints();
                s.mark_here();
                s.arrive();
            }
        };
        if let Some((of, number)) = part {
            let map = self.file(&of).and_then(|at| self.files.borrow()[at].map.get().cloned());
            return match map.as_ref().and_then(|m| m.sources[number].text.as_deref()) {
                Some(text) => show(text, false),
                None => fetch(session, &frame, &url, move |r| match r {
                    Ok(text) => show(&String::from_utf8_lossy(&text), false),
                    Err(e) => show(&format!("// {e}"), false),
                }),
            };
        }
        if let Some(id) = style {
            return session.call("CSS.getStyleSheetText", json!({ "styleSheetId": id }), move |r| match r {
                Ok(r) => show(str_of(&r, "text"), true),
                Err(e) => show(&format!("/* {e} */"), false),
            });
        }
        // the script alone, at its place in the page
        let d = session.clone();
        let script_source = move |show: Shows| {
            d.call("Debugger.getScriptSource", json!({ "scriptId": script }), move |r| match r {
                Ok(r) if whole => show(str_of(&r, "scriptSource"), true),
                Ok(r) => {
                    let text = format!("{}{}", "\n".repeat(start.max(0) as usize), str_of(&r, "scriptSource"));
                    show(&text, false);
                }
                Err(e) => show(&format!("// {e}"), false),
            });
        };
        if whole {
            return script_source(Box::new(show));
        }
        session.call("Page.getResourceContent", json!({ "frameId": frame, "url": url }), move |r| match r {
            Ok(r) if !r.get("base64Encoded").and_then(Value::as_bool).unwrap_or(false) => {
                show(str_of(&r, "content"), true)
            }
            _ => script_source(Box::new(show)),
        });
    }

    /// Goes to the line asked for, if its file is the one shown.
    fn arrive(&self) {
        let here = |w: &Place| self.shown.borrow().as_deref() == Some(w.0.as_str());
        let line = self.wanted.borrow().as_ref().filter(|w| here(w)).map(|w| w.1);
        if let Some(line) = line {
            self.wanted.take();
            self.code.go_to(line);
        }
    }

    /// Fetches the map of a script, and lists the files it was made of.
    fn load_map(self: &Rc<Self>, at: usize, map: &str) {
        let (url, session, frame) = {
            let mut files = self.files.borrow_mut();
            files[at].map = Map::Coming;
            (files[at].url.clone(), files[at].session.clone(), files[at].frame.clone())
        };
        let address = if map.starts_with("data:") {
            map.to_string()
        } else {
            glib::Uri::resolve_relative(Some(&url), map, glib::UriFlags::NONE)
                .map_or_else(|_| map.to_string(), |u| u.to_string())
        };
        let (weak, base) = (Rc::downgrade(self), if map.starts_with("data:") { url.clone() } else { address.clone() });
        let script = self.files.borrow()[at].script.clone();
        fetch(session, &frame, &address, move |r| {
            let text = r.unwrap_or_else(|e| {
                log::debug!("devtools: no source map: {e}");
                Vec::new()
            });
            glib::spawn_future_local(async move {
                // (large ones take a while)
                let read = move || {
                    (text.len() <= MAX_MAP).then(|| SourceMap::parse(&String::from_utf8_lossy(&text), &base)).flatten()
                };
                let map = gio::spawn_blocking(read).await.ok().flatten();
                if let Some(s) = weak.upgrade() {
                    s.map_there(&url, &script, map);
                }
            });
        });
    }

    /// The map of a script (None: there is none after all).
    fn map_there(self: &Rc<Self>, url: &str, script: &str, map: Option<SourceMap>) {
        // (the page may have gone on since)
        let Some(at) = self.file(url).filter(|at| self.files.borrow()[*at].script == script) else { return };
        let map = map.map(Arc::new);
        let sources: Vec<String> = map.iter().flat_map(|m| &m.sources).map(|s| s.url.clone()).collect();
        self.files.borrow_mut()[at].map = map.map_or(Map::None, Map::There);
        for (number, source) in sources.into_iter().enumerate() {
            let there = self.file(&source);
            let mut files = self.files.borrow_mut();
            let of = &files[at];
            let file = File {
                url: source.clone(),
                session: of.session.clone(),
                script: of.script.clone(),
                frame: of.frame.clone(),
                whole: true,
                start: 0,
                map: Map::None,
                part_of: Some((url.to_string(), number)),
                style: None,
                module: false,
            };
            match there {
                // (one that is in several scripts: where it was found first)
                Some(there) if files[there].part_of.as_ref().is_some_and(|p| p.0 == url) => files[there] = file,
                Some(_) => {}
                None => {
                    drop(files);
                    self.add_file(file);
                }
            }
        }
        let wanted = self.wanted.borrow().clone();
        if let Some((_, line, column)) = wanted.filter(|w| w.0 == url || self.file(&w.0).is_some()) {
            let (url, line, column) = self.wanted.take().unwrap_or((url.into(), line, column));
            self.open(&url, line, column);
        }
        self.name_calls();
        self.mark_here();
    }

    /// The script shown, with a statement on each line.
    fn format_shown(self: &Rc<Self>) {
        let Some(at) = self.shown.borrow().as_deref().and_then(|url| self.file(url)) else { return };
        let (url, session, script) = {
            let files = self.files.borrow();
            let f = &files[at];
            // (it has the files it was made of: better)
            if f.map.get().is_some() || f.part_of.is_some() {
                return;
            }
            (f.url.clone(), f.session.clone(), f.script.clone())
        };
        self.format.set_sensitive(false);
        let weak = Rc::downgrade(self);
        // (the text shown has its longest lines broken up)
        session.call("Debugger.getScriptSource", json!({ "scriptId": script }), move |r| {
            let Ok(r) = r else { return };
            let text = str_of(&r, "scriptSource").to_string();
            glib::spawn_future_local(async move {
                let name = format!("{url}{LAID_OUT}");
                let n = name.clone();
                let map = gio::spawn_blocking(move || {
                    let (text, lines) = laid_out(&text);
                    SourceMap::laid_out(n, text, &lines)
                });
                let (Ok(map), Some(s)) = (map.await, weak.upgrade()) else { return };
                s.map_there(&url, &script, Some(map));
                if let Some(at) = s.file(&name) {
                    s.show_file(at, None);
                }
            });
        });
    }

    fn breakpoint_at(&self, url: &str, line: u32) -> Option<Breakpoint> {
        let breakpoints = self.breakpoints.borrow();
        // (also one whose line has its code further on)
        let (moved, at) = self.generated(url, line);
        breakpoints.iter().find(|b| b.url == url && (b.line == line || b.line == moved && b.at == at)).cloned()
    }

    /// The file shown, when a breakpoint can be in it.
    fn stoppable(&self) -> Option<String> {
        let url = self.shown.borrow().clone()?;
        let style = self.file(&url).is_some_and(|at| self.files.borrow()[at].style.is_some());
        (!style).then_some(url)
    }

    fn toggle_breakpoint(self: &Rc<Self>, line: u32) {
        let Some(url) = self.stoppable() else { return };
        match self.breakpoint_at(&url, line) {
            Some(b) => self.remove_breakpoint(b.number),
            None => self.add_breakpoint(url, line, Mark::Pause, String::new()),
        }
    }

    fn add_breakpoint(self: &Rc<Self>, url: String, line: u32, kind: Mark, expression: String) {
        let number = self.numbers.get() + 1;
        self.numbers.set(number);
        let (line, at) = self.generated(&url, line);
        let b = Breakpoint { number, ids: Vec::new(), url, line, at, expression, kind };
        self.breakpoints.borrow_mut().push(b);
        self.show_breakpoints();
        self.page.all().iter().for_each(|d| self.set_in(d, number));
    }

    /// Sets a breakpoint in one of the debuggers: any may come to run it.
    fn set_in(self: &Rc<Self>, session: &Rc<DevTools>, number: u64) {
        let Some(b) = self.breakpoints.borrow().iter().find(|b| b.number == number).cloned() else { return };
        let params = json!({
            "url": b.at.0, "lineNumber": b.at.1, "columnNumber": b.at.2, "condition": b.condition(),
        });
        let (weak, session) = (Rc::downgrade(self), session.clone());
        session.clone().call("Debugger.setBreakpointByUrl", params, move |r| {
            let (Some(s), Ok(r)) = (weak.upgrade(), r) else { return };
            let id = str_of(&r, "breakpointId").to_string();
            // the next line with something to run
            let there = r.pointer("/locations/0").map(|l| (number_u32(l, "lineNumber"), number_u32(l, "columnNumber")));
            let moved = there.filter(|_| b.at.0 == b.url).map(|(line, _)| line);
            let taken = |line: u32| {
                s.breakpoints.borrow().iter().any(|o| o.number != number && o.url == b.url && o.line == line)
            };
            let doubled = moved.is_some_and(taken);
            let known = {
                let mut breakpoints = s.breakpoints.borrow_mut();
                match breakpoints.iter_mut().find(|b| b.number == number) {
                    Some(b) => {
                        b.ids.push((session.clone(), id.clone()));
                        b.line = moved.unwrap_or(b.line);
                        true
                    }
                    None => false,
                }
            };
            if !known {
                // (removed meanwhile)
                session.send("Debugger.removeBreakpoint", json!({ "breakpointId": id }));
            } else if doubled {
                s.remove_breakpoint(number);
            } else {
                s.show_breakpoints();
            }
        });
    }

    fn remove_breakpoint(self: &Rc<Self>, number: u64) {
        let at = self.breakpoints.borrow().iter().position(|b| b.number == number);
        if let Some(at) = at {
            let gone = self.breakpoints.borrow_mut().remove(at);
            remove(&gone);
            self.show_breakpoints();
        }
    }

    /// Asks when to pause at a line, or what to write there.
    fn ask_condition(self: &Rc<Self>, line: u32, place: &gdk::Rectangle) {
        let Some(url) = self.stoppable() else { return };
        let old = self.breakpoint_at(&url, line);
        let content = crate::ui::popover_content(280);
        let kinds = gtk::DropDown::from_strings(&["Pause When", "Write to the Console"]);
        super::name(&kinds, "What It Does");
        kinds.set_selected(u32::from(old.as_ref().is_some_and(|b| b.kind == Mark::Log)));
        let entry = gtk::Entry::builder()
            .text(old.as_ref().map_or("", |b| &b.expression))
            .css_classes(["monospace"])
            .activates_default(false)
            .build();
        let hint = |kinds: &gtk::DropDown, entry: &gtk::Entry| {
            entry.set_placeholder_text(Some(if kinds.selected() == 1 { "'total', total" } else { "total > 10" }));
        };
        hint(&kinds, &entry);
        entry.update_property(&[gtk::accessible::Property::Label("Expression")]);
        let e = entry.clone();
        kinds.connect_selected_notify(move |k| hint(k, &e));
        content.append(&kinds);
        content.append(&entry);
        let set = gtk::Button::builder().label("Set Breakpoint").css_classes(["suggested-action"]).build();
        content.append(&set);
        let popover = gtk::Popover::builder().child(&content).build();
        // (not from the text: a GtkTextView that goes waits for its children
        // to go, for ever)
        crate::ui::hang_from(&popover, &self.root);
        let corner = gtk::graphene::Point::new(place.x() as f32, place.y() as f32);
        if let Some(p) = self.code.view.compute_point(&self.root, &corner) {
            let place = gdk::Rectangle::new(p.x() as i32, p.y() as i32, place.width(), place.height());
            popover.set_pointing_to(Some(&place));
        }
        let (weak, p, e) = (Rc::downgrade(self), popover.downgrade(), entry.clone());
        let done = Rc::new(move || {
            let (Some(s), Some(popover)) = (weak.upgrade(), p.upgrade()) else { return };
            let expression = e.text().trim().to_string();
            popover.popdown();
            if let Some(old) = &old {
                s.remove_breakpoint(old.number);
            }
            let kind = match (expression.is_empty(), kinds.selected()) {
                (true, _) => Mark::Pause,
                (false, 1) => Mark::Log,
                _ => Mark::Condition,
            };
            s.add_breakpoint(url.clone(), line, kind, expression);
        });
        let d = done.clone();
        entry.connect_activate(move |_| d());
        set.connect_clicked(move |_| done());
        popover.popup();
        entry.grab_focus();
    }

    fn show_breakpoints(self: &Rc<Self>) {
        self.mark_breakpoints();
        super::empty(&self.breakpoint_list);
        for b in self.breakpoints.borrow().iter() {
            let row = gtk::Box::builder().spacing(6).margin_start(8).margin_end(2).build();
            let what = match b.kind {
                Mark::Pause => String::new(),
                Mark::Condition => format!("  when {}", b.expression),
                Mark::Log => format!("  writes {}", b.expression),
            };
            let button = gtk::Button::builder()
                .child(&line_label(&format!("{}:{}{what}", network::name_of(&b.url), b.line + 1)))
                .tooltip_text(&b.url)
                .hexpand(true)
                .css_classes(["flat"])
                .build();
            let (weak, url, line) = (Rc::downgrade(self), b.url.clone(), b.line);
            button.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    match s.file(&url) {
                        Some(at) => s.show_file(at, Some((line, 0))),
                        None => *s.wanted.borrow_mut() = Some((url.clone(), line, 0)),
                    }
                }
            });
            let remove = crate::ui::row_button("user-trash-symbolic", "Remove Breakpoint");
            let (weak, number) = (Rc::downgrade(self), b.number);
            remove.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.remove_breakpoint(number);
                }
            });
            row.append(&button);
            row.append(&remove);
            self.breakpoint_list.append(&gtk::ListBoxRow::builder().child(&row).activatable(false).build());
        }
    }

    fn mark_breakpoints(&self) {
        let shown = self.shown.borrow();
        let here = |b: &&Breakpoint| Some(b.url.as_str()) == shown.as_deref();
        self.code.set_marks(self.breakpoints.borrow().iter().filter(here).map(|b| (b.line, b.kind)).collect());
    }

    /// Where a call is.
    fn place(&self, frame: &Value) -> Place {
        let of = |key: &str| frame.get("location").map_or(0, |l| number_u32(l, key));
        let script = frame.pointer("/location/scriptId").and_then(Value::as_str).unwrap_or("");
        let from = self.paused.borrow().as_ref().and_then(|s| s.id().map(str::to_string));
        let ours = |f: &&File| f.script == script && f.part_of.is_none() && f.session.id() == from.as_deref();
        let url = match str_of(frame, "url") {
            "" => self.files.borrow().iter().find(ours).map_or(String::new(), |f| f.url.clone()),
            url => url.to_string(),
        };
        self.original((url, of("lineNumber"), of("columnNumber")))
    }

    /// Marks the line of the call shown, when it is in this file.
    fn mark_here(&self) {
        let at = self.calls.selected_row().map_or(0, |r| r.index() as usize);
        let place = self.frames.borrow().get(at).map(|f| self.place(f));
        let shown = self.shown.borrow();
        self.code.set_here(place.filter(|(url, ..)| Some(url.as_str()) == shown.as_deref()).map(|(_, line, _)| line));
    }

    /// The names of the calls the page is paused in.
    fn name_calls(&self) {
        for (n, frame) in self.frames.borrow().iter().enumerate() {
            let name = match str_of(frame, "functionName") {
                "" => "(anonymous)",
                name => name,
            };
            let (url, line, _) = self.place(frame);
            // (typed code is in no file)
            let text = match url.as_str() {
                "" => name.to_string(),
                url => format!("{name}  {}:{}", network::name_of(url), line + 1),
            };
            if let Some(label) = self.calls.row_at_index(n as i32).and_then(|r| r.child()).and_downcast::<gtk::Label>()
            {
                label.set_label(&text);
            }
        }
    }

    fn show_call(self: &Rc<Self>, at: usize) {
        let Some(frame) = self.frames.borrow().get(at).cloned() else { return };
        let Some(session) = self.paused.borrow().clone() else { return };
        while let Some(c) = self.scopes.first_child() {
            self.scopes.remove(&c);
        }
        if let Some(this) = frame.get("this") {
            self.scopes.append(&remote::widget(&session, Some("this"), &named(this), true));
        }
        for scope in frame.get("scopeChain").and_then(Value::as_array).into_iter().flatten() {
            let Some(object) = scope.get("object") else { continue };
            let object = if str_of(scope, "type") == "global" { named(object) } else { object.clone() };
            self.scopes.append(&remote::widget(&session, Some(&scope_name(scope)), &object, true));
        }
        let (url, line, column) = self.place(&frame);
        self.open(&url, line, column);
        self.mark_here();
        if let Some(f) = &*self.on_pause.borrow() {
            f(Some((session, str_of(&frame, "callFrameId").to_string())));
        }
    }

    fn set_paused(self: &Rc<Self>, by: Option<Rc<DevTools>>) {
        let paused = by.is_some();
        *self.paused.borrow_mut() = by;
        self.paused_box.set_visible(paused);
        self.steps.iter().for_each(|b| b.set_sensitive(paused));
        let (icon, tooltip) = if paused {
            ("media-playback-start-symbolic", "Resume")
        } else {
            ("media-playback-pause-symbolic", "Pause")
        };
        self.pause.set_icon_name(icon);
        self.pause.set_tooltip_text(Some(tooltip));
        if !paused {
            self.frames.borrow_mut().clear();
            self.calls.remove_all();
            self.code.set_here(None);
            if let Some(f) = &*self.on_pause.borrow() {
                f(None);
            }
        }
    }

    /// The protocol's Debugger events, and the end of a page's scripts.
    pub fn on_event(self: &Rc<Self>, from: &Rc<DevTools>, method: &str, p: &Value) {
        match method {
            "Debugger.scriptParsed" => {
                let url = str_of(p, "url");
                if url.is_empty() {
                    // No address, and no script of the page made it (as with
                    // `eval`): the browser's. (Unless it is in a frame that
                    // a script makes: known by its hash there.)
                    let hash = str_of(p, "hash");
                    if p.get("stackTrace").is_none() || self.our_hashes.borrow().contains(hash) {
                        self.our_hashes.borrow_mut().insert(hash.into());
                        let key = (from.id().map(str::to_string), str_of(p, "scriptId").to_string());
                        self.ours.borrow_mut().insert(key);
                    }
                    return;
                }
                let start = number(p, "startLine");
                let file = File {
                    url: url.into(),
                    session: from.clone(),
                    script: str_of(p, "scriptId").into(),
                    frame: p
                        .pointer("/executionContextAuxData/frameId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    whole: start == 0 && number(p, "startColumn") == 0,
                    start,
                    map: Map::None,
                    part_of: None,
                    style: None,
                    module: p["isModule"] == true,
                };
                let map = Some(str_of(p, "sourceMapURL")).filter(|m| !m.is_empty() && file.whole);
                let at = match self.file(url) {
                    Some(at) => {
                        // (a page's script handlers are not the page)
                        let mut files = self.files.borrow_mut();
                        let whole = files[at].whole && file.whole;
                        // (its text is asked for again)
                        files[at] = File { whole, ..file };
                        at
                    }
                    None => {
                        self.add_file(file);
                        self.files.borrow().len() - 1
                    }
                };
                if let Some(map) = map {
                    self.load_map(at, map);
                }
                let wanted = self.wanted.borrow().clone().filter(|w| w.0 == url);
                if let Some((_, line, column)) = wanted {
                    self.open(url, line, column);
                }
            }
            "Debugger.paused" => {
                // (an event the page is to pause on, heard by the browser)
                let script = p.pointer("/callFrames/0/location/scriptId").and_then(Value::as_str);
                let key = (from.id().map(str::to_string), script.unwrap_or("").to_string());
                if pauses::reason(p).is_some() && self.ours.borrow().contains(&key) {
                    return from.send("Debugger.resume", json!({}));
                }
                let frames = p.get("callFrames").and_then(Value::as_array).cloned().unwrap_or_default();
                self.status.set_label(&reason(p));
                self.calls.remove_all();
                *self.frames.borrow_mut() = frames.clone();
                for _ in &frames {
                    let label = line_label("");
                    label.set_margin_start(8);
                    label.set_margin_end(8);
                    label.set_margin_top(3);
                    label.set_margin_bottom(3);
                    self.calls.append(&gtk::ListBoxRow::builder().child(&label).build());
                }
                self.set_paused(Some(from.clone()));
                self.name_calls();
                // (which shows its variables, and where it is)
                self.calls.select_row(self.calls.row_at_index(0).as_ref());
                from.send("Overlay.setPausedInDebuggerMessage", json!({ "message": "Paused in DevTools" }));
            }
            "Debugger.resumed" => {
                let ours = self.paused.borrow().as_ref().is_some_and(|s| s.id() == from.id());
                if ours {
                    self.set_paused(None);
                }
                from.send("Overlay.setPausedInDebuggerMessage", json!({}));
            }
            "Fetch.requestPaused" => self.edits.paused(from, p),
            "CSS.styleSheetAdded" => {
                let header = &p["header"];
                let url = str_of(header, "sourceURL");
                let of_page = str_of(header, "origin") == "regular" && header["isInline"] != true;
                if url.is_empty() || !of_page {
                    return;
                }
                let file = File {
                    url: url.into(),
                    session: from.clone(),
                    script: String::new(),
                    frame: str_of(header, "frameId").into(),
                    whole: true,
                    start: 0,
                    map: Map::None,
                    part_of: None,
                    style: Some(str_of(header, "styleSheetId").into()),
                    module: false,
                };
                if self.listed.get() { self.add_file(file) } else { self.sheets.borrow_mut().push(file) }
            }
            "CSS.styleSheetRemoved" => {
                let id = str_of(p, "styleSheetId");
                let gone = |f: &File| f.style.as_deref() == Some(id) && f.session.id() == from.id();
                self.sheets.borrow_mut().retain(|f| !gone(f));
                let at = self.files.borrow().iter().position(gone);
                if let Some(at) = at {
                    self.remove_file(at);
                }
            }
            // another page: other scripts (the breakpoints stay, by URL)
            "Runtime.executionContextsCleared" => {
                let shown = self.shown.borrow().clone();
                if shown.is_some() && from.id().is_none() {
                    *self.back.borrow_mut() = shown;
                }
                self.unused.take();
                self.ours.borrow_mut().retain(|(session, _)| session.as_deref() != from.id());
                self.pauses.left(from);
                self.drop_files(from);
                if self.paused.borrow().as_ref().is_some_and(|s| s.id() == from.id()) {
                    self.set_paused(None);
                }
            }
            _ => {}
        }
    }
}

fn number_u32(v: &Value, key: &str) -> u32 {
    number(v, key).clamp(0, u32::MAX as i64) as u32
}

fn remove(b: &Breakpoint) {
    for (session, id) in &b.ids {
        session.send("Debugger.removeBreakpoint", json!({ "breakpointId": id }));
    }
}

/// An object by its name alone (`Window {…}`): one with a thousand
/// properties, which are not asked for until it is opened.
fn named(object: &Value) -> Value {
    let mut object = object.clone();
    if str_of(&object, "type") == "object" && str_of(&object, "subtype").is_empty() {
        let description = str_of(&object, "description").to_string();
        object["preview"] = json!({ "description": description, "overflow": true, "properties": [] });
    }
    object
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_things_are_called() {
        assert_eq!(title("https://a.example/js/app.js"), "app.js – a.example/js/app.js");
        assert_eq!(reason(&json!({"reason": "other", "hitBreakpoints": ["1"]})), "Paused on breakpoint");
        assert_eq!(reason(&json!({"reason": "other", "hitBreakpoints": []})), "Paused");
        let thrown = json!({"reason": "exception", "data": {"description": "Error: no\n at x"}});
        assert_eq!(reason(&thrown), "Paused on exception: Error: no");
        assert_eq!(scope_name(&json!({"type": "closure", "name": "f"})), "Closure (f)");
        assert_eq!(scope_name(&json!({"type": "local"})), "Local");
        let window = named(&json!({"type": "object", "description": "Window", "objectId": "1"}));
        assert_eq!(remote::short(&window, true), "Window {…}");
    }

    #[gtk::test]
    fn no_pause_in_what_is_not_the_pages() {
        adw::init().unwrap();
        let s = Sources::new(Page::new(DevTools::without_page()), || {});
        let session = s.page.session.clone();
        let parsed = [
            json!({"scriptId": "1", "url": "", "hash": "a"}),
            json!({"scriptId": "2", "url": "", "hash": "b", "stackTrace": {"callFrames": []}}),
            json!({"scriptId": "3", "url": "", "hash": "a", "stackTrace": {"callFrames": []}}),
        ];
        parsed.iter().for_each(|p| s.on_event(&session, "Debugger.scriptParsed", p));
        let paused = |script: &str, reason: &str| {
            json!({"reason": reason, "data": {"eventName": "listener:click"},
                "callFrames": [{"url": "", "location": {"scriptId": script}, "functionName": "f"}]})
        };
        for browsers in ["1", "3"] {
            s.on_event(&session, "Debugger.paused", &paused(browsers, "EventListener"));
            assert!(s.paused.borrow().is_none());
        }
        s.on_event(&session, "Debugger.paused", &paused("2", "EventListener"));
        assert!(s.paused.borrow().is_some());
    }

    #[gtk::test]
    fn a_file_that_is_changed() {
        adw::init().unwrap();
        let s = Sources::new(Page::new(DevTools::without_page()), || {});
        let session = s.page.session.clone();
        let sheet = |id: &str, inline: bool| {
            json!({"header": {"origin": "regular", "sourceURL": "https://a.example/s.css", "styleSheetId": id,
                "isInline": inline}})
        };
        s.on_event(&session, "CSS.styleSheetAdded", &sheet("1", true));
        assert!(s.sheets.borrow().is_empty());
        s.on_event(&session, "CSS.styleSheetAdded", &sheet("2", false));
        // (listed after the scripts)
        assert!(s.files.borrow().is_empty());
        s.listed.set(true);
        s.sheets.take().into_iter().for_each(|f| s.add_file(f));
        *s.shown.borrow_mut() = Some("https://a.example/s.css".into());
        *s.text.borrow_mut() = Some("p {}".into());
        s.code.set_text("p {}");
        assert!(s.stoppable().is_none());
        s.set_editing(true, "");
        s.code.view.buffer().set_text("b {}");
        // what was typed waits while another file is shown
        s.put_aside();
        assert_eq!(s.drafts.borrow().get("https://a.example/s.css").map(String::as_str), Some("b {}"));
        s.applied("https://a.example/s.css", "b {}".into());
        assert!(s.drafts.borrow().is_empty() && s.changes.is_visible());
        assert_eq!(s.edits.get("https://a.example/s.css").as_deref(), Some("b {}"));
        s.on_event(&session, "CSS.styleSheetRemoved", &json!({"styleSheetId": "2"}));
        assert!(s.files.borrow().is_empty() && s.shown.borrow().is_none());
    }

    #[gtk::test]
    fn a_page_that_pauses() {
        adw::init().unwrap();
        let sources = Sources::new(Page::new(DevTools::without_page()), || {});
        let page = sources.page.session.clone();
        let calls = Rc::new(RefCell::new(Vec::new()));
        let c = calls.clone();
        *sources.on_pause.borrow_mut() = Some(Box::new(move |f| c.borrow_mut().push(f.map(|(_, id)| id))));
        let parsed = |id: &str, url: &str| {
            sources.on_event(&page, "Debugger.scriptParsed", &json!({"scriptId": id, "url": url, "startLine": 0}));
        };
        parsed("1", "");
        parsed("2", "https://a.example/a.js");
        parsed("3", "https://a.example/a.js");
        parsed("4", "https://a.example/b.js");
        assert_eq!((sources.names.n_items(), sources.files.borrow()[0].script.as_str()), (2, "3"));
        let frame = |id: &str, script: &str, line: u32| {
            json!({"callFrameId": id, "functionName": "", "url": "", "location": {"scriptId": script, "lineNumber": line},
                   "scopeChain": [{"type": "local", "object": {"type": "object", "description": "Object"}}]})
        };
        sources.on_event(
            &page,
            "Debugger.paused",
            &json!({"reason": "other", "callFrames": [frame("a", "4", 6), frame("b", "3", 1)]}),
        );
        assert!(crate::test_widgets::has(&sources.calls, "(anonymous)  b.js:7"));
        assert_eq!(sources.chooser.selected(), 1);
        assert!(crate::test_widgets::has(&sources.scopes, "Local"));
        sources.calls.select_row(sources.calls.row_at_index(1).as_ref());
        assert_eq!(sources.chooser.selected(), 0);
        sources.on_event(&page, "Debugger.resumed", &json!({}));
        assert_eq!(*calls.borrow(), [Some("a".to_string()), Some("b".into()), None]);
        sources.on_event(&page, "Runtime.executionContextsCleared", &json!({}));
        assert_eq!(sources.names.n_items(), 0);
        assert!(sources.empty.is_visible());
    }

    #[gtk::test]
    fn the_files_a_script_was_made_of() {
        adw::init().unwrap();
        let sources = Sources::new(Page::new(DevTools::without_page()), || {});
        let page = sources.page.session.clone();
        let url = "https://a.example/js/app.js";
        sources.on_event(
            &page,
            "Debugger.scriptParsed",
            &json!({"scriptId": "7", "url": url, "startLine": 0, "sourceMapURL": "app.js.map"}),
        );
        // asked for before its map is there: shown in the file it is from
        sources.open(url, 0, 6);
        assert_eq!(sources.wanted.borrow().as_ref().map(|w| w.0.as_str()), Some(url));
        let map = r#"{"sources": ["../a.ts"], "sourcesContent": ["one\ntwo\nthree"], "mappings": "AAAA,KAEA"}"#;
        sources.map_there(url, "7", SourceMap::parse(map, url));
        assert_eq!(sources.shown.borrow().as_deref(), Some("https://a.example/a.ts"));
        assert_eq!(sources.code.text(), "one\ntwo\nthree");
        // the next line that has code, by its place in the script
        sources.toggle_breakpoint(1);
        {
            let breakpoints = sources.breakpoints.borrow();
            assert_eq!((breakpoints[0].line, &breakpoints[0].at), (2, &(url.to_string(), 0, 5)));
        }
        assert!(crate::test_widgets::has(&sources.breakpoint_list, "a.ts:3"));
        sources.toggle_breakpoint(1);
        assert!(sources.breakpoints.borrow().is_empty());
        sources.add_breakpoint("https://a.example/a.ts".into(), 0, Mark::Log, "one".into());
        assert_eq!(sources.breakpoints.borrow()[0].condition(), "console.log(one), false");
        assert!(crate::test_widgets::has(&sources.breakpoint_list, "a.ts:1  writes one"));
        sources.on_event(&page, "Runtime.executionContextsCleared", &json!({}));
        assert!(sources.files.borrow().is_empty() && sources.names.n_items() == 0);
        assert_eq!(sources.breakpoints.borrow().len(), 1);
    }
}
