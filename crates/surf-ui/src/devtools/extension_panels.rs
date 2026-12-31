//! The panels extensions add (React, Vue, Redux, …). An extension's devtools
//! page runs unseen while the tools are open; Surf gives it Chrome's
//! `chrome.devtools` (extension_api.js), which Chrome has in its own tools
//! alone. Its panels are frames in that page, so there is one view for each
//! extension, which goes to where one of them is looked at.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::glib;
use serde_json::{Value, json};
use surf_engine::{DevTools, WebView};

use super::elements::Elements;
use super::network::Network;
use super::page::Page;
use super::remote;

const API: &str = include_str!("extension_api.js");
/// What the page calls to be heard here.
const EAR: &str = "__surfDevtools";
/// How long a page may take to say what it has.
const MAX_TITLE: usize = 40;

/// A place where the extension's view, or something of its, is shown.
struct Slot {
    number: i64,
    root: gtk::Box,
    /// In the tools' own stack, not beside the styles.
    panel: bool,
    /// It shows a page of the extension.
    has_page: Cell<bool>,
    buttons: gtk::Box,
}

struct Host {
    id: String,
    name: String,
    view: WebView,
    session: RefCell<Option<DevTools>>,
    /// The contexts of the extension's own pages there.
    trusted: RefCell<Vec<i64>>,
    slots: RefCell<Vec<Rc<Slot>>>,
    wants_requests: Cell<bool>,
}

pub(crate) struct Extensions {
    inspected: glib::WeakRef<WebView>,
    page: Rc<Page>,
    stack: adw::ViewStack,
    elements: Rc<Elements>,
    network: Rc<Network>,
    open_source: super::OpenSource,
    hosts: RefCell<Vec<Rc<Host>>>,
    me: Weak<Self>,
}

/// Whether extensions may look into a page: not the browser's own, nor the
/// store they come from.
fn may_inspect(url: &str) -> bool {
    let Ok(uri) = glib::Uri::parse(url, glib::UriFlags::NONE) else { return url.is_empty() };
    let store = |host: &str| host == "chromewebstore.google.com" || host == "chrome.google.com";
    matches!(uri.scheme().as_str(), "http" | "https" | "file" | "about" | "data" | "blob" | "filesystem")
        && !uri.host().is_some_and(|h| store(&h))
}

fn theme() -> &'static str {
    if adw::StyleManager::default().is_dark() { "dark" } else { "default" }
}

fn url_of(extension: &str, path: &str) -> String {
    format!("chrome-extension://{extension}/{}", path.trim_start_matches('/'))
}

/// An error as `inspectedWindow.eval` tells it.
fn failure(code: &str, description: &str) -> Value {
    json!({ "isError": true, "code": code, "description": description, "details": [] })
}

/// The resources of a frame and those in it.
fn resources(tree: &Value, found: &mut Vec<Value>) {
    let frame = tree["frame"]["id"].clone();
    let one = |url: &Value, kind: &str| json!({ "url": url, "type": kind.to_lowercase(), "frame": frame });
    found.push(one(&tree["frame"]["url"], "document"));
    let list = |key: &str| tree[key].as_array().into_iter().flatten();
    found.extend(list("resources").map(|r| one(&r["url"], r["type"].as_str().unwrap_or("other"))));
    list("childFrames").for_each(|f| resources(f, found));
}

/// The frame at a URL.
fn frame_at(tree: &Value, url: &str) -> Option<String> {
    let frame = &tree["frame"];
    if frame["url"] == url {
        return frame["id"].as_str().map(str::to_string);
    }
    tree["childFrames"].as_array().into_iter().flatten().find_map(|f| frame_at(f, url))
}

impl Host {
    fn tell(&self, message: &Value) {
        if let Some(session) = &*self.session.borrow() {
            // (JSON is JavaScript)
            let expression = format!("globalThis.__surfTell?.({message})");
            session.send("Runtime.evaluate", json!({ "expression": expression }));
        }
    }

    fn event(&self, event: &str, args: Value) {
        self.tell(&json!({ "event": event, "args": args }));
    }

