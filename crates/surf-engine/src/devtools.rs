//! The Chrome DevTools Protocol of a page, for the browser's own DevTools
//! (GTK panels in surf-ui, not Chrome's web front end): a session sends
//! methods (`DOM.getDocument`, `Runtime.evaluate`, …) and hears the page's
//! events (`Runtime.consoleAPICalled`, `Network.requestWillBeSent`, …).
//!
//! It is CEF's own agent (`send_dev_tools_message` and a message observer),
//! on the UI thread; dropping the last handle of a session ends it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use cef::*;
use serde_json::{Value, json};

use crate::webview::WebView;

type Reply = Box<dyn FnOnce(Result<Value, String>)>;
type Listener = Rc<dyn Fn(&str, &Value)>;

thread_local! {
    /// Message ids of all sessions (above the ones downloads use).
    static NEXT_ID: Cell<i32> = const { Cell::new(0x10_0000) };
}

struct Inner {
    host: BrowserHost,
    pending: RefCell<HashMap<i32, Reply>>,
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
    fn new(host: BrowserHost) -> Option<Self> {
        let inner = Rc::new(Inner {
            host,
            pending: RefCell::default(),
            listeners: RefCell::default(),
            next_listener: Cell::new(1),
            registration: RefCell::default(),
        });
        let mut observer = Observer::new(Rc::downgrade(&inner).into());
        let registration = inner.host.add_dev_tools_message_observer(Some(&mut observer))?;
        *inner.registration.borrow_mut() = Some(registration);
        Some(Self(inner))
    }

    /// Calls `method`; `reply` gets its result, or the error's message.
    pub fn call(&self, method: &str, params: Value, reply: impl FnOnce(Result<Value, String>) + 'static) {
        let id = NEXT_ID.with(|n| {
            let id = n.get();
            n.set(if id >= i32::MAX - 1 { 0x10_0000 } else { id + 1 });
            id
        });
        self.0.pending.borrow_mut().insert(id, Box::new(reply));
        let message = json!({ "id": id, "method": method, "params": params }).to_string();
        if self.0.host.send_dev_tools_message(Some(message.as_bytes())) == 0
            && let Some(reply) = self.0.pending.borrow_mut().remove(&id)
        {
            reply(Err("The page is not open".into()));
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

    pub fn disconnect(&self, id: ListenerId) {
        self.0.listeners.borrow_mut().retain(|(i, _)| *i != id);
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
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

impl WebView {
    /// A DevTools protocol session with the page, once its browser exists.
    pub fn devtools(&self) -> Option<DevTools> {
        DevTools::new(self.host()?)
    }

    /// Chromium's own DevTools for the page, in a window of their own: the
    /// only place for the panels extensions add.
    pub fn show_chromium_devtools(&self) {
        let Some(host) = self.host() else { return };
        let info = WindowInfo { runtime_style: RuntimeStyle::CHROME, ..Default::default() };
        host.show_dev_tools(Some(&info), None, Some(&BrowserSettings::default()), None);
    }
}
