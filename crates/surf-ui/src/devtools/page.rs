//! The page looked at, with the frames of other sites and the workers in it:
//! Chromium runs those apart, each with a session of its own.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use serde_json::{Value, json};
use surf_engine::DevTools;

/// A frame of another site, or a worker.
pub(crate) struct Frame {
    pub session: Rc<DevTools>,
    /// The frame's id (a worker has one of its own).
    pub id: String,
    pub url: RefCell<String>,
    pub worker: bool,
}

/// Where scripts run: a frame, or what an extension runs in it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Context {
    pub session: Option<String>,
    pub id: i64,
    /// What tells it from all others, also those to come.
    pub unique: String,
    pub name: String,
    pub origin: String,
    pub frame: String,
    /// The page's own scripts run there.
    pub main: bool,
}

pub(crate) struct Page {
    pub session: Rc<DevTools>,
    frames: RefCell<Vec<Rc<Frame>>>,
    pub contexts: RefCell<Vec<Context>>,
    /// Nothing is taken from the cache: as asked for in Network, and while
    /// files are changed in Sources.
    pub cache_off: Cell<bool>,
    pub edited: Cell<bool>,
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}

impl Page {
    pub fn new(session: DevTools) -> Rc<Self> {
        Rc::new(Self {
            session: Rc::new(session),
            frames: RefCell::default(),
            contexts: RefCell::default(),
            cache_off: Cell::new(false),
            edited: Cell::new(false),
        })
    }

    /// The session an event is from.
    pub fn of(&self, id: Option<&str>) -> Option<Rc<DevTools>> {
        match id {
            None => Some(self.session.clone()),
            Some(_) => self.frames.borrow().iter().find(|f| f.session.id() == id).map(|f| f.session.clone()),
        }
    }

    /// Tells a session whether it may use the cache.
    pub fn tell_cache(&self, session: &DevTools) {
        let off = self.cache_off.get() || self.edited.get();
        session.send("Network.setCacheDisabled", json!({ "cacheDisabled": off }));
    }

    /// The page's session and all others.
    pub fn all(&self) -> Vec<Rc<DevTools>> {
        let frames = self.frames.borrow();
        std::iter::once(&self.session).chain(frames.iter().map(|f| &f.session)).cloned().collect()
    }

    pub fn frames(&self) -> Vec<Rc<Frame>> {
        self.frames.borrow().clone()
    }

    /// Those that have a document.
    pub fn documents(&self) -> Vec<Rc<DevTools>> {
        let frames = self.frames.borrow();
        std::iter::once(&self.session).chain(frames.iter().filter(|f| !f.worker).map(|f| &f.session)).cloned().collect()
    }

    pub fn send_documents(&self, method: &str, params: Value) {
        self.documents().iter().for_each(|s| s.send(method, params.clone()));
    }

    /// The frame or worker of `Target.attachedToTarget`.
    pub fn attached(&self, p: &Value) -> Option<Rc<Frame>> {
        let info = &p["targetInfo"];
        let worker = match info["type"].as_str()? {
            "iframe" => false,
            "worker" | "shared_worker" | "service_worker" => true,
            _ => return None,
        };
        let session = p["sessionId"].as_str()?;
        if self.of(Some(session)).is_some() {
            return None;
        }
        let frame = Rc::new(Frame {
            session: Rc::new(self.session.child(session)),
            id: text(&info["targetId"]),
            url: RefCell::new(text(&info["url"])),
            worker,
        });
        self.frames.borrow_mut().push(frame.clone());
        Some(frame)
    }

    pub fn detached(&self, session: &str) -> Option<Rc<Frame>> {
        let at = self.frames.borrow().iter().position(|f| f.session.id() == Some(session))?;
        self.contexts.borrow_mut().retain(|c| c.session.as_deref() != Some(session));
        Some(self.frames.borrow_mut().remove(at))
    }

    /// Keeps up with where scripts run. Whether that changed.
    pub fn on_event(&self, from: Option<&str>, method: &str, p: &Value) -> bool {
        let mut contexts = self.contexts.borrow_mut();
        let ours = |c: &Context| c.session.as_deref() == from;
        match method {
            "Runtime.executionContextCreated" => {
                let c = &p["context"];
                let context = Context {
                    session: from.map(str::to_string),
                    id: c["id"].as_i64().unwrap_or(0),
                    unique: text(&c["uniqueId"]),
                    name: text(&c["name"]),
                    origin: text(&c["origin"]),
                    frame: text(&c["auxData"]["frameId"]),
                    main: c["auxData"]["isDefault"].as_bool().unwrap_or(false),
                };
                contexts.retain(|c| c.unique != context.unique || c.unique.is_empty());
                contexts.push(context);
            }
            "Runtime.executionContextDestroyed" => {
                let id = p["executionContextId"].as_i64();
                contexts.retain(|c| !(ours(c) && Some(c.id) == id));
            }
            "Runtime.executionContextsCleared" => contexts.retain(|c| !ours(c)),
            "Page.frameNavigated" => {
                if let Some(frame) = self.frames.borrow().iter().find(|f| p["frame"]["id"] == f.id.as_str()) {
                    *frame.url.borrow_mut() = text(&p["frame"]["url"]);
                }
                return false;
            }
            _ => return false,
        }
        true
    }
}

