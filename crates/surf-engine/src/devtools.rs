//! The Chrome DevTools Protocol of a page, for the browser's own DevTools
//! (GTK panels in surf-ui, not Chrome's web front end): a session sends
//! methods (`DOM.getDocument`, `Runtime.evaluate`, …) and hears the page's
//! events (`Runtime.consoleAPICalled`, `Network.requestWillBeSent`, …).
//!
//! It is CEF's own agent (`send_dev_tools_message` and a message observer),
//! on the UI thread; dropping the last handle of a session ends it.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};

use cef::*;
use serde_json::{Value, json};

use crate::webview::WebView;

type Reply = Box<dyn FnOnce(Result<Value, String>)>;
/// Hears an event: the session of the frame it is from (None: the page's own),
/// its method and parameters.
type Listener = Rc<dyn Fn(Option<&str>, &str, &Value)>;

thread_local! {
    /// Message ids of all sessions (above the ones downloads use).
    static NEXT_ID: Cell<i32> = const { Cell::new(0x10_0000) };
    /// How many answers and events are being told about.
    static TELLING: Cell<u32> = const { Cell::new(0) };
    /// The pages (their browsers) whose other sites' frames someone follows,
    /// once for each who does.
    static FOLLOWED: RefCell<Vec<i32>> = const { RefCell::new(Vec::new()) };
}

/// While an answer or event is told about. Chromium answers some calls at
/// once, and must not have another answer to tell about then.
struct Telling;

impl Telling {
    fn new() -> Self {
        TELLING.set(TELLING.get() + 1);
        Self
    }
}

impl Drop for Telling {
    fn drop(&mut self) {
        TELLING.set(TELLING.get() - 1);
    }
}

struct Inner {
    /// None: no page (tests of the panels).
    host: Option<BrowserHost>,
    pending: RefCell<HashMap<i32, Reply>>,
    /// Calls made meanwhile, in their order.
    waiting: RefCell<VecDeque<(i32, String)>>,
    listeners: RefCell<Vec<(u64, Listener)>>,
    next_listener: Cell<u64>,
    registration: RefCell<Option<Registration>>,
    /// The browser whose frames this session follows.
    followed: Cell<Option<i32>>,
}

/// A DevTools protocol session with one page, or with a frame of another site
/// or a worker in it.
#[derive(Clone)]
pub struct DevTools {
    inner: Rc<Inner>,
    session: Option<Rc<str>>,
}

/// Stops a listener when dropped… or not: call [`DevTools::disconnect`].
pub type ListenerId = u64;

impl DevTools {
    /// A session with no page behind it, where every call fails: for tests.
    #[doc(hidden)]
    pub fn without_page() -> Self {
        Self::of(Rc::new(Inner {
            host: None,
            pending: RefCell::default(),
            waiting: RefCell::default(),
            listeners: RefCell::default(),
            next_listener: Cell::new(1),
            registration: RefCell::default(),
            followed: Cell::new(None),
        }))
    }

    fn of(inner: Rc<Inner>) -> Self {
        Self { inner, session: None }
    }

    /// The session `id` (see `Target.attachedToTarget`) of a frame of another
    /// site or a worker.
    pub fn child(&self, id: &str) -> Self {
        Self { inner: self.inner.clone(), session: Some(id.into()) }
    }

    /// The id of a frame's or worker's session; None for the page's own.
    pub fn id(&self) -> Option<&str> {
        self.session.as_deref()
    }

    /// Asks for the sessions of the page's workers and frames of other sites,
    /// those there are and those that come: `Target.attachedToTarget` tells
    /// of each, which then waits for `Runtime.runIfWaitingForDebugger`.
    pub fn follow_frames(&self) {
        if self.session.is_none()
            && let Some(host) = &self.inner.host
            && let Some(id) = host.browser().map(|b| b.identifier())
            && self.inner.followed.replace(Some(id)).is_none()
        {
            FOLLOWED.with_borrow_mut(|f| f.push(id));
            // (the page's sessions share an agent, which tells once: off first)
            self.send("Target.setAutoAttach", attach(false, false));
        }
        self.send("Target.setAutoAttach", attach(true, true));
    }

    fn new(host: BrowserHost) -> Option<Self> {
        let inner = Rc::new(Inner {
            host: Some(host.clone()),
            pending: RefCell::default(),
            waiting: RefCell::default(),
            listeners: RefCell::default(),
            next_listener: Cell::new(1),
            registration: RefCell::default(),
            followed: Cell::new(None),
        });
        let mut observer = Observer::new(Rc::downgrade(&inner).into());
        let registration = host.add_dev_tools_message_observer(Some(&mut observer))?;
        *inner.registration.borrow_mut() = Some(registration);
        Some(Self::of(inner))
    }

