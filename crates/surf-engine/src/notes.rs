//! A page's notification was pressed and the page asks for the focus: it is
//! to be shown ("show-requested"). Chromium asks a windowless browser's
//! owner nothing then. Only in profile pages ([`WebView::new_in_profile`]):
//! apps, whose window is often closed or shows another page.
//!
//! A page cannot come to the front by itself: only within two seconds of a
//! press on one of its notifications.

use std::cell::RefCell;
use std::collections::HashSet;

use cef::*;

use crate::webview::WebView;

const KEY: &str = "surf-notes";
const PRESSED: &str = "surf-note-pressed";

pub(crate) fn add_extra_info(info: &mut Option<DictionaryValue>, view: &WebView) {
    if view.profile().is_none() {
        return;
    }
    if info.is_none() {
        *info = dictionary_value_create();
    }
    if let Some(dict) = info {
        dict.set_bool(Some(&KEY.into()), 1);
    }
}

/// Browser: the page is to be shown. True when the message was one.
pub(crate) fn on_browser_message(view: Option<WebView>, message: &ProcessMessage) -> bool {
    if CefString::from(&message.name()).to_string() != PRESSED {
        return false;
    }
    if let Some(view) = view.filter(|v| v.profile().is_some()) {
        view.request_show();
    }
    true
}

// ---- renderer process ------------------------------------------------------

thread_local! {
    static WATCHED: RefCell<HashSet<i32>> = RefCell::new(HashSet::new());
}

pub(crate) fn on_browser_created(browser: Option<&Browser>, info: &DictionaryValue) {
    if let Some(browser) = browser.filter(|_| info.bool(Some(&KEY.into())) == 1) {
        WATCHED.with_borrow_mut(|w| w.insert(browser.identifier()));
    }
}

/// (`Notification` is added to the page after its context is made)
const WATCH_JS: &str = r#"(function (report) {
  const start = () => {
    if (done || !window.Notification) return;
    done = true;
    let pressed = -Infinity;
    const { focus } = window;
    window.Notification = new Proxy(window.Notification, {
      construct(target, args, self) {
        const note = Reflect.construct(target, args, self);
        note.addEventListener('click', e => { if (e.isTrusted) pressed = performance.now(); });
        return note;
      },
    });
    window.focus = function () {
      if (performance.now() - pressed < 2000) { pressed = -Infinity; report(); }
      return focus.apply(this, arguments);
    };
  };
  let done = false;
  queueMicrotask(start);
  document.addEventListener('readystatechange', start);
})"#;

pub(crate) fn on_context_created(browser: Option<&Browser>, frame: &Frame, context: &mut V8Context) {
    if !browser.is_some_and(|b| WATCHED.with_borrow(|w| w.contains(&b.identifier())))
        || !CefString::from(&frame.url()).to_string().starts_with("http")
    {
        return;
    }
    let mut handler = Report::new(frame.clone());
    let Some(report) = v8_value_create_function(Some(&"report".into()), Some(&mut handler)) else { return };
    let (mut watch, mut exception) = (None, None);
    context.eval(Some(&WATCH_JS.into()), Some(&"surf-notes".into()), 1, Some(&mut watch), Some(&mut exception));
    if let Some(e) = &exception {
        log::warn!("surf-notes: {}", CefString::from(&e.message()));
    }
    if let Some(watch) = watch {
        watch.execute_function(None, Some(&[Some(report)]));
    }
}

wrap_v8_handler! {
    struct Report {
        frame: Frame,
    }

    impl V8Handler {
        fn execute(
            &self,
            _name: Option<&CefString>,
            _object: Option<&mut V8Value>,
            _arguments: Option<&[Option<V8Value>]>,
            _retval: Option<&mut Option<V8Value>>,
            _exception: Option<&mut CefString>,
        ) -> ::std::os::raw::c_int {
            let mut message = process_message_create(Some(&PRESSED.into()));
            self.frame.send_process_message(ProcessId::BROWSER, message.as_mut());
            1
        }
    }
}