    fn answer(&self, id: &Value, args: Value) {
        self.tell(&json!({ "id": id, "args": args }));
    }

    fn slot(&self, number: &Value) -> Option<Rc<Slot>> {
        self.slots.borrow().iter().find(|s| *number == s.number).cloned()
    }

    /// The view goes where one of its panels is looked at.
    fn show(&self, slot: &Slot) {
        if slot.has_page.get() && self.view.parent().as_ref() != Some(slot.root.upcast_ref()) {
            if let Some(old) = self.view.parent().and_downcast::<gtk::Box>() {
                old.remove(&self.view);
            }
            slot.root.append(&self.view);
        }
        self.tell(&json!({ "event": "show", "number": slot.number, "on": true }));
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.session.take();
        if let Some(old) = self.view.parent().and_downcast::<gtk::Box>() {
            old.remove(&self.view);
        }
        self.view.close();
    }
}

impl Extensions {
    pub fn new(
        inspected: &WebView,
        page: Rc<Page>,
        stack: &adw::ViewStack,
        elements: &Rc<Elements>,
        network: &Rc<Network>,
        open_source: super::OpenSource,
    ) -> Rc<Self> {
        let extensions = Rc::new_cyclic(|me: &Weak<Self>| Self {
            inspected: inspected.downgrade(),
            page,
            stack: stack.clone(),
            elements: elements.clone(),
            network: network.clone(),
            open_source,
            hosts: RefCell::default(),
            me: me.clone(),
        });
        let weak = extensions.me.clone();
        elements.on_select.borrow_mut().push(Box::new(move |_, _| {
            if let Some(e) = weak.upgrade() {
                e.hosts.borrow().iter().for_each(|h| h.event("selected", json!([])));
            }
        }));
        let weak = extensions.me.clone();
        network.on_finished.borrow_mut().push(Box::new(move |id| {
            let Some(e) = weak.upgrade() else { return };
            let hosts = e.hosts.borrow();
            if hosts.iter().any(|h| h.wants_requests.get())
                && let Some(entry) = e.network.har_entry(id)
            {
                hosts.iter().filter(|h| h.wants_requests.get()).for_each(|h| h.event("finished", json!([entry, id])));
            }
        }));
        let weak = extensions.me.clone();
        let manager = adw::StyleManager::default();
        let handler = manager.connect_dark_notify(move |_| {
            if let Some(e) = weak.upgrade() {
                e.hosts.borrow().iter().for_each(|h| h.event("theme", json!([theme()])));
            }
        });
        // (the manager outlives the tools)
        let handler = Cell::new(Some(handler));
        stack.connect_destroy(move |_| {
            if let Some(handler) = handler.take() {
                manager.disconnect(handler);
            }
        });
        extensions
    }

    /// The devtools pages of the extensions that run here: those that
    /// started since get theirs, those that stopped lose it.
    pub fn follow(self: &Rc<Self>) {
        let Some(inspected) = self.inspected.upgrade() else { return };
        let mut wanted = crate::extensions::loaded();
        // (in a private window those that have an instance of their own)
        wanted.retain(|e| e.manifest.devtools.is_some() && (!inspected.is_private() || e.manifest.split));
        let running: Vec<String> = self.hosts.borrow().iter().map(|h| h.id.clone()).collect();
        for id in running.iter().filter(|id| !wanted.iter().any(|e| e.id == **id)) {
            self.stop(id);
        }
        for e in wanted.iter().filter(|e| !running.contains(&e.id)) {
            if let Some(page) = e.manifest.devtools.as_deref() {
                self.add(&inspected, &e.id, &e.manifest.name, page.to_string());
            }
        }
    }

