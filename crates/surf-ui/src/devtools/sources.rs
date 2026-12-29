//! The Sources panel: the page's scripts, breakpoints in them, and where the
//! page is when it is paused: its calls and their variables, step by step.
//! It is Chromium's debugger, turned on when the panel is first looked at.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use serde_json::{Value, json};
use surf_engine::DevTools;

use super::code::{CodeView, line as line_label};
use super::{network, remote};

struct File {
    url: String,
    /// The newest script from there.
    script: String,
    frame: String,
    /// The file is that script, not a page with scripts in it.
    whole: bool,
    /// Where the script starts in the page.
    start: i64,
}

struct Breakpoint {
    id: String,
    url: String,
    line: u32,
}

type OnPause = Box<dyn Fn(Option<String>)>;

pub(crate) struct Sources {
    pub root: gtk::Box,
    session: Rc<DevTools>,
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
    wanted: RefCell<Option<(String, u32)>>,
    enabled: Cell<bool>,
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
    pub fn new(session: Rc<DevTools>) -> Rc<Self> {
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
        let find = gtk::SearchEntry::builder()
            .placeholder_text("Find in File")
            .margin_start(6)
            .margin_end(6)
            .margin_bottom(6)
            .build();

        // set once the panel exists
        let me: Rc<RefCell<std::rc::Weak<Sources>>> = Rc::default();
        let m = me.clone();
        let code = CodeView::new(move |line| {
            if let Some(s) = m.borrow().upgrade() {
                s.toggle_breakpoint(line);
            }
        });
        let empty =
            gtk::Label::builder().label("The page has no scripts").css_classes(["dim-label"]).can_target(false).build();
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
                .label("Click a line's number to pause there")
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
        let paned = super::split(
            &overlay,
            &gtk::ScrolledWindow::builder().child(&state).hscrollbar_policy(gtk::PolicyType::Never).build(),
            65,
        );
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        root.append(&bar);
        root.append(&find);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&paned);