    /// Calls `method`; `reply` gets its result, or the error's message.
    pub fn call(&self, method: &str, params: Value, reply: impl FnOnce(Result<Value, String>) + 'static) {
        let id = NEXT_ID.with(|n| {
            let id = n.get();
            n.set(if id >= i32::MAX - 1 { 0x10_0000 } else { id + 1 });
            id
        });
        self.inner.pending.borrow_mut().insert(id, Box::new(reply));
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let Some(session) = self.id() {
            message["sessionId"] = session.into();
        }
        let message = message.to_string();
        let first = self.inner.waiting.borrow().is_empty();
        if first && TELLING.get() == 0 {
            return self.inner.post(id, &message);
        }
        self.inner.waiting.borrow_mut().push_back((id, message));
        if first {
            let weak = Rc::downgrade(&self.inner);
            gtk::glib::timeout_add_local_once(std::time::Duration::ZERO, move || {
                if let Some(inner) = weak.upgrade() {
                    inner.post_waiting();
                }
            });
        }
    }

    /// Calls `method`, not caring how it went.
    pub fn send(&self, method: &str, params: Value) {
        let name = method.to_string();
        self.call(method, params, move |r| {
            if let Err(e) = r {
                log::debug!("devtools {name}: {e}");
            }
        });
    }

    /// Hears every event of the page's own session: (method, params).
    pub fn connect_event(&self, f: impl Fn(&str, &Value) + 'static) -> ListenerId {
        self.listen(Rc::new(move |session, method, params| {
            if session.is_none() {
                f(method, params);
            }
        }))
    }

    /// Hears every event, also those of the frames and workers followed:
    /// (session id, method, params).
    pub fn connect_any_event(&self, f: impl Fn(Option<&str>, &str, &Value) + 'static) -> ListenerId {
        self.listen(Rc::new(f))
    }

    fn listen(&self, f: Listener) -> ListenerId {
        let id = self.inner.next_listener.get();
        self.inner.next_listener.set(id + 1);
        self.inner.listeners.borrow_mut().push((id, f));
        id
    }

    fn downgrade(&self) -> WeakInner {
        Rc::downgrade(&self.inner).into()
    }

    pub fn disconnect(&self, id: ListenerId) {
        self.inner.listeners.borrow_mut().retain(|(i, _)| *i != id);
    }
}

impl Inner {
    fn tell(&self, session: Option<&str>, method: &str, params: &Value) {
        // out of the borrow: a listener may add or remove listeners
        let listeners: Vec<Listener> = self.listeners.borrow().iter().map(|(_, l)| l.clone()).collect();
        for l in listeners {
            l(session, method, params);
        }
    }

    /// What a call was answered.
    fn answer(&self, id: i32, answer: Result<Value, Value>) {
        // other sessions' and the downloads' ids come here too
        let Some(reply) = self.pending.borrow_mut().remove(&id) else { return };
        let _telling = Telling::new();
        reply(answer.map_err(|e| e.get("message").and_then(Value::as_str).unwrap_or("failed").to_string()));
    }

    fn post(&self, id: i32, message: &str) {
        if self.host.as_ref().map_or(0, |h| h.send_dev_tools_message(Some(message.as_bytes()))) == 0 {
            // (out of the borrow: the reply may call something else)
            let reply = self.pending.borrow_mut().remove(&id);
            if let Some(reply) = reply {
                reply(Err("The page is not open".into()));
            }
        }
    }

