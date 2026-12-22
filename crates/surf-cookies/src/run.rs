//! What a page's cookie banner gets done to it: ISDCAC's page scripts, in
//! Rust. Their tables (what to click, store or set as a cookie, per site)
//! are data (`isdcac/handlers.json`); this carries it out on the page through
//! [`Dom`], which the engine implements on the page's own objects.
//!
//! [`Run`] has the scripts' timers: [`Run::step`] does what is due and says
//! when to call it again.

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use serde_json::Value as Json;

const HANDLERS_JSON: &str = include_str!("../isdcac/handlers.json");

fn data() -> &'static Json {
    static DATA: OnceLock<Json> = OnceLock::new();
    DATA.get_or_init(|| serde_json::from_str(HANDLERS_JSON).expect("isdcac/handlers.json is valid"))
}

/// A value of the page.
#[derive(Clone, Debug)]
pub enum Value<N> {
    /// null, undefined, and what threw an exception.
    Null,
    Bool(bool),
    Number(i32),
    Text(String),
    Object(N),
}

impl<N> Value<N> {
    /// As JavaScript's `if`.
    fn is_true(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(n) => *n != 0,
            Value::Text(t) => !t.is_empty(),
            Value::Object(_) => true,
        }
    }

    /// Whether it is this text.
    fn is(&self, text: &str) -> bool {
        matches!(self, Value::Text(t) if t == text)
    }
}

/// The page's objects (elements, the document, ...).
pub trait Dom {
    type Node: Clone;
    fn window(&self) -> Self::Node;
    fn get(&self, of: &Self::Node, property: &str) -> Value<Self::Node>;
    fn set(&self, of: &Self::Node, property: &str, value: Value<Self::Node>);
    fn call(&self, of: &Self::Node, method: &str, arguments: &[Value<Self::Node>]) -> Value<Self::Node>;
    /// `new Event(kind, { bubbles })`
    fn event(&self, kind: &str, bubbles: bool) -> Value<Self::Node>;
}

/// ISDCAC's handlers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Handler {
    /// Sites without a rule: known banners and "accept" buttons.
    Default,
    SessionStorage,
    LocalStorage,
    /// The site's own click rule.
    Click,
    Cookies,
    Google,
}

impl Handler {
    pub(crate) fn named(name: &str) -> Option<Handler> {
        Some(match name {
            "0_defaultClickHandler" => Handler::Default,
            "2_sessionStorageHandler" => Handler::SessionStorage,
            "3_localStorageHandler" => Handler::LocalStorage,
            "5_clickHandler" => Handler::Click,
            "6_cookieHandler" => Handler::Cookies,
            "8_googleHandler" => Handler::Google,
            _ => return None,
        })
    }
}

/// What to click for: found anew on each try, or an element found already.
#[derive(Clone)]
enum Target<N> {
    Selector(String),
    Element(N),
}

enum Task<N> {
    /// Looks for the site rule's button; tried this often.
    Search(u32),
    /// Waits for it to be there.
    Click(u32, Target<N>),
    Press(N),
    /// (the second click of the default handler)
    Again(N),
    Default(usize),
    Google(u32),
    Embed(&'static str),
}

/// The mark on what the default handler clicked (sites' rules know it).
const DONE: &str = "idcac";

/// Players in frames with a banner of their own: host, path, buttons.
const EMBEDS: [(&str, &str, &str); 5] = [
    ("embeds.audioboom.com", "", "div[id^=\"cookie-modal\"] .modal[style*=\"block\"] .btn.mrs"),
    ("www.dailymotion.com", "/embed", ".np_DialogConsent-accept"),
    ("geo.dailymotion.com", "/player", ".np_DialogConsent-accept"),
    ("dailybuzz.nl", "/buzz/embed", "#ask-consent #accept"),
    ("playerclipslaliga.tv", "", "#cookies button[onclick*=\"saveCookiesSelection\"]"),
];

/// One page's (or frame's) handlers at work.
pub struct Run<D: Dom> {
    dom: D,
    /// The mark on what was clicked: made up, for sites not to know it.
    mark: String,
    /// The site's click rule.
    rule: Option<&'static Json>,
    /// The page's host, without "www.".
    host: String,
    /// How far a chain of clicks came.
    chain: usize,
    vars: HashMap<&'static str, Value<D::Node>>,
    clock: u64,
    count: u64,
    /// By when it is due, then in order.
    tasks: BTreeMap<(u64, u64), Task<D::Node>>,
    /// How long until the next search (they get rarer).
    wait: u64,
}

type V<D> = Value<<D as Dom>::Node>;

fn text<N>(s: &str) -> Value<N> {
    Value::Text(s.to_string())
}

/// The value for `host`, or for the domain above it that has one.
fn for_host<'a>(table: &'a Json, host: &str) -> Option<&'a Json> {
    crate::levels(host).into_iter().find_map(|h| table.get(h))
}

/// The click rule of `host`: by a part of its name (shops with a domain per
/// country), else its own.
fn click_rule(host: &str) -> Option<&'static Json> {
    let clicks = &data()["clicks"];
    // (as the script: any part of at least 4 letters)
    let part = host.split('.').filter(|p| p.encode_utf16().count() >= 4).find_map(|p| clicks["parts"].get(p));
    part.or_else(|| for_host(&clicks["hosts"], host))
}

