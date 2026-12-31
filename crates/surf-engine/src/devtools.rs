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
type Listener = Rc<dyn Fn(&str, &Value)>;

thread_local! {
    /// Message ids of all sessions (above the ones downloads use).
    static NEXT_ID: Cell<i32> = const { Cell::new(0x10_0000) };
    /// How many answers and events are being told about.
    static TELLING: Cell<u32> = const { Cell::new(0) };
    /// Chromium's own DevTools windows.
    static WINDOWS: RefCell<Vec<Browser>> = const { RefCell::new(Vec::new()) };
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
}

/// A DevTools protocol session with one page.
#[derive(Clone)]
pub struct DevTools(Rc<Inner>);

/// Stops a listener when dropped… or not: call [`DevTools::disconnect`].
pub type ListenerId = u64;

impl DevTools {
    /// A session with no page behind it, where every call fails: for tests.
    #[doc(hidden)]
    pub fn without_page() -> Self {
        Self(Rc::new(Inner {
            host: None,
            pending: RefCell::default(),
            waiting: RefCell::default(),
            listeners: RefCell::default(),
            next_listener: Cell::new(1),
            registration: RefCell::default(),
        }))
    }

    fn new(host: BrowserHost) -> Option<Self> {
        let inner = Rc::new(Inner {
            host: Some(host.clone()),
            pending: RefCell::default(),
            waiting: RefCell::default(),
            listeners: RefCell::default(),
            next_listener: Cell::new(1),
            registration: RefCell::default(),
        });
        let mut observer = Observer::new(Rc::downgrade(&inner).into());
        let registration = host.add_dev_tools_message_observer(Some(&mut observer))?;
        *inner.registration.borrow_mut() = Some(registration);
        Some(Self(inner))
    }

    /// Calls `method`; `reply` gets its result, or the error's message.
    pub fn call(&self, method: &str, params: Value, reply: impl FnOnce(Result<Value, String>) + 'static) {
        self.call_in(None, method, params, reply);
    }

