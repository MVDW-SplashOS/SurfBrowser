//! Favicons and "this tab is playing sound".
//!
//! Favicons: Chromium tells us the page's icon addresses; the first one that
//! downloads becomes the WebView's `favicon`.
//!
//! Sound: CEF only reports audio streams by capturing them (which silences
//! the page), so each frame watches its own media elements instead and tells
//! the browser process when it starts or stops being audible. Web Audio
//! without a media element is not seen.

use cef::*;
use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::webview::WebView;

const AUDIBLE: &str = "surf-audible";

// ---- favicons (browser process) --------------------------------------------

/// The addresses Chromium found for the page's icon, best first.
pub(crate) fn on_favicon_urls(view: &WebView, urls: Vec<String>) {
    let Some(host) = view.cef_host() else { return };
    let page = view.uri();
    // Chromium lists the declared icons; try them in order
    fetch(host, page, urls.into_iter().filter(|u| !u.is_empty()).collect(), view.downgrade());
}

fn fetch(host: BrowserHost, page: String, mut urls: Vec<String>, view: glib::WeakRef<WebView>) {
    if urls.is_empty() {
        return;
    }
    let url = urls.remove(0);
    let mut callback = FaviconDone::new(host.clone(), page, urls, SendWeak(view));
    host.download_image(Some(&url.as_str().into()), 1, 64, 0, Some(&mut callback));
}

/// glib::WeakRef is not Send; the callback runs on the CEF UI thread, which
/// is the GTK main thread (see Runtime), so this never crosses threads.
struct SendWeak(glib::WeakRef<WebView>);
unsafe impl Send for SendWeak {}
unsafe impl Sync for SendWeak {}

impl Clone for SendWeak {
    fn clone(&self) -> Self {
        SendWeak(self.0.clone())
    }
}

wrap_download_image_callback! {
    struct FaviconDone {
        host: BrowserHost,
        page: String,
        rest: Vec<String>,
        view: SendWeak,
    }

    impl DownloadImageCallback {
        fn on_download_image_finished(
            &self,
            _image_url: Option<&CefString>,
            _http_status_code: ::std::os::raw::c_int,
            image: Option<&mut Image>,
        ) {
            let Some(view) = self.view.0.upgrade() else { return };
            // the page changed meanwhile: its own icon is on the way
            if view.uri() != self.page {
                return;
            }
            let texture = image.and_then(|image| {
                let (mut w, mut h) = (0, 0);
                let png = image.as_png(2.0, 1, Some(&mut w), Some(&mut h)).or_else(|| image.as_png(1.0, 1, Some(&mut w), Some(&mut h)))?;
                let mut bytes = vec![0u8; png.size()];
                png.data(Some(&mut bytes), 0);
                gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)).ok()
            });
            match texture {
                Some(t) => view.set_favicon(Some(t)),
                None if self.rest.is_empty() => view.set_favicon(None),
                None => fetch(self.host.clone(), self.page.clone(), self.rest.clone(), self.view.0.clone()),
            }
        }
    }
}

/// Reads a CEF string list without taking it over (CEF owns it).
pub(crate) fn string_list(list: &mut CefStringList) -> Vec<String> {
    let raw: *mut sys::_cef_string_list_t = list.into();
    if raw.is_null() {
        return Vec::new();
    }
    unsafe {
        let count = sys::cef_string_list_size(raw);
        (0..count)
            .filter_map(|i| {
                let mut value = std::mem::zeroed();
                (sys::cef_string_list_value(raw, i, &mut value) > 0).then(|| {
                    let s = CefString::from(std::ptr::from_ref(&value)).to_string();
                    sys::cef_string_utf16_clear(&mut value);
                    s
                })
            })
            .collect()
    }
}

// ---- sound (renderer process) ----------------------------------------------