    fn add(self: &Rc<Self>, inspected: &WebView, id: &str, name: &str, path: String) {
        let view = if inspected.is_private() { inspected.new_sibling() } else { WebView::new() };
        crate::extension_host::open_links_in_tabs(&view);
        // (as in Chrome, its page is in no tab)
        view.hide_from_extensions();
        view.set_vexpand(true);
        view.set_hexpand(true);
        let host = Rc::new(Host {
            id: id.into(),
            name: name.into(),
            view: view.clone(),
            session: RefCell::default(),
            trusted: RefCell::default(),
            slots: RefCell::default(),
            wants_requests: Cell::new(false),
        });
        self.hosts.borrow_mut().push(host.clone());
        let tab = inspected.browser_id().unwrap_or(0);
        // Chromium forgets what a session was told when the page moves to
        // another process, as it does from the first empty one. So one of the
        // extension's own comes first (its manifest: every extension has
        // one), and its devtools page when that is there.
        view.load_uri(&url_of(id, "manifest.json"));
        let (me, host, path) = (self.me.clone(), Rc::downgrade(&host), Cell::new(Some(path)));
        view.connect_is_loading_notify(move |view| {
            if view.is_loading() || !view.uri().starts_with("chrome-extension://") {
                return;
            }
            let (Some(host), Some(path)) = (host.upgrade(), path.take()) else { return };
            let Some(session) = view.devtools() else { return };
            let (me, weak) = (me.clone(), Rc::downgrade(&host));
            session.connect_event(move |method, p| {
                if let (Some(e), Some(host)) = (me.upgrade(), weak.upgrade()) {
                    e.heard(&host, method, p);
                }
            });
            let script = format!("(() => {{ const TAB = {tab}, THEME = '{}';\n{API}\n}})()", theme());
            session.send("Page.enable", json!({}));
            session.send("Runtime.enable", json!({}));
            session.send("Runtime.addBinding", json!({ "name": EAR }));
            session.send("Page.addScriptToEvaluateOnNewDocument", json!({ "source": script }));
            *host.session.borrow_mut() = Some(session);
            view.load_uri(&url_of(&host.id, &path));
        });
    }

    fn stop(&self, extension: &str) {
        let gone = self.hosts.borrow().iter().position(|h| h.id == extension);
        let Some(host) = gone.map(|at| self.hosts.borrow_mut().remove(at)) else { return };
        for slot in host.slots.take() {
            self.remove(&slot);
        }
    }

    fn remove(&self, slot: &Slot) {
        if slot.panel {
            self.stack.remove(&slot.root);
        } else if let Some(stack) = slot.root.parent().and_downcast::<gtk::Stack>() {
            stack.remove(&slot.root);
        }
    }

    /// The page went elsewhere.
    pub fn navigated(&self, url: &str) {
        self.hosts.borrow().iter().for_each(|h| h.event("navigated", json!([url])));
    }

    /// An event of an extension's page.
    fn heard(self: &Rc<Self>, host: &Rc<Host>, method: &str, p: &Value) {
        match method {
            "Runtime.executionContextCreated" => {
                let c = &p["context"];
                if c["origin"] == format!("chrome-extension://{}", host.id) && c["auxData"]["isDefault"] == true {
                    host.trusted.borrow_mut().extend(c["id"].as_i64());
                }
            }
            "Runtime.executionContextDestroyed" => {
                host.trusted.borrow_mut().retain(|id| p["executionContextId"] != *id);
            }
            "Runtime.executionContextsCleared" => host.trusted.borrow_mut().clear(),
            "Page.frameNavigated" if p["frame"].get("parentId").is_none() => {
                // (it started anew: with its panels)
                for slot in host.slots.take() {
                    self.remove(&slot);
                }
                host.wants_requests.set(false);
            }
            "Runtime.bindingCalled" if p["name"] == EAR => {
                let from = p["executionContextId"].as_i64();
                if !host.trusted.borrow().iter().any(|id| Some(*id) == from) {
                    return;
                }
                if let Some(message) = p["payload"].as_str().and_then(|m| serde_json::from_str::<Value>(m).ok()) {
                    self.asked(host, &message);
                }
            }
            _ => {}
        }
    }