    /// [`DevTools::call`] in the session of a frame of another site (see
    /// `Target.attachedToTarget`).
    fn call_in(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
        reply: impl FnOnce(Result<Value, String>) + 'static,
    ) {
        let id = NEXT_ID.with(|n| {
            let id = n.get();
            n.set(if id >= i32::MAX - 1 { 0x10_0000 } else { id + 1 });
            id
        });
        self.0.pending.borrow_mut().insert(id, Box::new(reply));
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let Some(session) = session {
            message["sessionId"] = session.into();
        }
        let message = message.to_string();
        let first = self.0.waiting.borrow().is_empty();
        if first && TELLING.get() == 0 {
            return self.0.post(id, &message);
        }
        self.0.waiting.borrow_mut().push_back((id, message));
        if first {
            let weak = Rc::downgrade(&self.0);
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

    /// Hears every event of the session: (method, params).
    pub fn connect_event(&self, f: impl Fn(&str, &Value) + 'static) -> ListenerId {
        let id = self.0.next_listener.get();
        self.0.next_listener.set(id + 1);
        self.0.listeners.borrow_mut().push((id, Rc::new(f)));
        id
    }

    fn downgrade(&self) -> WeakInner {
        Rc::downgrade(&self.0).into()
    }

    pub fn disconnect(&self, id: ListenerId) {
        self.0.listeners.borrow_mut().retain(|(i, _)| *i != id);
    }
}

impl Inner {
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
        self.0.upgrade().map(DevTools)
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
        fn on_dev_tools_method_result(
            &self,
            _browser: Option<&mut Browser>,
            message_id: ::std::os::raw::c_int,
            success: ::std::os::raw::c_int,
            result: Option<&[u8]>,
        ) {
            let Some(inner) = self.inner.0.upgrade() else { return };
            // other sessions' and the downloads' ids come here too
            let Some(reply) = inner.pending.borrow_mut().remove(&message_id) else { return };
            let _telling = Telling::new();
            let value = result.and_then(|r| serde_json::from_slice::<Value>(r).ok()).unwrap_or(Value::Null);
            if success != 0 {
                reply(Ok(value));
            } else {
                let message = value.get("message").and_then(Value::as_str).unwrap_or("failed").to_string();
                reply(Err(message));
            }
        }

        fn on_dev_tools_event(&self, _browser: Option<&mut Browser>, method: Option<&CefString>, params: Option<&[u8]>) {
            let Some(inner) = self.inner.0.upgrade() else { return };
            let _telling = Telling::new();
            let method = method.map(|m| m.to_string()).unwrap_or_default();
            let params = params.and_then(|p| serde_json::from_slice::<Value>(p).ok()).unwrap_or(Value::Null);
            // out of the borrow: a listener may add or remove listeners
            let listeners: Vec<Listener> = inner.listeners.borrow().iter().map(|(_, l)| l.clone()).collect();
            for l in listeners {
                l(&method, &params);
            }
        }

        fn on_dev_tools_agent_detached(&self, _browser: Option<&mut Browser>) {
            let Some(inner) = self.inner.0.upgrade() else { return };
            let listeners: Vec<Listener> = inner.listeners.borrow().iter().map(|(_, l)| l.clone()).collect();
            for l in listeners {
                l("SurfDevTools.detached", &Value::Null);
            }
        }
    }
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
                session.call_in(Some(id), "Runtime.evaluate", c.clone(), |_| {});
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
        let attach = |on: bool| json!({"autoAttach": on, "waitForDebuggerOnStart": false, "flatten": true});
        session.send("Target.setAutoAttach", attach(false));
        session.send("Target.setAutoAttach", attach(true));
        // (they are answered well before; the session is there until then)
        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || {
            run();
            session.send("Target.setAutoAttach", attach(false));
        });
    }

    /// A DevTools protocol session with the page, once its browser exists.
    pub fn devtools(&self) -> Option<DevTools> {
        DevTools::new(self.host()?)
    }

    /// Chromium's own DevTools for the page, in a window of their own: the
    /// only place for the panels extensions add.
    pub fn show_chromium_devtools(&self) {
        let Some(host) = self.host() else { return };
        let info = WindowInfo { runtime_style: RuntimeStyle::CHROME, ..Default::default() };
        let mut client = WindowClient::new(WindowLife::new());
        host.show_dev_tools(Some(&info), Some(&mut client), Some(&BrowserSettings::default()), None);
    }
}

wrap_client! {
    struct WindowClient {
        life: LifeSpanHandler,
    }

    impl Client {
        fn life_span_handler(&self) -> Option<LifeSpanHandler> { Some(self.life.clone()) }
    }
}

wrap_life_span_handler! {
    struct WindowLife {}

    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser {
                WINDOWS.with_borrow_mut(|w| w.push(browser.clone()));
            }
        }

        fn on_before_close(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser {
                let id = browser.identifier();
                WINDOWS.with_borrow_mut(|w| w.retain(|b| b.identifier() != id));
            }
        }
    }
}

/// Before CEF shuts down: Chromium's DevTools windows still open close (CEF
/// crashes with a browser left).
pub(crate) fn shutdown() {
    let open = WINDOWS.with_borrow(Clone::clone);
    for host in open.iter().filter_map(|b| b.host()) {
        host.close_browser(1);
    }
    drop(open);
    let context = gtk::glib::MainContext::default();
    let start = std::time::Instant::now();
    while WINDOWS.with_borrow(|w| !w.is_empty()) && start.elapsed() < std::time::Duration::from_secs(5) {
        context.iteration(false);
        std::thread::sleep(std::time::Duration::from_millis(2));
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
        session.0.post_waiting();
        assert_eq!(*said.borrow(), [(1, true), (2, true), (3, true)]);
        let telling = Telling::new();
        call(&session, 4);
        drop(telling);
        drop(session);
        assert_eq!(said.borrow().last(), Some(&(4, true)));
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