impl<D: Dom> Run<D> {
    /// `handler` for this page. `mark` is a made-up class name.
    pub fn new(dom: D, handler: Option<Handler>, mark: String) -> Self {
        let mut run = Run {
            dom,
            mark,
            rule: None,
            host: String::new(),
            chain: 0,
            vars: HashMap::new(),
            clock: 0,
            count: 0,
            tasks: BTreeMap::new(),
            wait: 0,
        };
        let name = run.location("hostname");
        run.host = crate::without_www(&name.to_ascii_lowercase()).to_string();
        let path = run.location("pathname");
        if let Some((.., buttons)) = EMBEDS.iter().find(|(h, p, _)| *h == name && path.starts_with(p)) {
            run.later(1500, Task::Embed(buttons));
        }
        match handler {
            Some(Handler::Default) => run.later(250, Task::Default(0)),
            Some(Handler::Google) => run.later(500, Task::Google(0)),
            Some(Handler::Click) => {
                run.rule = click_rule(&run.host).filter(|_| run.host.contains('.'));
                run.wait = 120;
                if run.rule.is_some() {
                    run.later(300, Task::Search(0));
                }
            }
            Some(Handler::SessionStorage) => run.store("sessionStorage", &data()["session"]),
            Some(Handler::LocalStorage) => run.store("localStorage", &data()["local"]),
            Some(Handler::Cookies) => run.cookies(),
            None => {}
        }
        run
    }

    fn later(&mut self, after: u64, task: Task<D::Node>) {
        self.count += 1;
        self.tasks.insert((self.clock + after, self.count), task);
    }

    /// Milliseconds until the next [`Run::step`]; None: all is done.
    pub fn next(&self) -> Option<u64> {
        self.tasks.keys().next().map(|(at, _)| at - self.clock)
    }

    /// Does what is due next.
    pub fn step(&mut self) {
        let Some(((at, _), task)) = self.tasks.pop_first() else { return };
        self.clock = at;
        match task {
            Task::Search(tries) => self.search(tries),
            Task::Click(tries, target) => self.click(tries, target),
            Task::Press(e) => {
                if self.is(&e, "disabled") {
                    self.dom.set(&e, "disabled", Value::Bool(false));
                }
                self.press(&e);
            }
            Task::Again(e) => {
                if !self.dom.get(&e, "id").is("disagree-btn") {
                    self.press(&e);
                }
            }
            Task::Default(round) => self.default(round),
            Task::Google(round) => self.google(round),
            Task::Embed(buttons) => {
                let found = self.all(None, &format!("{buttons}:not(.{})", self.mark));
                for b in found {
                    self.append(&b, "className", &format!(" {}", self.mark));
                    self.press(&b);
                }
                self.later(1000, Task::Embed(buttons));
            }
        }
    }

    // ---- the page ----

    fn document(&self) -> Option<D::Node> {
        self.object(self.dom.get(&self.dom.window(), "document"))
    }

    fn location(&self, part: &str) -> String {
        let location = self.object(self.dom.get(&self.dom.window(), "location"));
        match location.map(|l| self.dom.get(&l, part)) {
            Some(Value::Text(t)) => t,
            _ => String::new(),
        }
    }

    fn object(&self, v: V<D>) -> Option<D::Node> {
        match v {
            Value::Object(n) => Some(n),
            _ => None,
        }
    }

    fn is(&self, e: &D::Node, property: &str) -> bool {
        self.dom.get(e, property).is_true()
    }

    fn press(&self, e: &D::Node) {
        self.dom.call(e, "click", &[]);
    }

    fn append(&self, e: &D::Node, property: &str, more: &str) {
        let old = if let Value::Text(t) = self.dom.get(e, property) { t } else { String::new() };
        self.dom.set(e, property, Value::Text(old + more));
    }

    /// Whether the class is on it; None when it can't be clicked at all.
    fn marked(&self, e: &D::Node, class: &str) -> Option<bool> {
        self.object(self.dom.get(e, "click"))?;
        let list = self.object(self.dom.get(e, "classList"))?;
        Some(self.dom.call(&list, "contains", &[text(class)]).is_true())
    }

    fn mark(&self, e: &D::Node, class: &str) {
        if let Some(list) = self.object(self.dom.get(e, "classList")) {
            self.dom.call(&list, "add", &[text(class)]);
        }
    }

    fn items(&self, list: V<D>) -> Vec<D::Node> {
        let Value::Object(list) = list else { return Vec::new() };
        let Value::Number(n) = self.dom.get(&list, "length") else { return Vec::new() };
        (0..n).filter_map(|i| self.object(self.dom.call(&list, "item", &[Value::Number(i)]))).collect()
    }

    fn all(&self, root: Option<&D::Node>, selector: &str) -> Vec<D::Node> {
        let Some(root) = root.cloned().or_else(|| self.document()) else { return Vec::new() };
        self.items(self.dom.call(&root, "querySelectorAll", &[text(selector)]))
    }

    /// The first match of a selector, or of an XPath (`//...`).
    fn one(&self, root: Option<&D::Node>, selector: &str) -> Option<D::Node> {
        if selector.starts_with("//") || selector.starts_with("(//") {
            return self.xpath(None, selector);
        }
        let root = root.cloned().or_else(|| self.document())?;
        self.object(self.dom.call(&root, "querySelector", &[text(selector)]))
    }

    fn xpath(&self, root: Option<&D::Node>, path: &str) -> Option<D::Node> {
        let document = self.document()?;
        let root = root.cloned().unwrap_or_else(|| document.clone());
        let arguments = [text(path), Value::Object(root), Value::Null, Value::Number(0), Value::Null];
        let found = self.object(self.dom.call(&document, "evaluate", &arguments))?;
        self.object(self.dom.call(&found, "iterateNext", &[]))
    }