    fn post_waiting(&self) {
        // (one at a time: what is called meanwhile comes after the others)
        loop {
            let next = self.waiting.borrow().front().cloned();
            let Some((id, message)) = next else { break };
            self.post(id, &message);
            self.waiting.borrow_mut().pop_front();
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        // (what turns things off again is often the last)
        self.post_waiting();
        if let Some(id) = self.followed.take() {
            let left = FOLLOWED.with_borrow_mut(|f| {
                if let Some(at) = f.iter().position(|b| *b == id) {
                    f.swap_remove(at);
                }
                f.contains(&id)
            });
            if !left {
                let off = json!({ "id": 1, "method": "Target.setAutoAttach", "params": attach(false, false) });
                self.post(1, &off.to_string());
            }
        }
        // the observer goes with its registration
        self.registration.borrow_mut().take();
        for (_, reply) in self.pending.borrow_mut().drain() {
            reply(Err("closed".into()));
        }
    }
}

/// A weak handle the observer can hold (CEF wrappers need `Clone`).
#[derive(Clone)]
struct WeakInner(Weak<Inner>);

impl WeakInner {
    fn upgrade(&self) -> Option<DevTools> {
        self.0.upgrade().map(DevTools::of)
    }
}

impl From<Weak<Inner>> for WeakInner {
    fn from(w: Weak<Inner>) -> Self {
        Self(w)
    }
}

wrap_dev_tools_message_observer! {
    struct Observer {
        inner: WeakInner,
    }

    impl DevToolsMessageObserver {
        /// What frames of other sites and workers say: CEF does not tell the
        /// two below whose it is.
        fn on_dev_tools_message(
            &self,
            _browser: Option<&mut Browser>,
            message: Option<&[u8]>,
        ) -> ::std::os::raw::c_int {
            let Some(message) = message.filter(|m| has_session(m)) else { return 0 };
            let Some(inner) = self.inner.0.upgrade() else { return 0 };
            let Ok(mut message) = serde_json::from_slice::<Value>(message) else { return 0 };
            let Some(session) = message["sessionId"].as_str().map(str::to_string) else { return 0 };
            if let Some(id) = message["id"].as_i64() {
                let answer = match message.get_mut("error") {
                    Some(error) => Err(error.take()),
                    None => Ok(message["result"].take()),
                };
                inner.answer(id as i32, answer);
            } else if let Some(method) = message["method"].as_str() {
                let _telling = Telling::new();
                inner.tell(Some(&session), method, message.get("params").unwrap_or(&Value::Null));
            }
            1
        }

        fn on_dev_tools_method_result(
            &self,
            _browser: Option<&mut Browser>,
            message_id: ::std::os::raw::c_int,
            success: ::std::os::raw::c_int,
            result: Option<&[u8]>,
        ) {
            let Some(inner) = self.inner.0.upgrade() else { return };
            if !inner.pending.borrow().contains_key(&message_id) {
                return;
            }
            let value = result.and_then(|r| serde_json::from_slice::<Value>(r).ok()).unwrap_or(Value::Null);
            inner.answer(message_id, if success != 0 { Ok(value) } else { Err(value) });
        }

        fn on_dev_tools_event(&self, _browser: Option<&mut Browser>, method: Option<&CefString>, params: Option<&[u8]>) {
            let Some(inner) = self.inner.0.upgrade() else { return };
            let _telling = Telling::new();
            let method = method.map(|m| m.to_string()).unwrap_or_default();
            let params = params.and_then(|p| serde_json::from_slice::<Value>(p).ok()).unwrap_or(Value::Null);
            inner.tell(None, &method, &params);
        }

        fn on_dev_tools_agent_detached(&self, _browser: Option<&mut Browser>) {
            let Some(inner) = self.inner.0.upgrade() else { return };
            inner.tell(None, "SurfDevTools.detached", &Value::Null);
        }
    }
}

/// What `Target.setAutoAttach` takes. `wait`: what comes does nothing until
/// `Runtime.runIfWaitingForDebugger`.
fn attach(on: bool, wait: bool) -> Value {
    json!({ "autoAttach": on, "waitForDebuggerOnStart": wait, "flatten": true })
}

/// Whether a message is of a frame's or worker's session: Chromium says so at
/// its end. (Not read before that is known: most are of the page.)
fn has_session(message: &[u8]) -> bool {
    let end = &message[message.len().saturating_sub(80)..];
    end.windows(12).any(|w| w == b"\"sessionId\":")
}

/// The frames at `url` in the answer of `Page.getFrameTree` (those of other
/// sites are not in it).
fn frames_at(tree: &Value, url: &str, found: &mut Vec<String>) {
    let frame = &tree["frame"];
    if frame["url"] == url
        && let Some(id) = frame["id"].as_str()
    {
        found.push(id.into());
    }
    for child in tree["childFrames"].as_array().into_iter().flatten() {
        frames_at(child, url, found);
    }
}

impl WebView {
    /// Runs `script` in `frame` as if the user had just clicked there, which
    /// some things a page does need. (A click in the main frame counts for
    /// the frames of its own site only.)
    pub(crate) fn run_as_clicked(&self, frame: cef::Frame, script: String) {
        let url = CefString::from(&frame.url()).to_string();
        let run = move || frame.execute_java_script(Some(&script.as_str().into()), Some(&"".into()), 0);
        let Some(session) = self.devtools() else { return run() };
        // a script that does nothing, with the user's click: in the frames of
        // the page's own process, and in the sessions of the others
        let click = json!({"expression": "0", "userGesture": true});
        let (weak, u, c) = (session.downgrade(), url.clone(), click.clone());
        session.connect_event(move |method, params| {
            if method == "Target.attachedToTarget"
                && params["targetInfo"]["url"] == u.as_str()
                && let (Some(session), Some(id)) = (weak.upgrade(), params["sessionId"].as_str())
            {
                session.child(id).send("Runtime.evaluate", c.clone());
            }
        });
        let s = session.clone();
        session.call("Page.getFrameTree", json!({}), move |r| {
            let mut frames = Vec::new();
            frames_at(&r.unwrap_or_default()["frameTree"], &url, &mut frames);
            for id in frames {
                let (s2, mut click) = (s.clone(), click.clone());
                s.call("Page.createIsolatedWorld", json!({"frameId": id, "worldName": "surf"}), move |r| {
                    click["contextId"] = r.unwrap_or_default()["executionContextId"].clone();
                    s2.send("Runtime.evaluate", click);
                });
            }
        });
        // the page's sessions share an agent, which tells once: off first
        session.send("Target.setAutoAttach", attach(false, false));
        session.send("Target.setAutoAttach", attach(true, false));
        // (they are answered well before; the session is there until then)
        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || {
            run();
            // (the developer tools go on following them)
            let id = session.inner.host.as_ref().and_then(|h| h.browser()).map(|b| b.identifier());
            if id.is_none_or(|id| !FOLLOWED.with_borrow(|f| f.contains(&id))) {
                session.send("Target.setAutoAttach", attach(false, false));
            }
        });
    }

