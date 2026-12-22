//! The Chrome Web Store's install and remove buttons.
//!
//! The store page talks to Chromium's installer (`chrome.webstorePrivate`,
//! `chrome.management.uninstall`), which shows Chrome's own dialogs; a
//! windowless browser has no window for them and Chromium crashes. On the
//! store's pages a small script (below) puts SurfBrowser in between: the
//! calls become `surf-store` messages to the browser process, the app asks
//! the user and installs (see [`set_store_handler`]), and the answer goes
//! back to the page's promise.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use cef::*;

use crate::webview::WebView;

const STORE_ORIGIN: &str = "https://chromewebstore.google.com/";
const ASK: &str = "surf-store";
const REPLY: &str = "surf-store-reply";

/// What the store page asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreRequest {
    /// "Add to Chrome": `name` and `icon_url` as the store shows them.
    Install { id: String, name: String, icon_url: String },
    /// "Remove from Chrome".
    Uninstall { id: String },
}

/// Answers a [`StoreRequest`]; dropping it without answering counts as a
/// cancel.
pub struct StoreReply {
    frame: Option<Frame>,
    rid: i32,
}

impl StoreReply {
    /// `true`: done (installed or removed); `false`: the user said no or it failed.
    pub fn finish(mut self, done: bool) {
        self.send(done);
    }

    fn send(&mut self, done: bool) {
        let Some(frame) = self.frame.take() else { return };
        let Some(mut message) = process_message_create(Some(&REPLY.into())) else { return };
        if let Some(args) = message.argument_list() {
            args.set_int(0, self.rid);
            args.set_string(1, Some(&(if done { "" } else { "user_cancelled" }).into()));
        }
        frame.send_process_message(ProcessId::RENDERER, Some(&mut message));
    }
}

impl Drop for StoreReply {
    fn drop(&mut self) {
        self.send(false);
    }
}

type Handler = Rc<dyn Fn(&WebView, StoreRequest, StoreReply)>;

thread_local! {
    static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
}

/// Who handles the store's buttons. Without a handler every request is
/// answered "cancelled".
pub fn set_store_handler(f: impl Fn(&WebView, StoreRequest, StoreReply) + 'static) {
    HANDLER.with_borrow_mut(|h| *h = Some(Rc::new(f)));
}

/// Browser process: a request from a store page. True when it was one.
pub(crate) fn on_browser_message(view: Option<WebView>, frame: Option<&mut Frame>, message: &ProcessMessage) -> bool {
    if CefString::from(&message.name()).to_string() != ASK {
        return false;
    }
    let (Some(args), Some(frame)) = (message.argument_list(), frame) else { return true };
    // only the store itself may ask
    let url = CefString::from(&frame.url()).to_string();
    if !url.starts_with(STORE_ORIGIN) || frame.is_main() != 1 {
        log::warn!("store request from {url} ignored");
        return true;
    }
    let s = |i| CefString::from(&args.string(i)).to_string();
    let rid = args.int(1);
    let id = s(2);
    let request = match s(0).as_str() {
        "install" => StoreRequest::Install { id, name: s(3), icon_url: s(4) },
        "uninstall" => StoreRequest::Uninstall { id },
        _ => return true,
    };
    let reply = StoreReply { frame: Some(frame.clone()), rid };
    let handler = HANDLER.with_borrow(|h| h.clone());
    match (handler, view) {
        (Some(handler), Some(view)) => handler(&view, request, reply),
        _ => reply.finish(false),
    }
    true
}

// ---- renderer process ------------------------------------------------------