    /// Answers a call of `chrome.devtools`.
    fn asked(self: &Rc<Self>, host: &Rc<Host>, message: &Value) {
        let (id, p) = (message["id"].clone(), &message["params"]);
        match message["method"].as_str().unwrap_or("") {
            "createPanel" => {
                let slot = self.slot(p, true);
                let title: String = p["title"].as_str().unwrap_or(&host.name).chars().take(MAX_TITLE).collect();
                let name = format!("extension-{}-{}", host.id, slot.number);
                let page = self.stack.add_titled(&slot.root, Some(&name), title.trim());
                page.set_icon_name(Some("application-x-addon-symbolic"));
                self.watch(host, slot);
                host.answer(&id, json!([]));
            }
            "createPane" => {
                let slot = self.slot(p, false);
                let title: String = p["title"].as_str().unwrap_or(&host.name).chars().take(MAX_TITLE).collect();
                self.elements.side.add_titled(&slot.root, None, title.trim());
                self.watch(host, slot);
                host.answer(&id, json!([]));
            }
            "paneShows" => {
                let Some(slot) = host.slot(&p["number"]) else { return };
                if p["page"] == true {
                    slot.has_page.set(true);
                    clear(&slot, &host.view);
                    if slot.root.is_mapped() {
                        host.show(&slot);
                    }
                } else {
                    self.show_value(&slot, p, &host.view);
                }
                host.answer(&id, json!([]));
            }
            "showPanel" => {
                if let Some(slot) = host.slot(&p["number"]).filter(|s| s.panel) {
                    self.stack.set_visible_child(&slot.root);
                }
            }
            "button" => {
                let Some(slot) = host.slot(&p["panel"]) else { return };
                let number = p["number"].as_i64().unwrap_or(0);
                let text = p["tooltip"].as_str().filter(|t| !t.is_empty()).unwrap_or("Button");
                let name = format!("button-{number}");
                let mut there = slot.buttons.first_child();
                while there.as_ref().is_some_and(|b| b.widget_name() != name) {
                    there = there.and_then(|b| b.next_sibling());
                }
                let button = there.and_downcast::<gtk::Button>().unwrap_or_else(|| {
                    let button = gtk::Button::builder().css_classes(["flat"]).build();
                    button.set_widget_name(&name);
                    let (weak, panel) = (Rc::downgrade(host), slot.number);
                    button.connect_clicked(move |_| {
                        if let Some(host) = weak.upgrade() {
                            host.tell(&json!({ "event": "button", "panel": panel, "number": number }));
                        }
                    });
                    slot.buttons.append(&button);
                    button
                });
                button.set_label(text);
                button.set_sensitive(p["disabled"] != true);
                slot.buttons.set_visible(true);
            }
            "openResource" => {
                let of = |key: &str| p[key].as_u64().unwrap_or(0) as u32;
                (self.open_source)(p["url"].as_str().unwrap_or(""), of("line"), of("column"));
                host.answer(&id, json!([]));
            }
            "watchRequests" => host.wants_requests.set(true),
            "har" => host.answer(&id, json!([self.network.har()["log"]])),
            "requestContent" => {
                let weak = Rc::downgrade(host);
                self.network.content(p["id"].as_str().unwrap_or(""), move |r| content(&weak, &id, r, "body"));
            }
            "resources" | "resourceContent" | "reload" | "eval" if !self.may_inspect() => {
                let args = match message["method"].as_str() {
                    Some("resources") => json!([[]]),
                    Some("eval") => json!([null, failure("E_FAILED", "Extensions cannot look into this page")]),
                    _ => json!([]),
                };
                host.answer(&id, args);
            }
            "resources" => {
                let weak = Rc::downgrade(host);
                self.page.session.call("Page.getResourceTree", json!({}), move |r| {
                    let mut found = Vec::new();
                    if let Ok(r) = r {
                        resources(&r["frameTree"], &mut found);
                    }
                    if let Some(host) = weak.upgrade() {
                        host.answer(&id, json!([found]));
                    }
                });
            }
            "resourceContent" => {
                let weak = Rc::downgrade(host);
                let params = json!({ "frameId": p["frame"], "url": p["url"] });
                self.page.session.call("Page.getResourceContent", params, move |r| content(&weak, &id, r, "content"));
            }
            "reload" => {
                if let Some(agent) = p["userAgent"].as_str().filter(|a| !a.is_empty()) {
                    self.page.session.send("Emulation.setUserAgentOverride", json!({ "userAgent": agent }));
                }
                let mut params = json!({ "ignoreCache": p["ignoreCache"] == true });
                if let Some(script) = p["injectedScript"].as_str() {
                    params["scriptToEvaluateOnLoad"] = script.into();
                }
                self.page.session.send("Page.reload", params);
            }
            "eval" => self.evaluate(host, id, p),
            other => log::debug!("devtools of {}: unknown request {other}", host.name),
        }
    }