    /// Also inside shadow roots.
    fn shadow(&self, root: Option<&D::Node>, selector: &str) -> Option<D::Node> {
        self.one(root, selector).or_else(|| {
            let inside = |e: D::Node| self.object(self.dom.get(&e, "shadowRoot"));
            self.all(root, "*").into_iter().filter_map(inside).find_map(|r| self.shadow(Some(&r), selector))
        })
    }

    fn reload(&self) {
        if let Some(l) = self.object(self.dom.get(&self.dom.window(), "location")) {
            self.dom.call(&l, "reload", &[]);
        }
    }

    // ---- storage and cookies ----

    /// Stores the site's "seen it", and loads the page again with it.
    fn store(&self, storage: &str, table: &Json) {
        let Some(items) = for_host(table, &self.host).and_then(Json::as_array) else { return };
        let Some(storage) = self.object(self.dom.get(&self.dom.window(), storage)) else { return };
        let mut changed = false;
        for item in items {
            let (key, value) = (item[0].as_str().unwrap_or_default(), item[1].as_str().unwrap_or_default());
            let read = || self.dom.call(&storage, "getItem", &[text(key)]);
            let old = read();
            if matches!(old, Value::Null) || item[2] == true && !old.is(value) {
                self.dom.call(&storage, "setItem", &[text(key), text(value)]);
                // (not again and again where nothing can be stored)
                changed |= read().is(value);
            }
        }
        if changed {
            self.reload();
        }
    }

    fn cookies(&self) {
        let Some(list) = for_host(&data()["cookies"], &self.host).and_then(Json::as_array) else { return };
        let Some(document) = self.document() else { return };
        let read = || if let Value::Text(t) = self.dom.get(&document, "cookie") { t } else { String::new() };
        let mut changed = false;
        for cookie in list.iter().filter_map(Json::as_str) {
            let mut parts = cookie.split('=');
            let (name, value) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
            let has = |all: &str| {
                format!("; {all}")
                    .split_once(&format!("; {name}="))
                    .map(|(_, rest)| rest.split(';').next().unwrap_or_default().to_string())
            };
            let old = has(&read());
            if old.as_deref() == Some(value) {
                continue;
            }
            if old.is_some() {
                // the site's own first, on every domain it can be on
                let mut domain = self.host.as_str();
                while domain.contains('.') {
                    let gone = format!("{name}=; domain={domain}; expires=Thu, 01 Jan 1970 00:00:01 GMT;");
                    self.dom.set(&document, "cookie", Value::Text(gone));
                    domain = domain.split_once('.').map_or("", |d| d.1);
                }
            }
            self.dom.set(&document, "cookie", Value::Text(format!("{name}={value}")));
            changed = true;
        }
        // (unless cookies are off)
        if changed && !read().is_empty() {
            self.reload();
        }
    }

    // ---- the site's click rule ----

    fn search(&mut self, tries: u32) {
        let Some(rule) = self.rule else { return };
        let target = match self.rule_value(rule) {
            Some(Value::Text(t)) if !t.is_empty() => Target::Selector(t),
            Some(Value::Object(e)) => Target::Element(e),
            _ => {
                if tries < 200 {
                    self.later(self.wait, Task::Search(tries + 1));
                    self.wait += 20;
                }
                return;
            }
        };
        self.later(200, Task::Click(0, target));
    }

    fn click(&mut self, tries: u32, target: Target<D::Node>) {
        let element = match &target {
            Target::Selector(s) => self.one(None, s),
            Target::Element(e) => Some(e.clone()),
        };
        match element.filter(|e| self.marked(e, &self.mark) == Some(false)) {
            Some(e) => {
                self.mark(&e, &self.mark);
                // (time for the page to set it up)
                self.later(100, Task::Press(e));
            }
            None if tries < 50 => self.later(200, Task::Click(tries + 1, target)),
            None => {}
        }
    }

    /// What a rule says to click now. None when it says nothing, or failed
    /// (a part of the page is not there yet).
    fn rule_value(&mut self, rule: &'static Json) -> Option<V<D>> {
        self.vars.clear();
        match rule.get("do").and_then(Json::as_array) {
            Some(statements) => self.run(statements).ok().flatten(),
            None => self.eval(rule).ok(),
        }
    }

    /// Statements (see `Code` in tools/import_isdcac.py); the value returned.
    fn run(&mut self, statements: &'static [Json]) -> Result<Option<V<D>>, Failed> {
        for s in statements {
            match s[0].as_str().unwrap_or_default() {
                "return" => return self.eval(&s[1]).map(Some),
                "let" => {
                    let value = self.eval(&s[2])?;
                    self.vars.insert(s[1].as_str().ok_or(Failed)?, value);
                }
                "put" => {
                    let of = self.node(&s[1])?;
                    let value = self.eval(&s[3])?;
                    self.dom.set(&of, s[2].as_str().ok_or(Failed)?, value);
                }
                "run" => {
                    self.eval(&s[1])?;
                }
                "when" => {
                    let branch = if self.eval(&s[1])?.is_true() { &s[2] } else { &s[3] };
                    if let Some(value) = self.run(branch.as_array().ok_or(Failed)?)? {
                        return Ok(Some(value));
                    }
                }
                "each" => {
                    let list = self.eval(&s[1])?;
                    for item in self.items(list) {
                        self.vars.insert(s[2].as_str().ok_or(Failed)?, Value::Object(item));
                        self.run(s[3].as_array().ok_or(Failed)?)?;
                    }
                }
                _ => return Err(Failed),
            }
        }
        Ok(None)
    }