        let sources = Rc::new(Self {
            root,
            session,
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
            let paused = !s.frames.borrow().is_empty();
            s.session.send(if paused { "Debugger.resume" } else { "Debugger.pause" }, json!({}));
        });
        for (button, method) in sources.steps.iter().zip(["stepOver", "stepInto", "stepOut"]) {
            let session = sources.session.clone();
            button.connect_clicked(move |_| session.send(&format!("Debugger.{method}"), json!({})));
        }
        let session = sources.session.clone();
        exceptions.connect_toggled(move |b| {
            let state = if b.is_active() { "uncaught" } else { "none" };
            session.send("Debugger.setPauseOnExceptions", json!({ "state": state }));
        });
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
        for b in self.breakpoints.take() {
            self.session.send("Debugger.removeBreakpoint", json!({ "breakpointId": b.id }));
        }
        if self.enabled.get() {
            self.session.send("Debugger.setPauseOnExceptions", json!({ "state": "none" }));
        }
    }

    /// Turns the debugger on: it tells of the scripts there are.
    fn enable(self: &Rc<Self>) {
        if self.enabled.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        self.session.call("Debugger.enable", json!({}), move |_| {
            // (one that is in no script known now: the page itself)
            if let Some(s) = weak.upgrade()
                && let Some((url, line)) = s.wanted.take()
            {
                s.open(&url, line);
            }
        });
    }

    /// Shows a line (from 0) of a script.
    pub fn open(self: &Rc<Self>, url: &str, line: u32) {
        let at = self.files.borrow().iter().position(|f| f.url == url);
        match at {
            Some(at) => self.show_file(at, Some(line)),
            None => *self.wanted.borrow_mut() = Some((url.into(), line)),
        }
    }

    fn show_file(self: &Rc<Self>, at: usize, line: Option<u32>) {
        let (url, script, frame, whole, start) = match self.files.borrow().get(at) {
            Some(f) => (f.url.clone(), f.script.clone(), f.frame.clone(), f.whole, f.start),
            None => return,
        };
        if line.is_some() {
            *self.wanted.borrow_mut() = line.map(|l| (url.clone(), l));
        }
        if self.chooser.selected() as usize != at {
            // (which comes here again)
            return self.chooser.set_selected(at as u32);
        }
        if self.shown.borrow().as_deref() == Some(url.as_str()) {
            return self.arrive();
        }
        let request = self.request.get() + 1;
        self.request.set(request);
        let show = {
            let weak = Rc::downgrade(self);
            move |text: &str| {
                let Some(s) = weak.upgrade().filter(|s| s.request.get() == request) else { return };
                s.code.set_text(text);
                *s.shown.borrow_mut() = Some(url.clone());
                s.mark_breakpoints();
                s.mark_here();
                s.arrive();
            }
        };
        let session = self.session.clone();
        // the script alone, at its place in the page
        let script_source = move |show: Box<dyn FnOnce(&str)>| {
            session.call("Debugger.getScriptSource", json!({ "scriptId": script }), move |r| match r {
                Ok(r) => show(&format!("{}{}", "\n".repeat(start.max(0) as usize), str_of(&r, "scriptSource"))),
                Err(e) => show(&format!("// {e}")),
            });
        };
        if whole {
            return script_source(Box::new(show));
        }
        let params = json!({ "frameId": frame, "url": self.files.borrow()[at].url });
        self.session.call("Page.getResourceContent", params, move |r| match r {
            Ok(r) if !r.get("base64Encoded").and_then(Value::as_bool).unwrap_or(false) => show(str_of(&r, "content")),
            _ => script_source(Box::new(show)),
        });
    }

    /// Goes to the line asked for, if its file is the one shown.
    fn arrive(&self) {
        let here = |w: &(String, u32)| self.shown.borrow().as_deref() == Some(w.0.as_str());
        let line = self.wanted.borrow().as_ref().filter(|w| here(w)).map(|w| w.1);
        if let Some(line) = line {
            self.wanted.take();
            self.code.go_to(line);
        }
    }

    fn toggle_breakpoint(self: &Rc<Self>, line: u32) {
        let Some(url) = self.shown.borrow().clone() else { return };
        let there = self.breakpoints.borrow().iter().position(|b| b.url == url && b.line == line);
        if let Some(at) = there {
            return self.remove_breakpoint(at);
        }
        let weak = Rc::downgrade(self);
        let params = json!({ "url": url, "lineNumber": line });
        self.session.call("Debugger.setBreakpointByUrl", params, move |r| {
            let (Some(s), Ok(r)) = (weak.upgrade(), r) else { return };
            // the next line with something to run
            let line = r.pointer("/locations/0/lineNumber").and_then(Value::as_u64).map_or(line, |l| l as u32);
            let id = str_of(&r, "breakpointId").to_string();
            if s.breakpoints.borrow().iter().any(|b| b.url == url && b.line == line) {
                return s.session.send("Debugger.removeBreakpoint", json!({ "breakpointId": id }));
            }
            s.breakpoints.borrow_mut().push(Breakpoint { id, url, line });
            s.show_breakpoints();
        });
    }

    fn remove_breakpoint(self: &Rc<Self>, at: usize) {
        let gone = self.breakpoints.borrow_mut().remove(at);
        self.session.send("Debugger.removeBreakpoint", json!({ "breakpointId": gone.id }));
        self.show_breakpoints();
    }

    fn show_breakpoints(self: &Rc<Self>) {
        self.mark_breakpoints();
        self.breakpoint_list.remove_all();
        for b in self.breakpoints.borrow().iter() {
            let row = gtk::Box::builder().spacing(6).margin_start(8).margin_end(2).build();
            let button = gtk::Button::builder()
                .child(&line_label(&format!("{}:{}", network::name_of(&b.url), b.line + 1)))
                .tooltip_text(&b.url)
                .hexpand(true)
                .css_classes(["flat"])
                .build();
            let (weak, url, line) = (Rc::downgrade(self), b.url.clone(), b.line);
            button.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.open(&url, line);
                }
            });
            let remove = crate::ui::row_button("user-trash-symbolic", "Remove Breakpoint");
            let (weak, id) = (Rc::downgrade(self), b.id.clone());
            remove.connect_clicked(move |_| {
                let Some(s) = weak.upgrade() else { return };
                let at = s.breakpoints.borrow().iter().position(|b| b.id == id);
                if let Some(at) = at {
                    s.remove_breakpoint(at);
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
        self.code.set_marks(self.breakpoints.borrow().iter().filter(here).map(|b| b.line).collect());
    }

    /// The URL and line of a call.
    fn place(&self, frame: &Value) -> (String, u32) {
        let line = frame.pointer("/location/lineNumber").and_then(Value::as_u64).unwrap_or(0) as u32;
        let script = frame.pointer("/location/scriptId").and_then(Value::as_str).unwrap_or("");
        let url = match str_of(frame, "url") {
            "" => self.files.borrow().iter().find(|f| f.script == script).map_or(String::new(), |f| f.url.clone()),
            url => url.to_string(),
        };
        (url, line)
    }

    /// Marks the line of the call shown, when it is in this file.
    fn mark_here(&self) {
        let at = self.calls.selected_row().map_or(0, |r| r.index() as usize);
        let place = self.frames.borrow().get(at).map(|f| self.place(f));
        let shown = self.shown.borrow();
        self.code.set_here(place.filter(|(url, _)| Some(url.as_str()) == shown.as_deref()).map(|(_, line)| line));
    }

    fn show_call(self: &Rc<Self>, at: usize) {
        let Some(frame) = self.frames.borrow().get(at).cloned() else { return };
        while let Some(c) = self.scopes.first_child() {
            self.scopes.remove(&c);
        }
        if let Some(this) = frame.get("this") {
            self.scopes.append(&remote::widget(&self.session, Some("this"), &named(this), true));
        }
        for scope in frame.get("scopeChain").and_then(Value::as_array).into_iter().flatten() {
            let Some(object) = scope.get("object") else { continue };
            let object = if str_of(scope, "type") == "global" { named(object) } else { object.clone() };
            self.scopes.append(&remote::widget(&self.session, Some(&scope_name(scope)), &object, true));
        }
        let (url, line) = self.place(&frame);
        self.open(&url, line);
        self.mark_here();
        if let Some(f) = &*self.on_pause.borrow() {
            f(Some(str_of(&frame, "callFrameId").to_string()));
        }
    }

    fn set_paused(self: &Rc<Self>, paused: bool) {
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
    pub fn on_event(self: &Rc<Self>, method: &str, p: &Value) {
        match method {
            "Debugger.scriptParsed" => {
                let url = str_of(p, "url");
                if url.is_empty() {
                    return;
                }
                let start = number(p, "startLine");
                let file = File {
                    url: url.into(),
                    script: str_of(p, "scriptId").into(),
                    frame: p
                        .pointer("/executionContextAuxData/frameId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    whole: start == 0 && number(p, "startColumn") == 0,
                    start,
                };
                let there = self.files.borrow().iter().position(|f| f.url == url);
                if let Some(at) = there {
                    // (a page's script handlers are not the page)
                    let mut files = self.files.borrow_mut();
                    let whole = files[at].whole && file.whole;
                    files[at] = File { whole, ..file };
                    return;
                }
                self.empty.set_visible(false);
                self.files.borrow_mut().push(file);
                self.names.append(&title(url));
                let wanted = self.wanted.borrow().as_ref().filter(|(u, _)| u == url).map(|(_, line)| *line);
                if let Some(line) = wanted {
                    self.open(url, line);
                }
            }
            "Debugger.paused" => {
                let frames = p.get("callFrames").and_then(Value::as_array).cloned().unwrap_or_default();
                self.status.set_label(&reason(p));
                self.calls.remove_all();
                *self.frames.borrow_mut() = frames.clone();
                for frame in &frames {
                    let name = match str_of(frame, "functionName") {
                        "" => "(anonymous)",
                        name => name,
                    };
                    let (url, line) = self.place(frame);
                    // (typed code is in no file)
                    let label = line_label(&match url.as_str() {
                        "" => name.to_string(),
                        url => format!("{name}  {}:{}", network::name_of(url), line + 1),
                    });
                    label.set_margin_start(8);
                    label.set_margin_end(8);
                    label.set_margin_top(3);
                    label.set_margin_bottom(3);
                    self.calls.append(&gtk::ListBoxRow::builder().child(&label).build());
                }
                self.set_paused(true);
                // (which shows its variables, and where it is)
                self.calls.select_row(self.calls.row_at_index(0).as_ref());
                self.session.send("Overlay.setPausedInDebuggerMessage", json!({ "message": "Paused in DevTools" }));
            }
            "Debugger.resumed" => {
                self.set_paused(false);
                self.session.send("Overlay.setPausedInDebuggerMessage", json!({}));
            }
            // another page: other scripts (the breakpoints stay, by URL)
            "Runtime.executionContextsCleared" => {
                self.request.set(self.request.get() + 1);
                self.files.borrow_mut().clear();
                self.names.splice(0, self.names.n_items(), &[]);
                self.shown.take();
                self.code.set_text("");
                self.set_paused(false);
                self.mark_breakpoints();
                self.empty.set_visible(true);
            }
            _ => {}
        }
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
    fn a_page_that_pauses() {
        adw::init().unwrap();
        let sources = Sources::new(Rc::new(DevTools::without_page()));
        let calls = Rc::new(RefCell::new(Vec::new()));
        let c = calls.clone();
        *sources.on_pause.borrow_mut() = Some(Box::new(move |f| c.borrow_mut().push(f)));
        let parsed = |id: &str, url: &str| {
            sources.on_event("Debugger.scriptParsed", &json!({"scriptId": id, "url": url, "startLine": 0}));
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
            "Debugger.paused",
            &json!({"reason": "other", "callFrames": [frame("a", "4", 6), frame("b", "3", 1)]}),
        );
        assert!(crate::test_widgets::has(&sources.calls, "(anonymous)  b.js:7"));
        assert_eq!(sources.chooser.selected(), 1);
        assert!(crate::test_widgets::has(&sources.scopes, "Local"));
        sources.calls.select_row(sources.calls.row_at_index(1).as_ref());
        assert_eq!(sources.chooser.selected(), 0);
        sources.on_event("Debugger.resumed", &json!({}));
        assert_eq!(*calls.borrow(), [Some("a".to_string()), Some("b".into()), None]);
        sources.on_event("Runtime.executionContextsCleared", &json!({}));
        assert_eq!(sources.names.n_items(), 0);
        assert!(sources.empty.is_visible());
    }
}
