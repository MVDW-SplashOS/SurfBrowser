//! Tabs that come back (after a restart, a crash, Ctrl+Shift+T) are quiet:
//! what plays by itself in them waits until the user clicks or types there.
//!
//! Chromium's own rule is not enough: it lets sites play that the user often
//! listens to, and pages without sound. And where it refuses, it says so
//! (NotAllowedError): many players then mute themselves and play on, and
//! stay mute when the user presses their play button. Here `play()` ends as
//! if the page had paused right after it (AbortError), which players take
//! for what it is: a paused video.
//!
//! Only for the page that came back, not for where the user goes from it.
//! The browser process says with the browser's creation that it is quiet,
//! and tells its frames of the first click or key (a frame in the page only
//! learns of clicks in itself: `navigator.userActivation`).

use std::cell::RefCell;
use std::collections::HashSet;

use cef::*;

const KEY: &str = "surf-quiet";
const AWAKE: &str = "surf-quiet-over";

// ---- browser process -------------------------------------------------------

pub(crate) fn add_extra_info(info: &mut Option<DictionaryValue>, quiet: bool) {
    if !quiet {
        return;
    }
    if info.is_none() {
        *info = dictionary_value_create();
    }
    if let Some(dict) = info {
        dict.set_bool(Some(&KEY.into()), 1);
    }
}

/// The user clicked or typed in the page: it may play.
pub(crate) fn end(browser: &Browser) {
    let mut frames = CefStringList::new();
    browser.frame_identifiers(Some(&mut frames));
    for id in crate::media::string_list(&mut frames) {
        if let Some(frame) = browser.frame_by_identifier(Some(&id.as_str().into())) {
            let mut message = process_message_create(Some(&AWAKE.into()));
            frame.send_process_message(ProcessId::RENDERER, message.as_mut());
        }
    }
}

// ---- renderer process ------------------------------------------------------

thread_local! {
    static QUIET: RefCell<HashSet<i32>> = RefCell::new(HashSet::new());
}

pub(crate) fn on_browser_created(browser: Option<&Browser>, info: &DictionaryValue) {
    if let Some(browser) = browser.filter(|_| info.bool(Some(&KEY.into())) == 1) {
        QUIET.with_borrow_mut(|q| q.insert(browser.identifier()));
    }
}

pub(crate) fn on_renderer_message(browser: Option<&Browser>, message: &ProcessMessage) -> bool {
    if CefString::from(&message.name()).to_string() != AWAKE {
        return false;
    }
    if let Some(browser) = browser {
        QUIET.with_borrow_mut(|q| q.remove(&browser.identifier()));
    }
    true
}

/// `history.length` is 1 only for the page the tab came back with (another
/// process, for another site, is told again that the tab is quiet).
/// "loadedmetadata" comes before an `autoplay` element would start, and
/// pausing it then keeps it from starting.
const QUIET_JS: &str = r#"(function (quiet) {
  if (history.length > 1) return;
  let over = false;
  const held = () => {
    if (!over) {
      over = !quiet() || navigator.userActivation?.hasBeenActive
        || performance.getEntriesByType('navigation')[0]?.type === 'reload';
    }
    return !over;
  };
  const { play, pause } = HTMLMediaElement.prototype;
  HTMLMediaElement.prototype.play = function () {
    if (!(this instanceof HTMLMediaElement) || !held()) return play.apply(this, arguments);
    pause.call(this);
    return Promise.reject(new DOMException('The play() request was interrupted by a call to pause().', 'AbortError'));
  };
  const stop = e => { if (e.target instanceof HTMLMediaElement && held()) pause.call(e.target); };
  for (const e of ['loadstart', 'loadedmetadata', 'play']) document.addEventListener(e, stop, true);
})"#;

pub(crate) fn on_context_created(browser: Option<&Browser>, context: &mut V8Context) {
    let Some(id) = browser.map(|b| b.identifier()).filter(|id| QUIET.with_borrow(|q| q.contains(id))) else { return };
    let mut handler = IsQuiet::new(id);
    let Some(quiet) = v8_value_create_function(Some(&"quiet".into()), Some(&mut handler)) else { return };
    let (mut watch, mut exception) = (None, None);
    context.eval(Some(&QUIET_JS.into()), Some(&"surf-quiet".into()), 1, Some(&mut watch), Some(&mut exception));
    if let Some(watch) = watch {
        watch.execute_function(None, Some(&[Some(quiet)]));
    }
}

wrap_v8_handler! {
    struct IsQuiet {
        browser: i32,
    }

    impl V8Handler {
        fn execute(
            &self,
            _name: Option<&CefString>,
            _object: Option<&mut V8Value>,
            _arguments: Option<&[Option<V8Value>]>,
            retval: Option<&mut Option<V8Value>>,
            _exception: Option<&mut CefString>,
        ) -> ::std::os::raw::c_int {
            if let Some(retval) = retval {
                *retval = v8_value_create_bool(QUIET.with_borrow(|q| q.contains(&self.browser)) as _);
            }
            1
        }
    }
}