    /// An expression that has to be an object, as JavaScript's `x.y`.
    fn node(&mut self, e: &'static Json) -> Result<D::Node, Failed> {
        let value = self.eval(e)?;
        self.object(value).ok_or(Failed)
    }

    /// An optional element to look in.
    fn root(&mut self, e: &'static Json) -> Result<Option<D::Node>, Failed> {
        if e.is_null() {
            return Ok(None);
        }
        let value = self.eval(e)?;
        Ok(self.object(value))
    }

    fn string(&mut self, e: &'static Json) -> Result<String, Failed> {
        match self.eval(e)? {
            Value::Text(t) => Ok(t),
            _ => Err(Failed),
        }
    }

    fn eval(&mut self, e: &'static Json) -> Result<V<D>, Failed> {
        let list = match e {
            Json::String(s) => return Ok(text(s)),
            Json::Bool(b) => return Ok(Value::Bool(*b)),
            Json::Array(list) => list,
            _ => return Err(Failed),
        };
        let found = |n: Option<D::Node>| n.map_or(Value::Null, Value::Object);
        let word = |i: usize| e[i].as_str().ok_or(Failed);
        Ok(match word(0)? {
            "sl" => {
                let selector = self.string(&e[1])?;
                let root = self.root(&e[2])?;
                if e[3] == true {
                    let root = root.or_else(|| self.document()).ok_or(Failed)?;
                    self.dom.call(&root, "querySelectorAll", &[Value::Text(selector)])
                } else {
                    found(self.one(root.as_ref(), &selector))
                }
            }
            "ev" => {
                let path = format!("//{}", self.string(&e[1])?);
                let root = self.root(&e[2])?;
                found(self.xpath(root.as_ref(), &path))
            }
            "id" => {
                let document = self.document().ok_or(Failed)?;
                self.dom.call(&document, "getElementById", &[text(word(1)?)])
            }
            "shadow" => found(self.shadow(None, word(1)?)),
            "parent" => match self.eval(&e[1])? {
                Value::Object(n) => self.dom.get(&n, "parentNode"),
                _ => Value::Null,
            },
            "chain" => self.chain(&list[1..]),
            "if" => {
                if self.one(None, word(1)?).is_none() {
                    return Ok(Value::Null);
                }
                self.chain(&list[2..])
            }
            "if_else" => {
                let branch = if self.one(None, word(1)?).is_some() { &e[2] } else { &e[3] };
                self.chain(branch.as_array().ok_or(Failed)?)
            }
            "get" => {
                let of = self.node(&e[1])?;
                self.dom.get(&of, word(2)?)
            }
            "call" => {
                let of = self.node(&e[1])?;
                let mut arguments = Vec::new();
                for a in &list[3..] {
                    arguments.push(self.eval(a)?);
                }
                self.dom.call(&of, word(2)?, &arguments)
            }
            "event" => self.dom.event(word(1)?, e[2] == true),
            "and" => match self.eval(&e[1])? {
                v if v.is_true() => self.eval(&e[2])?,
                v => v,
            },
            "or" => match self.eval(&e[1])? {
                v if v.is_true() => v,
                _ => self.eval(&e[2])?,
            },
            "not" => Value::Bool(!self.eval(&e[1])?.is_true()),
            "?" => {
                let branch = if self.eval(&e[1])?.is_true() { &e[2] } else { &e[3] };
                self.eval(branch)?
            }
            "cat" => Value::Text(self.string(&e[1])? + &self.string(&e[2])?),
            "var" => self.vars.get(word(1)?).cloned().unwrap_or(Value::Null),
            "class" => text(&self.mark),
            "document" => found(self.document()),
            "host" => Value::Bool(self.host == word(1)?),
            "host-part" => Value::Bool(self.host.split('.').any(|p| Some(p) == e[1].as_str())),
            "hostname-has" => Value::Bool(self.location("hostname").contains(word(1)?)),
            "path-starts" => Value::Bool(self.location("pathname").starts_with(word(1)?)),
            "path-has" => Value::Bool(self.location("pathname").contains(word(1)?)),
            _ => return Err(Failed),
        })
    }

    /// Clicks one after the other, as far as they are there (the next time
    /// goes on from here); the last one is the value.
    fn chain(&mut self, steps: &[Json]) -> V<D> {
        let (mut unique, mut optional, mut every) = (false, false, false);
        for i in self.chain..steps.len() {
            let Some(step) = steps[i].as_str() else { return Value::Null };
            if let Some(flags) = step.strip_prefix("FLAG:") {
                for flag in flags.split(',') {
                    match flag {
                        "UNIQUE" => unique = true,
                        "OPTIONAL" => optional = true,
                        "REQUIRED" => optional = false,
                        "ALL-MATCHES" => every = true,
                        "SINGLE-MATCH" => every = false,
                        _ => {}
                    }
                }
                continue;
            }
            let mut selector = step.to_string();
            if unique {
                selector += &if step.starts_with("//") {
                    format!("[not(contains(@class, \"{}\"))]", self.mark)
                } else {
                    format!(":not({})", self.mark)
                };
            }
            if i == steps.len() - 1 {
                return Value::Text(selector);
            }
            let found = if every && !selector.starts_with("//") && !selector.starts_with("(//") {
                self.all(None, &selector)
            } else {
                self.one(None, &selector).into_iter().collect()
            };
            if found.is_empty() && !optional {
                return Value::Null;
            }
            self.chain += 1;
            for e in found {
                if unique {
                    self.mark(&e, &self.mark);
                }
                if self.dom.get(&e, "nodeName").is("OPTION") {
                    self.dom.set(&e, "selected", Value::Bool(true));
                } else {
                    self.press(&e);
                }
            }
        }
        Value::Null
    }