/// Reads what the protocol gives in parts (`IO.read`), to its end.
pub(crate) fn read_stream(session: Rc<DevTools>, handle: String, done: impl FnOnce(Result<Vec<u8>, String>) + 'static) {
    fn next(session: Rc<DevTools>, handle: String, mut read: Vec<u8>, done: Box<dyn FnOnce(Result<Vec<u8>, String>)>) {
        let s = session.clone();
        session.call("IO.read", json!({ "handle": handle }), move |r| {
            let r = match r {
                Ok(r) => r,
                Err(e) => return done(Err(e)),
            };
            let data = r["data"].as_str().unwrap_or("");
            if r["base64Encoded"] == true {
                read.extend(gtk::glib::base64_decode(data));
            } else {
                read.extend(data.as_bytes());
            }
            if r["eof"] == true {
                s.send("IO.close", json!({ "handle": handle }));
                return done(Ok(read));
            }
            next(s, handle, read, done);
        });
    }
    next(session, handle, Vec::new(), Box::new(done));
}

/// Fetches a file as the page would, with its cookies.
pub(crate) fn fetch(
    session: Rc<DevTools>,
    frame: &str,
    url: &str,
    done: impl FnOnce(Result<Vec<u8>, String>) + 'static,
) {
    if url.starts_with("data:") {
        return done(data_url(url).ok_or("Not readable".into()));
    }
    let mut params = json!({ "url": url, "options": { "disableCache": false, "includeCredentials": true } });
    if !frame.is_empty() {
        params["frameId"] = frame.into();
    }
    let s = session.clone();
    session.call("Network.loadNetworkResource", params, move |r| {
        let resource = match r {
            Ok(r) => r["resource"].clone(),
            Err(e) => return done(Err(e)),
        };
        match resource["stream"].as_str() {
            Some(stream) if resource["success"] == true => read_stream(s, stream.into(), done),
            _ => done(Err(match resource["httpStatusCode"].as_i64() {
                Some(status) => format!("The server answered {status}"),
                None => text(&resource["netErrorName"]),
            })),
        }
    });
}

/// What a `data:` address holds.
fn data_url(url: &str) -> Option<Vec<u8>> {
    let (kind, data) = url.strip_prefix("data:")?.split_once(',')?;
    if kind.ends_with(";base64") {
        return Some(gtk::glib::base64_decode(data));
    }
    gtk::glib::Uri::unescape_bytes(data, None::<&str>).ok().map(|b| b.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_and_where_scripts_run() {
        let page = Page::new(DevTools::without_page());
        let frame = |session: &str, kind: &str| json!({"sessionId": session, "targetInfo": {"targetId": format!("t{session}"), "type": kind, "url": "u"}});
        assert!(!page.attached(&frame("a", "iframe")).unwrap().worker);
        assert!(page.attached(&frame("a", "iframe")).is_none());
        assert!(page.attached(&frame("b", "worker")).unwrap().worker);
        assert!(page.attached(&frame("c", "tab")).is_none());
        assert_eq!((page.all().len(), page.documents().len()), (3, 2));
        assert_eq!(page.of(Some("b")).unwrap().id(), Some("b"));
        assert!(page.of(Some("c")).is_none());
        let context =
            |id: i64| json!({"context": {"id": id, "uniqueId": format!("u{id}"), "auxData": {"isDefault": true}}});
        assert!(page.on_event(None, "Runtime.executionContextCreated", &context(1)));
        assert!(page.on_event(Some("a"), "Runtime.executionContextCreated", &context(2)));
        assert!(page.on_event(Some("a"), "Runtime.executionContextCreated", &context(3)));
        page.on_event(Some("a"), "Runtime.executionContextDestroyed", &json!({"executionContextId": 3}));
        page.on_event(Some("a"), "Page.frameNavigated", &json!({"frame": {"id": "ta", "url": "new"}}));
        assert_eq!(*page.frames()[0].url.borrow(), "new");
        assert_eq!(page.contexts.borrow().iter().map(|c| c.id).collect::<Vec<_>>(), [1, 2]);
        assert!(page.detached("a").is_some() && page.detached("a").is_none());
        page.on_event(None, "Runtime.executionContextsCleared", &json!({}));
        assert!(page.contexts.borrow().is_empty());
        assert!(!page.on_event(None, "Runtime.consoleAPICalled", &json!({})));
    }

    #[test]
    fn data_in_an_address() {
        assert_eq!(data_url("data:application/json;base64,e30=").unwrap(), b"{}");
        assert_eq!(data_url("data:,a%20b").unwrap(), b"a b");
        assert!(data_url("https://a.example/").is_none());
    }
}