    fn may_inspect(&self) -> bool {
        self.inspected.upgrade().is_some_and(|v| may_inspect(&v.uri()))
    }

    fn slot(&self, p: &Value, panel: bool) -> Rc<Slot> {
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        let buttons = gtk::Box::builder().spacing(6).margin_start(6).margin_end(6).visible(false).build();
        root.append(&buttons);
        Rc::new(Slot { number: p["number"].as_i64().unwrap_or(0), root, panel, has_page: Cell::new(panel), buttons })
    }

    /// Tells the extension when a place is looked at.
    fn watch(&self, host: &Rc<Host>, slot: Rc<Slot>) {
        for on in [true, false] {
            let root = slot.root.clone();
            let (host, slot) = (Rc::downgrade(host), Rc::downgrade(&slot));
            let changed = move || {
                // (the view cannot move while widgets are being shown)
                let (host, slot) = (host.clone(), slot.clone());
                glib::idle_add_local_once(move || {
                    let (Some(host), Some(slot)) = (host.upgrade(), slot.upgrade()) else { return };
                    if slot.root.is_mapped() != on {
                        return;
                    }
                    if on {
                        host.show(&slot);
                    } else {
                        host.tell(&json!({ "event": "show", "number": slot.number, "on": false }));
                    }
                });
            };
            if on {
                root.connect_map(move |_| changed());
            } else {
                root.connect_unmap(move |_| changed());
            }
        }
        host.slots.borrow_mut().push(slot);
    }

    /// Shows an object, or what an expression gives, in a pane.
    fn show_value(&self, slot: &Rc<Slot>, p: &Value, view: &WebView) {
        slot.has_page.set(false);
        clear(slot, view);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_start(8)
            .margin_end(8)
            .margin_top(8)
            .build();
        if let Some(name) = p["name"].as_str().filter(|n| !n.is_empty()) {
            content.append(&gtk::Label::builder().label(name).xalign(0.0).css_classes(["heading"]).build());
        }
        let scroller = gtk::ScrolledWindow::builder().child(&content).vexpand(true);
        slot.root.append(&scroller.hscrollbar_policy(gtk::PolicyType::Never).build());
        let Some(expression) = p["expression"].as_str() else {
            return content.append(&super::text_view(&serde_json::to_string_pretty(&p["object"]).unwrap_or_default()));
        };
        if !self.may_inspect() {
            return;
        }
        let session = self.page.session.clone();
        let params = json!({ "expression": expression, "includeCommandLineAPI": true, "generatePreview": true });
        session.clone().call("Runtime.evaluate", params, move |r| {
            if let Ok(r) = r {
                content.append(&remote::widget(&session, None, &r["result"], true));
            }
        });
    }

    /// `inspectedWindow.eval`: in the page, in one of its frames, or where
    /// the extension's own scripts run in it.
    fn evaluate(self: &Rc<Self>, host: &Rc<Host>, id: Value, p: &Value) {
        let (expression, options) = (p["expression"].clone(), p["options"].clone());
        let Some(url) = options["frameURL"].as_str().filter(|u| !u.is_empty()).map(str::to_string) else {
            let top =
                self.page.contexts.borrow().iter().find(|c| c.session.is_none() && c.main).map(|c| c.frame.clone());
            return self.evaluate_in(host, id, expression, &options, top);
        };
        let (weak, host) = (self.me.clone(), Rc::downgrade(host));
        self.page.session.call("Page.getFrameTree", json!({}), move |r| {
            let (Some(e), Some(host)) = (weak.upgrade(), host.upgrade()) else { return };
            let frame = frame_at(&r.unwrap_or_default()["frameTree"], &url);
            let other = || e.page.frames().iter().find(|f| !f.worker && *f.url.borrow() == url).map(|f| f.id.clone());
            match frame.or_else(other) {
                Some(frame) => e.evaluate_in(&host, id, expression, &options, Some(frame)),
                None => host.answer(&id, json!([null, failure("E_NOTFOUND", "There is no such frame")])),
            }
        });
    }