    // ---- sites without a rule ----

    fn default(&mut self, round: usize) {
        let mut wait = 50;
        let pairs = data()["pairs"].as_array().map(Vec::as_slice).unwrap_or_default();
        static BOXES: OnceLock<String> = OnceLock::new();
        let boxes = BOXES.get_or_init(|| pairs.iter().filter_map(|p| p[0].as_str()).collect::<Vec<_>>().join(","));
        for b in self.all(None, boxes) {
            for pair in pairs {
                let Some(kind) = pair[0].as_str() else { continue };
                if !self.dom.call(&b, "matches", &[text(kind)]).is_true() {
                    continue;
                }
                let buttons: Vec<_> = pair[1].as_array().into_iter().flatten().filter_map(Json::as_str).collect();
                let root = self.object(self.dom.get(&b, "shadowRoot")).unwrap_or_else(|| b.clone());
                for e in self.all(Some(&root), &buttons.join(",")) {
                    if self.press_new(&e) {
                        // to be sure, but where it would undo the first
                        if kind != ".message-container" {
                            self.later(150, Task::Press(e));
                        }
                        wait += 150;
                    }
                }
            }
        }
        let groups = data()["groups"].as_array().map(Vec::as_slice).unwrap_or_default();
        let Some(group) = groups.get(round % groups.len().max(1)).and_then(Json::as_str) else { return };
        for e in self.all(None, group) {
            if self.press_new(&e) {
                self.later(300, Task::Again(e));
                wait += 100;
            }
        }
        if round < 100 * groups.len() {
            self.later(wait, Task::Default(round + 1));
        }
    }

    /// Clicks what was not clicked yet.
    fn press_new(&self, e: &D::Node) -> bool {
        if self.marked(e, DONE) != Some(false) {
            return false;
        }
        self.mark(e, DONE);
        if self.is(e, "disabled") {
            self.dom.set(e, "disabled", Value::Bool(false));
        }
        self.press(e);
        true
    }

    // ---- Google ----

    fn google(&mut self, round: u32) {
        let click = |e: Option<D::Node>| e.map(|e| self.press(&e)).is_some();
        let (host, path) = (self.location("hostname"), self.location("pathname"));
        let done = if host.split('.').next() == Some("consent") {
            match path.as_str() {
                "/m" => click(self.one(
                    None,
                    "form[action*=\"//consent.\"][action$=\"/s\"] button, form[action*=\"//consent.\"][action$=\"/save\"] button",
                )),
                // (phones)
                "/ml" => click(self.one(None, ".saveButtonContainerNarrowScreen > form:last-child .button")),
                _ => false,
            }
        } else if host == "ogs.google.com" && path == "/widget/callout" {
            self.xpath(None, "//span[contains(text(), \"This site uses cookies\")]").is_some()
                && click(self.one(None, "button"))
        } else {
            let banner = self
                .one(None, "div[aria-modal=\"true\"][style*=\"block\"]")
                .filter(|b| self.one(Some(b), "a[href*=\"policies.google.com/technologies/cookies\"]").is_some());
            let found = banner.is_some_and(|b| click(self.one(Some(&b), "button + button")));
            if found
                && let Some(field) = self
                    .one(None, "form[role=\"search\"][action=\"/search\"]:not([id]) input[aria-autocomplete=\"both\"]")
            {
                self.dom.call(&field, "focus", &[]);
            }
            // the privacy reminder
            click(self.one(
                None,
                "form[action^=\"/signin/privacyreminder\"] > div > span > div:not([role]) > div:not([tabindex]) span + div",
            ));
            if self.location("hash") == "#cns=1"
                && let Some(l) = self.object(self.dom.get(&self.dom.window(), "location"))
            {
                self.dom.set(&l, "hash", text("#cns=0"));
            }
            found
        };
        if !done && round < 299 {
            self.later(250, Task::Google(round + 1));
        }
    }
}