/// Wraps the store's installer APIs; returns the function that settles a
/// request's promise: `done(rid, result)`.
const SHIM_JS: &str = r#"(function (send) {
  const pending = new Map();
  let next = 1;
  const ask = (kind, id, name, icon) => new Promise((resolve, reject) => {
    const rid = next++;
    pending.set(rid, { resolve, reject });
    send(kind, rid, String(id || ''), String(name || ''), String(icon || ''));
  });
  const callbackOr = (promise, cb) => {
    if (typeof cb !== 'function') return promise;
    promise.then(r => cb(r), () => cb('user_cancelled'));
  };
  const wrap = (object, overrides) => new Proxy(object, {
    get(target, key) {
      if (key in overrides) return overrides[key];
      const value = Reflect.get(target, key);
      return typeof value === 'function' ? value.bind(target) : value;
    },
  });
  // (what is wrapped: not twice)
  const ours = new WeakSet();
  const install = () => {
    const c = window.chrome;
    if (!c) return;
    if (c.webstorePrivate && !ours.has(c.webstorePrivate)) {
      const store = wrap(c.webstorePrivate, {
        beginInstallWithManifest3: (details, cb) =>
          callbackOr(ask('install', details && details.id, details && details.localizedName, details && details.iconUrl).then(() => ''), cb),
        completeInstall: (id, cb) => callbackOr(Promise.resolve(), cb),
      });
      ours.add(store);
      Object.defineProperty(c, 'webstorePrivate', { value: store, configurable: true });
    }
    if (c.management && !ours.has(c.management)) {
      const management = wrap(c.management, {
        uninstall: (id, options, cb) => callbackOr(ask('uninstall', id), typeof options === 'function' ? options : cb),
      });
      ours.add(management);
      Object.defineProperty(c, 'management', { value: management, configurable: true });
    }
  };
  install();
  // the extension bindings may arrive after this script, and Chromium makes
  // them anew when an extension starts or stops: before the page gets a click
  document.addEventListener('DOMContentLoaded', install, { once: true });
  for (const type of ['click', 'keydown']) window.addEventListener(type, install, true);
  return (rid, result) => {
    const p = pending.get(rid);
    pending.delete(rid);
    if (!p) return;
    if (result === '') p.resolve(''); else p.reject(new Error(result === 'user_cancelled' ? 'User cancelled install' : result));
  };
})"#;

thread_local! {
    /// Per store frame: its context and the `done` function.
    static DONE: RefCell<HashMap<String, (V8Context, V8Value)>> = RefCell::new(HashMap::new());
}

/// Renderer: sets the store page up at context creation.
pub(crate) fn on_context_created(frame: &mut Frame, context: &mut V8Context) {
    let url = CefString::from(&frame.url()).to_string();
    if frame.is_main() != 1 || !url.starts_with(STORE_ORIGIN) {
        return;
    }
    let mut handler = StoreSend::new(frame.clone());
    let Some(send) = v8_value_create_function(Some(&"send".into()), Some(&mut handler)) else { return };
    let (mut shim, mut exception) = (None, None);
    context.eval(Some(&SHIM_JS.into()), Some(&"surf-store".into()), 1, Some(&mut shim), Some(&mut exception));
    if let Some(e) = exception {
        log::warn!("surf-store: {}", CefString::from(&e.message()));
        return;
    }
    let Some(done) = shim.and_then(|f| f.execute_function(None, Some(&[Some(send)]))) else { return };
    let key = CefString::from(&frame.identifier()).to_string();
    DONE.with_borrow_mut(|d| d.insert(key, (context.clone(), done)));
}

/// Renderer: the browser's answer. True when the message was one.
pub(crate) fn on_renderer_message(frame: &mut Frame, message: &ProcessMessage) -> bool {
    if CefString::from(&message.name()).to_string() != REPLY {
        return false;
    }
    let Some(args) = message.argument_list() else { return true };
    let key = CefString::from(&frame.identifier()).to_string();
    let Some((context, done)) = DONE.with_borrow(|d| d.get(&key).cloned()) else { return true };
    if context.enter() == 1 {
        let rid = v8_value_create_int(args.int(0));
        let result = CefString::from(&args.string(1)).to_string();
        let result = v8_value_create_string(Some(&result.as_str().into()));
        done.execute_function(None, Some(&[rid, result]));
        context.exit();
    }
    true
}

wrap_v8_handler! {
    struct StoreSend {
        frame: Frame,
    }

    impl V8Handler {
        fn execute(
            &self,
            _name: Option<&CefString>,
            _object: Option<&mut V8Value>,
            arguments: Option<&[Option<V8Value>]>,
            _retval: Option<&mut Option<V8Value>>,
            _exception: Option<&mut CefString>,
        ) -> ::std::os::raw::c_int {
            let Some(args) = arguments else { return 0 };
            let text = |i: usize| {
                args.get(i).and_then(Option::as_ref).map(|v| CefString::from(&v.string_value()).to_string()).unwrap_or_default()
            };
            let rid = args.get(1).and_then(Option::as_ref).map_or(0, |v| v.int_value());
            let Some(mut message) = process_message_create(Some(&ASK.into())) else { return 0 };
            if let Some(out) = message.argument_list() {
                out.set_string(0, Some(&text(0).as_str().into()));
                out.set_int(1, rid);
                for i in 2..5 {
                    out.set_string(i, Some(&text(i).as_str().into()));
                }
            }
            self.frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
            1
        }
    }
}
