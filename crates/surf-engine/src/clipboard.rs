//! The desktop's clipboard and Chromium's.
//!
//! Wayland lets only the window with the keyboard touch the clipboard, and a
//! windowless browser has none: what a page copied (a "Copy" button,
//! `navigator.clipboard.writeText`, YouTube's "Copy video URL") went nowhere.
//! With SplashOS's CEF Chromium keeps a clipboard of its own, in memory, and
//! this passes it on: what pages copy to GTK's clipboard ("clipboard"), what
//! other apps copy to Chromium's ("clipboard_set"), as text, HTML, a PNG and
//! files. Copy, cut and paste are then the page's own, with their events.
//!
//! What is on the clipboard is read on a thread of its own ([`drain`]): the
//! compositor may be the one writing it (a screenshot, what an app that quit
//! had copied), and GNOME's stops until it is read. GTK waits for the
//! compositor while it draws, so reading on the main thread could leave the
//! two waiting for each other, and the whole desktop frozen.
//!
//! With a stock CEF only the user's own copy and paste work, as text
//! (webview.rs).

use std::cell::{Cell, RefCell};

use base64::Engine;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use serde_json::{Map, Value, json};

use crate::extension_tabs::post_host_message;

/// The command line switch that gives Chromium a clipboard of its own.
pub(crate) const SWITCH: &str = "surf-clipboard";
/// No image larger than this is passed on to pages (bytes).
const LARGEST: usize = 64 << 20;
const PORTAL_FILES: &str = "application/vnd.portal.filetransfer";
/// Text that needs no conversion, as Wayland's and X11's apps call it.
const UTF8: [&str; 3] = ["text/plain;charset=utf-8", "text/plain;charset=UTF-8", "UTF8_STRING"];

thread_local! {
    static READY: Cell<bool> = const { Cell::new(false) };
    /// GTK's clipboard changes because a page copied.
    static OURS: Cell<bool> = const { Cell::new(false) };
    /// Counts the changes: what is read of an earlier one is not used.
    static CHANGE: Cell<u32> = const { Cell::new(0) };
    static READING: Cell<bool> = const { Cell::new(false) };
    static WAITING: RefCell<Vec<Box<dyn FnOnce()>>> = const { RefCell::new(Vec::new()) };
}

/// Whether Chromium's clipboard is passed on (not with a stock CEF).
pub(crate) fn ready() -> bool {
    READY.get()
}

pub(crate) fn start() {
    let Some(display) = gdk::Display::default() else { return };
    if READY.get() || !post_host_message(&json!({"type": "clipboard_set"})) {
        return;
    }
    READY.set(true);
    let clipboard = display.clipboard();
    clipboard.connect_changed(|clipboard| {
        if !OURS.get() {
            read(clipboard);
        }
    });
    read(&clipboard);
}

/// Runs `f` once Chromium has what is on the clipboard now.
pub(crate) fn when_read(f: impl FnOnce() + 'static) {
    if READING.get() { WAITING.with_borrow_mut(|w| w.push(Box::new(f))) } else { f() }
}

fn read(clipboard: &gdk::Clipboard) {
    let change = CHANGE.get().wrapping_add(1);
    CHANGE.set(change);
    READING.set(true);
    let clipboard = clipboard.clone();
    glib::spawn_future_local(async move {
        // (an app that is slow to answer, or never does)
        let content = glib::future_with_timeout(std::time::Duration::from_secs(3), contents(&clipboard)).await;
        if CHANGE.get() != change {
            return;
        }
        let mut message = content.unwrap_or_default();
        message.insert("type".into(), "clipboard_set".into());
        post_host_message(&Value::Object(message));
        READING.set(false);
        for f in WAITING.take() {
            f();
        }
    });
}

async fn contents(clipboard: &gdk::Clipboard) -> Map<String, Value> {
    let formats = clipboard.formats();
    let mut out = Map::new();
    if formats.contains_type(gdk::FileList::static_type()) {
        let paths: Vec<Value> =
            files(clipboard).await.iter().filter_map(|f| Some(f.path()?.to_str()?.to_string().into())).collect();
        if !paths.is_empty() {
            out.insert("files".into(), paths.into());
        }
    }
    if formats.contains_type(glib::Type::STRING)
        && let Some(text) = text(clipboard).await
    {
        out.insert("text".into(), text.into());
    }
    if formats.contain_mime_type("text/html")
        && let Some(html) = bytes(clipboard, "text/html").await
    {
        out.insert("html".into(), String::from_utf8_lossy(&html).trim_end_matches('\0').into());
    }
    if (formats.contain_mime_type("image/png") || formats.contains_type(gdk::Texture::static_type()))
        && let Some(png) = bytes(clipboard, "image/png").await
    {
        out.insert("png".into(), base64::engine::general_purpose::STANDARD.encode(png).into());
    }
    out
}

async fn files(clipboard: &gdk::Clipboard) -> Vec<gio::File> {
    let formats = clipboard.formats();
    // (the portal's is only a short key, which GTK exchanges for the files)
    if formats.contain_mime_type("text/uri-list") && !formats.contain_mime_type(PORTAL_FILES) {
        let list = bytes(clipboard, "text/uri-list").await.unwrap_or_default();
        return uris(&String::from_utf8_lossy(&list)).map(gio::File::for_uri).collect();
    }
    let value = clipboard.read_value_future(gdk::FileList::static_type(), glib::Priority::DEFAULT).await;
    value.ok().and_then(|v| v.get::<gdk::FileList>().ok()).map(|l| l.files()).unwrap_or_default()
}

/// The addresses in a text/uri-list (RFC 2483).
fn uris(list: &str) -> impl Iterator<Item = &str> {
    list.lines().map(|l| l.trim_matches(['\0', ' ', '\r'])).filter(|l| !l.is_empty() && !l.starts_with('#'))
}