    /// A DevTools protocol session with the page, once its browser exists.
    pub fn devtools(&self) -> Option<DevTools> {
        DevTools::new(self.host()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_while_told_about_another() {
        let session = DevTools::without_page();
        let said = Rc::new(RefCell::new(Vec::new()));
        let call = |session: &DevTools, n: u32| {
            let said = said.clone();
            session.call("Page.enable", json!({}), move |r| said.borrow_mut().push((n, r.is_err())));
        };
        call(&session, 1);
        assert_eq!(*said.borrow(), [(1, true)]);
        let telling = Telling::new();
        call(&session, 2);
        drop(telling);
        // (after the one that waits)
        call(&session, 3);
        assert_eq!(said.borrow().len(), 1);
        session.inner.post_waiting();
        assert_eq!(*said.borrow(), [(1, true), (2, true), (3, true)]);
        let telling = Telling::new();
        call(&session, 4);
        drop(telling);
        drop(session);
        assert_eq!(said.borrow().last(), Some(&(4, true)));
    }

    #[test]
    fn whose_it_is() {
        assert!(has_session(
            br#"{"method":"DOM.documentUpdated","params":{},"sessionId":"0123456789ABCDEF0123456789ABCDEF"}"#
        ));
        assert!(!has_session(br#"{"id":1,"result":{}}"#));
        assert!(!has_session(b""));
        let session = DevTools::without_page();
        let heard = Rc::new(RefCell::new(Vec::new()));
        let h = heard.clone();
        session.connect_event(move |method, _| h.borrow_mut().push(method.to_string()));
        let h = heard.clone();
        session.connect_any_event(move |from, method, _| h.borrow_mut().push(format!("{from:?} {method}")));
        session.inner.tell(Some("a"), "one", &Value::Null);
        session.inner.tell(None, "two", &Value::Null);
        assert_eq!(*heard.borrow(), ["Some(\"a\") one", "two", "None two"]);
        assert_eq!((session.child("a").id(), session.id()), (Some("a"), None));
    }

    #[test]
    fn frames() {
        let url = "https://a.example/video";
        let tree = json!({"frame": {"id": "1", "url": "https://a.example/"}, "childFrames": [
            {"frame": {"id": "2", "url": url}, "childFrames": [{"frame": {"id": "3", "url": url}}]},
            {"frame": {"id": "4", "url": "https://a.example/other"}},
        ]});
        let mut found = Vec::new();
        frames_at(&tree, url, &mut found);
        assert_eq!(found, ["2", "3"]);
        frames_at(&Value::Null, url, &mut found);
        assert_eq!(found.len(), 2);
    }
}