/// Reports `true`/`false` as the frame's media start or stop being audible.
/// Media elements outside the document (`new Audio()`) are caught by their
/// `play()`.
const WATCH_JS: &str = r#"(function (report) {
  const playing = new Set();
  let last = false, timer = 0;
  // play() alone makes `paused` false, also while the media waits to load (a
  // tab opened in the background): only "playing" says that it plays
  const started = new WeakSet();
  const audible = m => started.has(m) && !m.paused && !m.ended && !m.muted && m.volume > 0;
  const check = () => {
    for (const m of playing) if (m.paused || m.ended) playing.delete(m);
    const now = [...playing].some(audible);
    if (now !== last) { last = now; report(now); }
    // while it plays, look again: a page or an extension may keep an event
    // from us
    if (now && !timer) timer = setInterval(check, 1000);
    if (!now && timer) { clearInterval(timer); timer = 0; }
  };
  const seen = new WeakSet();
  const note = ev => {
    if (ev.type === 'playing') started.add(ev.target);
    else if (ev.type !== 'volumechange') started.delete(ev.target);
    setTimeout(check, 0);
  };
  const watch = m => {
    if (!(m instanceof HTMLMediaElement)) return;
    playing.add(m);
    if (!seen.has(m)) {
      seen.add(m);
      for (const e of ['pause', 'ended', 'volumechange', 'emptied', 'playing']) m.addEventListener(e, note);
    }
    setTimeout(check, 0);
  };
  for (const e of ['play', 'playing', 'volumechange']) document.addEventListener(e, ev => { watch(ev.target); if (ev.type === 'playing') started.add(ev.target); }, true);
  // a page kept for the back button
  addEventListener('pagehide', () => { if (last) { last = false; report(false); } });
  addEventListener('pageshow', () => setTimeout(check, 0));
  const play = HTMLMediaElement.prototype.play;
  HTMLMediaElement.prototype.play = function () { const r = play.apply(this, arguments); watch(this); return r; };
})"#;

/// Renderer: starts watching a new document.
pub(crate) fn on_context_created(frame: &mut Frame, context: &mut V8Context) {
    let url = CefString::from(&frame.url()).to_string();
    if !(url.starts_with("http") || url.starts_with("file:") || url.starts_with("chrome-extension:")) {
        return;
    }
    let mut handler = Report::new(frame.clone());
    let Some(report) = v8_value_create_function(Some(&"report".into()), Some(&mut handler)) else { return };
    let (mut watch, mut exception) = (None, None);
    context.eval(Some(&WATCH_JS.into()), Some(&"surf-media".into()), 1, Some(&mut watch), Some(&mut exception));
    if let Some(watch) = watch {
        watch.execute_function(None, Some(&[Some(report)]));
    }
}

/// Renderer: the document went away (navigation, frame removed).
pub(crate) fn on_context_released(frame: &mut Frame) {
    send(frame, false);
}

fn send(frame: &Frame, audible: bool) {
    let Some(mut message) = process_message_create(Some(&AUDIBLE.into())) else { return };
    if let Some(args) = message.argument_list() {
        args.set_bool(0, audible as _);
    }
    frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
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
            arguments: Option<&[Option<V8Value>]>,
            _retval: Option<&mut Option<V8Value>>,
            _exception: Option<&mut CefString>,
        ) -> ::std::os::raw::c_int {
            let audible = arguments.and_then(|a| a.first()?.as_ref().map(|v| v.bool_value() == 1)).unwrap_or(false);
            send(&self.frame, audible);
            1
        }
    }
}

/// Browser: a frame's report. True when the message was one.
pub(crate) fn on_browser_message(view: Option<WebView>, frame: Option<&Frame>, message: &ProcessMessage) -> bool {
    if CefString::from(&message.name()).to_string() != AUDIBLE {
        return false;
    }
    let (Some(view), Some(frame), Some(args)) = (view, frame, message.argument_list()) else { return true };
    let id = CefString::from(&frame.identifier()).to_string();
    view.set_frame_audible(&id, args.bool(0) == 1);
    true
}