    fn evaluate_in(&self, host: &Rc<Host>, id: Value, expression: Value, options: &Value, frame: Option<String>) {
        let own = format!("chrome-extension://{}", host.id);
        let origin = match options["scriptExecutionContext"].as_str().or(options["contextSecurityOrigin"].as_str()) {
            _ if options["useContentScriptContext"] == true => Some(own),
            origin => origin.map(str::to_string),
        };
        let context = {
            let contexts = self.page.contexts.borrow();
            let there = |c: &&super::page::Context| Some(&c.frame) == frame.as_ref();
            contexts
                .iter()
                .filter(there)
                .find(|c| match &origin {
                    Some(origin) => c.origin == *origin,
                    None => c.main,
                })
                .cloned()
        };
        if context.is_none() && origin.is_some() {
            return host.answer(&id, json!([null, failure("E_NOTFOUND", "Nothing of that kind runs in the page")]));
        }
        let mut params = json!({
            "expression": expression, "includeCommandLineAPI": true, "returnByValue": true, "silent": false,
        });
        let session = context.as_ref().and_then(|c| self.page.of(c.session.as_deref()));
        if let Some(c) = &context {
            params["uniqueContextId"] = c.unique.as_str().into();
        }
        let weak = Rc::downgrade(host);
        session.unwrap_or_else(|| self.page.session.clone()).call("Runtime.evaluate", params, move |r| {
            let Some(host) = weak.upgrade() else { return };
            let args = match r {
                Err(e) => json!([null, failure("E_PROTOCOLERROR", &e)]),
                Ok(r) => match r.get("exceptionDetails") {
                    Some(details) => {
                        let thrown = &details["exception"];
                        let value = thrown.get("description").or(thrown.get("value")).unwrap_or(&details["text"]);
                        json!([null, { "isException": true, "value": value }])
                    }
                    None => json!([r["result"]["value"]]),
                },
            };
            host.answer(&id, args);
        });
    }
}

/// Answers with a text, or with data and how it is written.
fn content(host: &Weak<Host>, id: &Value, r: Result<Value, String>, key: &str) {
    let Some(host) = host.upgrade() else { return };
    let r = r.unwrap_or_default();
    let encoding = if r["base64Encoded"] == true { "base64" } else { "" };
    host.answer(id, json!([r[key], encoding]));
}

/// Empties a pane; the extension's view stays for the others.
fn clear(slot: &Slot, view: &WebView) {
    let mut child = slot.buttons.next_sibling();
    while let Some(c) = child {
        child = c.next_sibling();
        if c != *view.upcast_ref::<gtk::Widget>() || !slot.has_page.get() {
            slot.root.remove(&c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_extensions_look_into() {
        for url in ["https://a.example/", "http://localhost:3000/x", "file:///tmp/a.html", "about:blank", ""] {
            assert!(may_inspect(url), "{url}");
        }
        for url in [
            "chrome://settings/",
            "chrome-extension://abc/popup.html",
            "https://chromewebstore.google.com/detail/x",
            "devtools://devtools/a",
        ] {
            assert!(!may_inspect(url), "{url}");
        }
    }

    #[test]
    fn frames_and_what_they_loaded() {
        let tree = json!({"frame": {"id": "1", "url": "https://a.example/"},
            "resources": [{"url": "https://a.example/a.js", "type": "Script"}],
            "childFrames": [{"frame": {"id": "2", "url": "https://a.example/in"}}]});
        let mut found = Vec::new();
        resources(&tree, &mut found);
        let types: Vec<&str> = found.iter().map(|r| r["type"].as_str().unwrap()).collect();
        assert_eq!(types, ["document", "script", "document"]);
        assert_eq!(frame_at(&tree, "https://a.example/in").as_deref(), Some("2"));
        assert_eq!(frame_at(&tree, "https://a.example/a.js"), None);
    }
}