/// A rule's part that JavaScript would have thrown an exception for.
struct Failed;

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    type Found = dyn Fn(&str, usize) -> bool;

    /// A page that has what `found` says (all of it, by default), and keeps
    /// a list of what was done to it. Its elements are how they were found.
    struct Fake {
        host: String,
        path: String,
        found: Box<Found>,
        /// what properties elements have, where it matters
        odd: Box<dyn Fn(&str) -> bool>,
        state: RefCell<State>,
    }

    #[derive(Default)]
    struct State {
        log: Vec<String>,
        asked: usize,
        set: HashMap<String, Value<String>>,
        jar: Vec<(String, String)>,
    }

    impl Fake {
        fn new(host: &str) -> Self {
            Fake {
                host: host.into(),
                path: "/".into(),
                found: Box::new(|_, _| true),
                odd: Box::new(|_| false),
                state: RefCell::default(),
            }
        }

        fn find(&self, id: String) -> Value<String> {
            let mut s = self.state.borrow_mut();
            s.log.push(format!("? {id}"));
            s.asked += 1;
            if (self.found)(&id, s.asked) { Value::Object(id) } else { Value::Null }
        }
    }

    impl Dom for std::rc::Rc<Fake> {
        type Node = String;

        fn window(&self) -> String {
            "window".into()
        }

        fn get(&self, of: &String, property: &str) -> Value<String> {
            if let Some(v) = self.state.borrow().set.get(&format!("{of}.{property}")) {
                return v.clone();
            }
            let object = |id: String| Value::Object(id);
            match (of.as_str(), property) {
                ("window", "document" | "location" | "localStorage" | "sessionStorage") => object(property.into()),
                ("location", "hostname") => text(&self.host),
                ("location", "pathname") => text(&self.path),
                ("location", _) => text(""),
                ("document", "location") => object("location".into()),
                ("document", "cookie") => {
                    let jar: Vec<_> = self.state.borrow().jar.iter().map(|(k, v)| format!("{k}={v}")).collect();
                    Value::Text(jar.join("; "))
                }
                (_, "length") => Value::Number(2),
                (_, "className" | "id") => text(""),
                (_, "nodeName") => text(if (self.odd)(&format!("{of}.nodeName")) { "OPTION" } else { "DIV" }),
                (_, "disabled" | "checked") => Value::Bool((self.odd)(&format!("{of}.{property}"))),
                (_, "shadowRoot") if (self.odd)(&format!("{of}.shadowRoot")) => Value::Null,
                _ => object(format!("{of}.{property}")),
            }
        }

        fn set(&self, of: &String, property: &str, value: Value<String>) {
            let mut s = self.state.borrow_mut();
            let shown = match &value {
                Value::Text(t) => t.clone(),
                Value::Bool(b) => b.to_string(),
                other => format!("{other:?}"),
            };
            s.log.push(format!("{of}.{property} = {shown}"));
            if property == "cookie" {
                let (name, value) = shown.split(';').next().unwrap().split_once('=').unwrap();
                s.jar.retain(|(n, _)| n != name);
                if !shown.contains("expires=") {
                    s.jar.push((name.into(), value.into()));
                }
            } else {
                s.set.insert(format!("{of}.{property}"), value);
            }
        }

        fn call(&self, of: &String, method: &str, arguments: &[Value<String>]) -> Value<String> {
            let words: Vec<String> = arguments
                .iter()
                .map(|a| match a {
                    Value::Text(t) | Value::Object(t) => t.clone(),
                    Value::Number(n) => n.to_string(),
                    _ => String::new(),
                })
                .collect();
            let first = words.first().cloned().unwrap_or_default();
            match method {
                "querySelector" | "getElementById" => self.find(format!("{of}|{first}")),
                // (always a list; an empty one has no length)
                "querySelectorAll" => match self.find(format!("{of}|all {first}")) {
                    Value::Null => Value::Null,
                    list => list,
                },
                "evaluate" => self.find(format!("{}|{first}", words[1])),
                "iterateNext" => Value::Object(of.clone()),
                "item" => Value::Object(format!("{of}#{first}")),
                "contains" => Value::Bool(self.state.borrow().set.contains_key(&format!("{of} {first}"))),
                "add" => {
                    self.state.borrow_mut().set.insert(format!("{of} {first}"), Value::Null);
                    Value::Null
                }
                "matches" => Value::Bool((self.odd)(&format!("{of} {first}"))),
                "getItem" => self.state.borrow().set.get(&format!("{of} {first}")).cloned().unwrap_or(Value::Null),
                "setItem" => {
                    let mut s = self.state.borrow_mut();
                    s.log.push(format!("{of} {first} = {}", words[1]));
                    s.set.insert(format!("{of} {first}"), text(&words[1]));
                    Value::Null
                }
                _ => {
                    self.state.borrow_mut().log.push(format!("{of}.{method}({})", words.join(",")));
                    Value::Null
                }
            }
        }

        fn event(&self, kind: &str, bubbles: bool) -> Value<String> {
            Value::Object(format!("{kind} {bubbles}"))
        }
    }

    fn play(page: Fake, handler: Handler) -> Vec<String> {
        let page = std::rc::Rc::new(page);
        play_on(&page, handler);
        page.state.take().log
    }

    fn play_on(page: &std::rc::Rc<Fake>, handler: Handler) {
        let mut run = Run::new(page.clone(), Some(handler), "i".into());
        while run.next().is_some() {
            run.step();
        }
    }

    fn done(log: &[String]) -> Vec<&str> {
        log.iter().map(String::as_str).filter(|l| !l.starts_with("? ")).collect()
    }

    #[test]
    fn clicks_a_sites_button_once() {
        // (a rule for the site, on a page of it)
        let log = play(Fake::new("www.pentaxforum.nl"), Handler::Click);
        assert_eq!(done(&log), ["document|.note input[value=\"cookies accepteren\"].click()"]);
        // it is waited for
        let mut page = Fake::new("pentaxforum.nl");
        page.found = Box::new(|_, asked| asked > 20);
        assert_eq!(done(&play(page, Handler::Click)).len(), 1);
        // but not forever
        let mut page = Fake::new("pentaxforum.nl");
        page.found = Box::new(|_, _| false);
        assert_eq!(play(page, Handler::Click).len(), 51);
    }

    #[test]
    fn a_shop_in_every_country_has_one_rule() {
        for host in ["www.taxfix.de", "taxfix.co.uk"] {
            let log = play(Fake::new(host), Handler::Click);
            assert_eq!(
                done(&log),
                ["document|.ccb #banner\\.customize.click()", "document|#overlay\\.saveSelection.click()"]
            );
        }
    }

    #[test]
    fn rules_with_statements() {
        let mut page = Fake::new("www.facebook.com");
        page.path = "/help/1".into();
        let log = play(page, Handler::Click);
        assert!(done(&log)[0].contains("div:nth-child(2) > div[role=\"button\"].click()"), "{log:?}");
        let log = play(Fake::new("de.wetransfer.com"), Handler::Click);
        assert_eq!(done(&log)[0], "document|.welcome--tandc .button.welcome__agree.click()");
        // a part of the page that is not there is no error: it is tried again
        let mut page = Fake::new("wakelet.com");
        page.found = Box::new(|_, asked| asked > 3);
        assert_eq!(done(&play(page, Handler::Click)).len(), 1);
    }

    /// No rule has something `eval` or `run` does not know.
    #[test]
    fn every_rule_is_understood() {
        const EXPRESSIONS: &str = "sl ev id shadow parent chain if if_else get call event and or not ? cat var class \
                                   document host host-part hostname-has path-starts path-has";
        fn expression(e: &Json) {
            let Some(list) = e.as_array() else {
                return assert!(e.is_string() || e.is_boolean() || e.is_null(), "{e}");
            };
            let kind = e[0].as_str().unwrap_or_default();
            assert!(EXPRESSIONS.split_whitespace().any(|k| k == kind), "{e}");
            match kind {
                "chain" | "if" => assert!(list.iter().all(Json::is_string), "{e}"),
                "if_else" => assert!(e[1].is_string() && e[2].is_array() && e[3].is_array(), "{e}"),
                _ => list[1..].iter().for_each(expression),
            }
        }
        fn statements(list: &Json) {
            for s in list.as_array().expect("statements") {
                match s[0].as_str().unwrap_or_default() {
                    "return" | "run" => expression(&s[1]),
                    "let" => expression(&s[2]),
                    "put" => [&s[1], &s[3]].into_iter().for_each(expression),
                    "when" => {
                        expression(&s[1]);
                        statements(&s[2]);
                        statements(&s[3]);
                    }
                    "each" => {
                        expression(&s[1]);
                        statements(&s[3]);
                    }
                    _ => panic!("{s}"),
                }
            }
        }
        for table in ["parts", "hosts"] {
            for (_, rule) in data()["clicks"][table].as_object().unwrap() {
                match rule.get("do") {
                    Some(list) => statements(list),
                    None => expression(rule),
                }
            }
        }
    }

    #[test]
    fn stores_and_reloads_once() {
        let page = std::rc::Rc::new(Fake::new("eqmac.app"));
        play_on(&page, Handler::LocalStorage);
        let set = "localStorage EQM_PRIVACY_CONSENT_CHOSEN = true";
        assert_eq!(done(&page.state.borrow().log), [set, "location.reload()"]);
        // the page again: all there
        play_on(&page, Handler::LocalStorage);
        assert_eq!(page.state.borrow().log.len(), 2);
    }

    #[test]
    fn sets_cookies_and_reloads_once() {
        let page = std::rc::Rc::new(Fake::new("www.telecinco.es"));
        page.state.borrow_mut().jar.push(("ms_cookies_alert_accepted".into(), "no".into()));
        play_on(&page, Handler::Cookies);
        assert_eq!(
            page.state.borrow().log,
            [
                "document.cookie = ms_cookies_alert_accepted=; domain=telecinco.es; expires=Thu, 01 Jan 1970 00:00:01 GMT;",
                "document.cookie = ms_cookies_alert_accepted=true",
                "location.reload()"
            ]
        );
        play_on(&page, Handler::Cookies);
        assert_eq!(page.state.borrow().log.len(), 3);
    }

    #[test]
    fn known_banners_and_players() {
        let mut page = Fake::new("unknown.example");
        page.odd = Box::new(|what| what.ends_with(" #onetrust-consent-sdk"));
        let log = play(page, Handler::Default);
        assert!(done(&log)[0].contains(".ot-pc-refuse-all-handler"), "{:?}", done(&log));
        // Google's
        let mut page = Fake::new("consent.google.com");
        page.path = "/m".into();
        assert_eq!(done(&play(page, Handler::Google)).len(), 1);
        // a player in a frame, whatever the page's handler
        let mut page = Fake::new("www.dailymotion.com");
        page.path = "/embed/video/x".into();
        let page = std::rc::Rc::new(page);
        let mut run = Run::new(page.clone(), None, "i".into());
        assert_eq!(run.next(), Some(1500));
        run.step();
        assert_eq!(page.state.borrow().log.iter().filter(|l| l.ends_with(".click()")).count(), 2);
    }

    /// What `play` finds on a page: not everything, and some of it late,
    /// but always the same for a `seed`.
    fn mix(text: &str, seed: u32) -> u32 {
        let h =
            format!("{seed}:{text}").encode_utf16().fold(2166136261u32, |h, c| (h ^ c as u32).wrapping_mul(16777619));
        h ^ (h >> 15)
    }

    /// Every path a rule asks about, in front and in the middle.
    fn paths(rule: &Json, into: &mut Vec<String>) {
        if let Some(list) = rule.as_array() {
            if let (Some("path-starts" | "path-has"), Some(p)) = (rule[0].as_str(), rule[1].as_str()) {
                into.push(p.to_string());
            }
            list.iter().for_each(|r| paths(r, into));
        } else if let Some(map) = rule.as_object() {
            map.values().for_each(|r| paths(r, into));
        }
    }

    /// Every rule does what it did when it was compared with the scripts it
    /// comes from (played.txt: a hash of all steps, on four pages).
    /// After an import, or a change that is meant: look at what is different,
    /// then run with SURF_PLAYED=write.
    #[test]
    fn every_rule_does_what_it_did() {
        let mut played = String::new();
        let mut all = |kind: &str, host: &str, rule: &Json, handler: fn() -> Handler| {
            let mut on = vec!["/".to_string()];
            paths(rule, &mut on);
            let mut hash = 0;
            for path in on {
                for seed in 0..4 {
                    let mut page = Fake::new(host);
                    page.path = path.clone();
                    page.found = Box::new(move |id, asked| match seed {
                        0 => false,
                        1 => true,
                        _ => {
                            let m = mix(id, seed);
                            !m.is_multiple_of(4) && asked > (m >> 8) as usize % 9
                        }
                    });
                    page.odd = Box::new(move |what| seed > 0 && mix(what, seed).is_multiple_of(3));
                    hash = mix(&play(page, handler()).join("\n"), hash);
                }
            }
            played += &format!("{kind} {host} {hash:08x}\n");
        };
        for table in ["parts", "hosts"] {
            for (host, rule) in data()["clicks"][table].as_object().unwrap() {
                let host = if table == "parts" { format!("{host}.example") } else { host.clone() };
                all("click", &host, rule, || Handler::Click);
            }
        }
        for (kind, table, handler) in [
            ("session", "session", (|| Handler::SessionStorage) as fn() -> Handler),
            ("local", "local", || Handler::LocalStorage),
            ("cookies", "cookies", || Handler::Cookies),
        ] {
            for host in data()[table].as_object().unwrap().keys() {
                all(kind, host, &Json::Null, handler);
            }
        }
        all("google", "consent.google.com", &Json::Null, || Handler::Google);
        all("default", "unknown.example", &Json::Null, || Handler::Default);
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/played.txt");
        if std::env::var("SURF_PLAYED").is_ok_and(|v| v == "write") {
            std::fs::write(file, &played).unwrap();
        }
        let before = std::fs::read_to_string(file).unwrap();
        let different: Vec<_> = played.lines().filter(|l| !before.lines().any(|b| b == *l)).take(20).collect();
        assert!(different.is_empty() && before.lines().count() == played.lines().count(), "{different:#?}");
    }

    /// A page where everything is there, and an expression on it.
    fn value(e: Json) -> Result<Value<String>, Failed> {
        let mut run = Run::new(std::rc::Rc::new(Fake::new("a.example")), None, "i".into());
        run.eval(Box::leak(Box::new(e)))
    }

    #[test]
    fn javascripts_truth() {
        let of = |v: Value<String>| v.is_true();
        assert!(of(Value::Number(2)) && of(text("x")) && of(Value::Object("x".into())) && of(Value::Bool(true)));
        assert!(!of(Value::Number(0)) && !of(text("")) && !of(Value::Null) && !of(Value::Bool(false)));
    }

    #[test]
    fn expressions() {
        use serde_json::json;
        let is = |e: Json, t: &str| value(e).is_ok_and(|v| v.is(t));
        assert!(is(json!(["or", "a", "b"]), "a") && is(json!(["or", "", "b"]), "b"));
        assert!(is(json!(["and", "a", "b"]), "b") && is(json!(["and", "", "b"]), ""));
        assert!(matches!(value(json!(["document"])), Ok(Value::Object(d)) if d == "document"));
        // what a new version of the rules may have: the site is left alone
        assert!(value(json!(["new"])).is_err() && value(json!(5)).is_err());
        assert!(value(json!(["cat", true, "b"])).is_err());
        let mut run = Run::new(std::rc::Rc::new(Fake::new("a.example")), None, "i".into());
        assert!(run.run(Box::leak(Box::new([json!(["new"])]))).is_err());
        // steps that are only flags end with nothing
        assert!(matches!(run.chain(&[json!("FLAG:NEW,OPTIONAL")]), Value::Null));
        assert!(Handler::named("9_new").is_none());
    }

    /// Google's other pages. `found`: what of them is there.
    fn google(host: &str, path: &str, hash: &str, found: &'static str) -> Vec<String> {
        let mut page = Fake::new(host);
        page.path = path.into();
        page.found = Box::new(move |id, asked| found.split('|').any(|f| id.contains(f)) || asked > 300);
        page.state.borrow_mut().set.insert("location.hash".into(), text(hash));
        done(&play(page, Handler::Google)).into_iter().map(String::from).collect()
    }

    #[test]
    fn googles_pages() {
        let clicks = |log: &[String]| log.iter().filter(|l| l.ends_with(".click()")).count();
        assert_eq!(clicks(&google("consent.youtube.com", "/ml", "", "saveButton")), 1);
        assert_eq!(clicks(&google("consent.google.com", "/new", "", "button")), 0);
        assert_eq!(clicks(&google("ogs.google.com", "/widget/callout", "", "cookies|button")), 1);
        let log = google("www.google.com", "/", "#cns=1", "div[aria-modal|policies.google|button + button|input[aria");
        assert!(log.iter().any(|l| l.ends_with(".focus()")), "{log:?}");
        assert!(log.contains(&"location.hash = #cns=0".to_string()), "{log:?}");
    }
}