/// The clipboard's text.
pub(crate) async fn text(clipboard: &gdk::Clipboard) -> Option<String> {
    let formats = clipboard.formats();
    if let Some(mime) = UTF8.into_iter().find(|m| formats.contain_mime_type(m)) {
        let text = bytes(clipboard, mime).await?;
        return Some(String::from_utf8_lossy(&text).trim_end_matches('\0').into());
    }
    // (other encodings, and what Surf itself copied)
    clipboard.read_text_future().await.ok().flatten().map(Into::into)
}

async fn bytes(clipboard: &gdk::Clipboard, mime: &str) -> Option<Vec<u8>> {
    let (stream, _) = clipboard.read_future(&[mime], glib::Priority::DEFAULT).await.ok()?;
    // not read any further when this is dropped (it took too long)
    let stop = Stop(gio::Cancellable::new());
    let all = drain(stream, &stop.0).await.ok()?;
    if all.as_ref().is_some_and(|a| a.len() > LARGEST) {
        log::info!("clipboard: more than {LARGEST} bytes of {mime}: not for pages");
        return None;
    }
    all.filter(|a| !a.is_empty())
}

struct Stop(gio::Cancellable);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Reads all of `stream`, or just over [`LARGEST`], on another thread. That
/// starts here, not when the result is awaited, and needs no main loop.
fn drain(stream: gio::InputStream, stop: &gio::Cancellable) -> gio::JoinHandle<Option<Vec<u8>>> {
    struct Handed(gio::InputStream);
    // SAFETY: only that thread uses the stream from here on, and GObject's
    // reference counts are atomic.
    unsafe impl Send for Handed {}

    let (stream, stop) = (Handed(stream), stop.clone());
    gio::spawn_blocking(move || {
        let Handed(stream) = { stream };
        let mut all = Vec::new();
        while all.len() <= LARGEST {
            let part = stream.read_bytes(1 << 20, Some(&stop)).ok()?;
            if part.is_empty() {
                break;
            }
            all.extend_from_slice(&part);
        }
        // whoever is still writing stops
        let _ = stream.close(gio::Cancellable::NONE);
        Some(all)
    })
}

/// What a page copied, for other apps.
fn provider(message: &Value) -> Option<gdk::ContentProvider> {
    let mut parts = Vec::new();
    if let Some(png) = message["png"].as_str()
        && let Ok(png) = base64::engine::general_purpose::STANDARD.decode(png)
        && let Ok(texture) = gdk::Texture::from_bytes(&glib::Bytes::from_owned(png))
    {
        parts.push(gdk::ContentProvider::for_value(&texture.to_value()));
    }
    if let Some(html) = message["html"].as_str() {
        parts.push(gdk::ContentProvider::for_bytes("text/html", &glib::Bytes::from(html.as_bytes())));
    }
    if let Some(text) = message["text"].as_str() {
        parts.push(gdk::ContentProvider::for_value(&text.to_value()));
    }
    (!parts.is_empty()).then(|| gdk::ContentProvider::new_union(&parts))
}

/// "clipboard": a page copied something.
pub(crate) fn on_message(message: &Value) {
    let message = message.clone();
    glib::idle_add_local_once(move || {
        let (Some(display), Some(content)) = (gdk::Display::default(), provider(&message)) else { return };
        // what was being read is old now
        CHANGE.set(CHANGE.get().wrapping_add(1));
        READING.set(false);
        OURS.set(true);
        if let Err(e) = display.clipboard().set_content(Some(&content)) {
            log::warn!("clipboard: {e}");
        }
        OURS.set(false);
        for f in WAITING.take() {
            f();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The compositor writes and waits, and so does this thread for it: the
    /// desktop froze when the reading needed the main loop.
    #[test]
    fn reading_does_not_need_the_main_loop() {
        use std::io::{Read, Write};
        let (reader, mut writer) = std::io::pipe().unwrap();
        let stream = gio::ReadInputStream::new(reader);
        let (done, written) = std::sync::mpsc::channel();
        // (much more than a pipe holds)
        std::thread::spawn(move || done.send(writer.write_all(&vec![7; 4 << 20]).is_ok()));
        // (the result comes to the context it started in)
        let context = glib::MainContext::new();
        let all = context.with_thread_default(|| drain(stream.upcast(), &gio::Cancellable::new())).unwrap();
        assert_eq!(written.recv_timeout(std::time::Duration::from_secs(20)), Ok(true));
        let all = context.block_on(all).unwrap().unwrap();
        assert!(all.len() == 4 << 20 && all.bytes().all(|b| b.unwrap() == 7));
    }

    #[test]
    fn file_lists() {
        let list = "# copied\r\nfile:///a%20b\r\n\r\nfile:///c\n\0";
        assert_eq!(uris(list).collect::<Vec<_>>(), ["file:///a%20b", "file:///c"]);
    }

    #[gtk::test]
    fn what_a_page_copied() {
        let bytes = glib::Bytes::from(&[1u8, 2, 3, 255][..]);
        let png = gdk::MemoryTexture::new(1, 1, gdk::MemoryFormat::R8g8b8a8, &bytes, 4).save_to_png_bytes();
        let png = base64::engine::general_purpose::STANDARD.encode(png);
        let all = provider(&json!({"png": png, "html": "<b>x</b>", "text": "x"})).unwrap().formats();
        assert!(all.contain_mime_type("text/html"));
        assert!(all.contains_type(gdk::Texture::static_type()) && all.contains_type(String::static_type()));
        assert!(provider(&json!({"png": "not base64!"})).is_none());
        assert!(provider(&json!({"png": "AAAA"})).is_none());
    }
}
