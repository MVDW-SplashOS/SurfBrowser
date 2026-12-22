//! Downloads and saving pages.
//!
//! A download the page starts (a link, a file the browser cannot show) goes
//! to the handler set with [`set_download_handler`], which decides where it
//! goes ([`DownloadRequest::save_to`]) or drops it
//! ([`DownloadRequest::cancel`]); then [`set_download_observer`] hears its
//! progress. [`WebView::download`] starts one to a path chosen beforehand
//! (the handler is not asked). [`WebView::save_page`] writes the page itself.
//!
//! [`pause_download`] and [`resume_download`] pause one and go on with it;
//! an interrupted one (`Failed`) resumes too, where the server allows it
//! (Chromium asks for the rest). CEF keeps no downloads between runs: one
//! from an earlier run goes on with [`continue_download`], which asks the
//! server for the rest of the file (with the profile's cookies).
//!
//! Everything runs on the CEF UI thread (= the GTK main thread).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use cef::*;
use gtk::glib;

use crate::webview::WebView;

/// A download that waits for a place on disk.
pub struct DownloadRequest {
    /// The same id comes back in [`DownloadProgress`].
    pub id: u32,
    pub url: String,
    /// The page that started it.
    pub page_url: String,
    pub suggested_name: String,
    pub mime: String,
    /// -1: not known.
    pub total: i64,
    callback: BeforeDownloadCallback,
}

impl DownloadRequest {
    /// Download to `path` (the folder must exist).
    pub fn save_to(self, path: &Path) {
        self.callback.cont(Some(&path.display().to_string().as_str().into()), 0);
    }

    /// Do not download.
    pub fn cancel(self) {
        cancel_download(self.id);
        // CEF needs a path before it can cancel: a throwaway one
        let tmp = std::env::temp_dir().join(format!("surf-cancelled-{}-{}", std::process::id(), self.id));
        self.callback.cont(Some(&tmp.display().to_string().as_str().into()), 0);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadState {
    Running,
    /// [`pause_download`]: [`resume_download`] goes on.
    Paused,
    Done,
    /// Interrupted: [`resume_download`] tries again from where it stopped.
    Failed(String),
    Cancelled,
}

impl DownloadState {
    /// Over: no more reports come (a failed one can still be resumed).
    pub fn is_final(&self) -> bool {
        matches!(self, DownloadState::Done | DownloadState::Cancelled)
    }
}

#[derive(Clone, Debug)]
pub struct DownloadProgress {
    pub id: u32,
    pub url: String,
    pub path: PathBuf,
    pub received: i64,
    /// -1: not known.
    pub total: i64,
    /// bytes per second
    pub speed: i64,
    pub state: DownloadState,
}

type Handler = Box<dyn Fn(Option<WebView>, DownloadRequest)>;
type Observer = Box<dyn Fn(&DownloadProgress)>;

thread_local! {
    static HANDLER: RefCell<Option<Handler>> = RefCell::default();
    static OBSERVER: RefCell<Option<Observer>> = RefCell::default();
    /// running downloads, to cancel them
    static ITEMS: RefCell<HashMap<u32, DownloadItemCallback>> = RefCell::default();
    /// cancelled before CEF said it runs
    static CANCELLED: RefCell<HashSet<u32>> = RefCell::default();
    /// downloads started by WebView::download: url → path
    static CHOSEN: RefCell<Vec<(String, PathBuf)>> = RefCell::default();
    /// finished ones (CEF repeats the last update)
    static FINISHED: RefCell<HashSet<u32>> = RefCell::default();
}

/// Who decides where downloads go. Without one they go to ~/Downloads under
/// the suggested name.
pub fn set_download_handler(f: impl Fn(Option<WebView>, DownloadRequest) + 'static) {
    HANDLER.with_borrow_mut(|h| *h = Some(Box::new(f)));
}

thread_local! {
    static SCHEMES: RefCell<Option<(Vec<String>, SchemeHandler)>> = RefCell::default();
}

type SchemeHandler = Box<dyn Fn(&str) -> bool>;

/// Addresses with these schemes (`magnet`) are not for the engine: a page
/// going to one asks `f`, which hands it to an app and says true to stop
/// the navigation.
pub fn set_scheme_handler(schemes: &[&str], f: impl Fn(&str) -> bool + 'static) {
    let schemes = schemes.iter().map(|s| s.to_ascii_lowercase()).collect();
    SCHEMES.with_borrow_mut(|h| *h = Some((schemes, Box::new(f))));
}

/// Is `url` for the scheme handler, which took it?
pub(crate) fn hand_over(url: &str) -> bool {
    let Some((scheme, _)) = url.split_once(':') else { return false };
    let scheme = scheme.to_ascii_lowercase();
    SCHEMES.with_borrow(|h| h.as_ref().is_some_and(|(schemes, f)| schemes.contains(&scheme) && f(url)))
}

/// Hears every download's progress (about once a second, and at the end).
pub fn set_download_observer(f: impl Fn(&DownloadProgress) + 'static) {
    OBSERVER.with_borrow_mut(|o| *o = Some(Box::new(f)));
}

/// Stop a download; the observer hears `Cancelled`.
pub fn cancel_download(id: u32) {
    if continued::cancel(id) {
        return;
    }
    match ITEMS.with_borrow(|i| i.get(&id).cloned()) {
        Some(cb) => cb.cancel(),
        None => {
            CANCELLED.with_borrow_mut(|c| c.insert(id));
        }
    }
}

/// Pause a download; the observer hears `Paused`.
pub fn pause_download(id: u32) {
    if continued::pause(id) {
        return;
    }
    if let Some(cb) = ITEMS.with_borrow(|i| i.get(&id).cloned()) {
        cb.pause();
    }
}

/// Go on with a paused or interrupted download of this run. False: the
/// engine does not know it (one from an earlier run: [`continue_download`]).
pub fn resume_download(id: u32) -> bool {
    if continued::resume(id) {
        return true;
    }
    match ITEMS.with_borrow(|i| i.get(&id).cloned()) {
        Some(cb) => {
            cb.resume();
            true
        }
        None => false,
    }
}

/// Go on with a download from an earlier run: asks for the rest of `url`
/// after what `path` already has (all of it again when the server cannot
/// or the file changed). Its id is new; the observer hears its progress.
/// `total`: the size it had (-1: not known).
pub fn continue_download(url: &str, path: &Path, total: i64) -> u32 {
    continued::start(url, path, total)
}

fn downloads_dir() -> PathBuf {
    glib::user_special_dir(glib::UserDirectory::Downloads).unwrap_or_else(|| glib::home_dir().join("Downloads"))
}

/// What a page can be saved as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageFormat {
    /// One file with the images and styles (MHTML).
    SingleFile,
    /// The HTML only.
    HtmlOnly,
}

impl WebView {
    /// Download `url` to `path`, not asking the download handler.
    pub fn download(&self, url: &str, path: &Path) {
        let Some(host) = self.cef_host() else { return };
        CHOSEN.with_borrow_mut(|c| c.push((url.to_string(), path.to_path_buf())));
        host.start_download(Some(&url.into()));
    }

    /// Write the page to `path`; `done` gets the size or what went wrong.
    pub fn save_page(&self, path: &Path, format: PageFormat, done: impl FnOnce(Result<u64, String>) + 'static) {
        let Some(browser) = self.cef_browser() else { return done(Err("The page is not open".into())) };
        let path = path.to_path_buf();
        match format {
            PageFormat::HtmlOnly => {
                let Some(frame) = browser.main_frame() else { return done(Err("The page is not open".into())) };
                let mut visitor =
                    SourceVisitor::new(std::rc::Rc::new(RefCell::new(Some(Box::new(move |html: String| {
                        done(write(&path, html.as_bytes()))
                    })))));
                frame.source(Some(&mut visitor));
            }
            PageFormat::SingleFile => snapshot(&browser, path, Box::new(done)),
        }
    }
}

fn write(path: &Path, bytes: &[u8]) -> Result<u64, String> {
    // next to it first: a half-written page never has the final name
    let tmp = path.with_extension("part");
    std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, path)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })?;
    Ok(bytes.len() as u64)
}

type SourceDone = std::rc::Rc<RefCell<Option<Box<dyn FnOnce(String)>>>>;

wrap_string_visitor! {
    struct SourceVisitor {
        done: SourceDone,
    }

    impl CefStringVisitor {
        fn visit(&self, string: Option<&CefString>) {
            if let Some(done) = self.done.borrow_mut().take() {
                done(string.map(|s| s.to_string()).unwrap_or_default());
            }
        }
    }
}

// ---- MHTML through DevTools: Page.captureSnapshot ----------------------------

type SnapshotDone = Box<dyn FnOnce(Result<u64, String>)>;

fn snapshot(browser: &Browser, path: PathBuf, done: SnapshotDone) {
    let answer = move |result: Result<serde_json::Value, String>| {
        let why = |e: String| if e.is_empty() { "The page cannot be saved as one file".to_string() } else { e };
        done(result.map_err(why).and_then(|d| match d["data"].as_str() {
            Some(mhtml) => write(&path, mhtml.as_bytes()),
            None => Err(why(String::new())),
        }))
    };
    crate::cdp::call(browser, "Page.captureSnapshot", &[("format", "mhtml".into())], Box::new(answer));
}

/// Why Chromium stopped a download, in words.
fn interrupt_reason(reason: DownloadInterruptReason) -> String {
    let raw = format!("{:?}", reason.as_ref());
    let words = if raw.contains("NETWORK") {
        "The connection was lost"
    } else if raw.contains("FILE_NO_SPACE") {
        "The disk is full"
    } else if raw.contains("FILE_ACCESS_DENIED") {
        "The folder cannot be written to"
    } else if raw.contains("FILE_TOO_LARGE") {
        "The file is too large for the disk"
    } else if raw.contains("SERVER_UNAUTHORIZED") || raw.contains("SERVER_FORBIDDEN") {
        "The server refused it"
    } else if raw.contains("SERVER_BAD_CONTENT") {
        "The file is not on the server any more"
    } else if raw.contains("SERVER") {
        "The server stopped sending it"
    } else if raw.contains("SHUTDOWN") {
        "The browser was closed"
    } else if raw.contains("CRASH") {
        "The browser stopped"
    } else {
        return format!("Interrupted ({raw})");
    };
    words.to_string()
}

// ---- keeping the parts of unfinished downloads between runs --------------------
//
// Chromium remembers unfinished downloads and restores them at start; CEF
// cancels those (no page owns them), which deletes the part on disk. The
// engine lists its unfinished downloads in the profile; at start it hard
// links each part to a hidden `.name.surf-keep` beside it and puts the
// part back when Chromium's cleanup has deleted it, so that
// continue_download finds it.

thread_local! {
    /// Where the list is, and what is in it.
    static UNFINISHED: RefCell<(Option<PathBuf>, HashSet<PathBuf>)> = RefCell::default();
}

const UNFINISHED_FILE: &str = "Surf Unfinished Downloads";

fn keep_path(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_string_lossy();
    Some(path.with_file_name(format!(".{name}.surf-keep")))
}

/// Notes that the download at `path` is unfinished (or not any more).
pub(crate) fn note_unfinished(path: &Path, unfinished: bool) {
    if path.as_os_str().is_empty() {
        return;
    }
    UNFINISHED.with_borrow_mut(|(file, set)| {
        let changed = if unfinished { set.insert(path.to_path_buf()) } else { set.remove(path) };
        if let (true, Some(file)) = (changed, file.as_ref()) {
            let text: Vec<String> = set.iter().map(|p| p.display().to_string()).collect();
            if let Err(e) = std::fs::write(file, text.join("\n")) {
                log::warn!("cannot write {}: {e}", file.display());
            }
        }
    });
}

/// Before CEF starts: keep the parts of the downloads that were unfinished
/// when the browser last stopped.
pub(crate) fn protect_partials(profile: &Path) {
    let file = profile.join(UNFINISHED_FILE);
    let listed: Vec<PathBuf> = std::fs::read_to_string(&file)
        .unwrap_or_default()
        .lines()
        .filter(|l| l.starts_with('/'))
        .map(PathBuf::from)
        .collect();
    let mut kept = Vec::new();
    for path in &listed {
        let Some(keep) = keep_path(path) else { continue };
        let _ = std::fs::remove_file(&keep);
        if path.is_file() && std::fs::hard_link(path, &keep).is_ok() {
            kept.push((path.clone(), keep));
        }
    }
    UNFINISHED.with_borrow_mut(|u| *u = (Some(file), listed.into_iter().collect()));
    if kept.is_empty() {
        return;
    }
    log::info!("keeping {} unfinished download(s) from Chromium's cleanup", kept.len());
    // Chromium's cleanup runs soon after start: put each part back when it
    // is gone, and drop the links after a minute
    let started = std::time::Instant::now();
    let kept = RefCell::new(kept);
    glib::timeout_add_local(std::time::Duration::from_millis(250), move || {
        let over = started.elapsed() > std::time::Duration::from_secs(60);
        kept.borrow_mut().retain(|(path, keep)| {
            if !path.exists() {
                if let Err(e) = std::fs::rename(keep, path) {
                    log::warn!("cannot put back {}: {e}", path.display());
                }
                return false;
            }
            if over {
                let _ = std::fs::remove_file(keep);
            }
            !over
        });
        if kept.borrow().is_empty() { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
    });
}

// ---- downloads from an earlier run: the rest of the file -------------------------

mod continued {
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::fs::{File, OpenOptions};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    use cef::*;

    use super::{DownloadProgress, DownloadState, OBSERVER};

    struct Continuation {
        url: String,
        path: PathBuf,
        /// -1: not known
        total: i64,
        /// what the file had when this request started
        from: i64,
        received: i64,
        request: Option<Urlrequest>,
        /// which request that is: an older one's callbacks do not count
        attempt: u32,
        file: Option<File>,
        /// the response was looked at (and the file opened)
        checked: bool,
        /// what the request was cancelled for
        pausing: bool,
        /// started again from 0 (the server sent all of it)
        restarted: bool,
        last_report: Instant,
        /// bytes at the last report, for the speed
        last_received: i64,
        speed: i64,
        state: DownloadState,
    }

    thread_local! {
        static RUNNING: RefCell<HashMap<u32, Continuation>> = RefCell::default();
        /// far above Chromium's ids
        static NEXT: Cell<u32> = const { Cell::new(0x4000_0000) };
    }

    /// Tells the observer, after the caller is done (it may be the observer).
    fn report(id: u32) {
        gtk::glib::idle_add_local_once(move || report_now(id));
    }

    fn report_now(id: u32) {
        let p = RUNNING.with_borrow(|r| {
            r.get(&id).map(|c| DownloadProgress {
                id,
                url: c.url.clone(),
                path: c.path.clone(),
                received: c.received,
                total: c.total,
                speed: c.speed,
                state: c.state.clone(),
            })
        });
        let Some(p) = p else { return };
        super::note_unfinished(&p.path, !p.state.is_final());
        if p.state.is_final() {
            RUNNING.with_borrow_mut(|r| r.remove(&id));
        }
        OBSERVER.with_borrow(|o| {
            if let Some(o) = o {
                o(&p)
            }
        });
    }

    pub(super) fn start(url: &str, path: &Path, total: i64) -> u32 {
        let id = NEXT.with(|n| {
            let id = n.get();
            n.set(id + 1);
            id
        });
        RUNNING.with_borrow_mut(|r| {
            r.insert(
                id,
                Continuation {
                    url: url.to_string(),
                    path: path.to_path_buf(),
                    total,
                    from: 0,
                    received: 0,
                    request: None,
                    attempt: 0,
                    file: None,
                    checked: false,
                    pausing: false,
                    restarted: false,
                    last_report: Instant::now(),
                    last_received: 0,
                    speed: 0,
                    state: DownloadState::Running,
                },
            )
        });
        request(id, true);
        id
    }

    /// Asks for the rest (`ranged`) or all of it.
    fn request(id: u32, ranged: bool) {
        let next = RUNNING.with_borrow_mut(|r| {
            let c = r.get_mut(&id)?;
            c.attempt += 1;
            Some((c.url.clone(), c.path.clone(), c.attempt))
        });
        let Some((url, path, attempt)) = next else { return };
        let have = if ranged { std::fs::metadata(&path).map(|m| m.len() as i64).unwrap_or(0) } else { 0 };
        let Some(req) = request_create() else { return fail(id, "Cannot make the request") };
        req.set_url(Some(&url.as_str().into()));
        req.set_method(Some(&"GET".into()));
        if have > 0 {
            req.set_header_by_name(Some(&"Range".into()), Some(&format!("bytes={have}-").as_str().into()), 1);
        }
        // the profile's cookies and logins, as the first try had
        req.set_flags(
            (sys::cef_urlrequest_flags_t::UR_FLAG_ALLOW_STORED_CREDENTIALS.0
                | sys::cef_urlrequest_flags_t::UR_FLAG_SKIP_CACHE.0) as i32,
        );
        let mut client = ContinueClient::new(id, attempt);
        let mut req = req;
        let urlrequest = urlrequest_create(Some(&mut req), Some(&mut client), None);
        let ok = urlrequest.is_some();
        RUNNING.with_borrow_mut(|r| {
            if let Some(c) = r.get_mut(&id) {
                c.from = have;
                c.received = have;
                c.last_received = have;
                c.checked = false;
                c.file = None;
                c.pausing = false;
                c.speed = 0;
                c.state = DownloadState::Running;
                c.request = urlrequest;
            }
        });
        if ok { report(id) } else { fail(id, "Cannot make the request") }
    }

    fn fail(id: u32, why: &str) {
        RUNNING.with_borrow_mut(|r| {
            if let Some(c) = r.get_mut(&id) {
                c.state = DownloadState::Failed(why.to_string());
                c.request = None;
                c.file = None;
                c.speed = 0;
            }
        });
        report(id);
    }

    pub(super) fn pause(id: u32) -> bool {
        let request = RUNNING.with_borrow_mut(|r| {
            let c = r.get_mut(&id)?;
            c.pausing = true;
            Some(c.request.take())
        });
        match request {
            None => false,
            Some(Some(request)) => {
                request.cancel();
                true
            }
            // not asking: paused already, or failed
            Some(None) => {
                RUNNING.with_borrow_mut(|r| {
                    if let Some(c) = r.get_mut(&id) {
                        c.state = DownloadState::Paused;
                    }
                });
                report(id);
                true
            }
        }
    }

    pub(super) fn resume(id: u32) -> bool {
        let idle = RUNNING.with_borrow(|r| r.get(&id).map(|c| c.request.is_none()));
        match idle {
            None => false,
            Some(true) => {
                request(id, true);
                true
            }
            Some(false) => true,
        }
    }

    pub(super) fn cancel(id: u32) -> bool {
        let Some(c) = RUNNING.with_borrow_mut(|r| r.remove(&id)) else { return false };
        if let Some(request) = &c.request {
            request.cancel();
        }
        // as Chromium does: a cancelled download leaves no part behind
        let _ = std::fs::remove_file(&c.path);
        super::note_unfinished(&c.path, false);
        let p = DownloadProgress {
            id,
            url: c.url,
            path: c.path,
            received: c.received,
            total: c.total,
            speed: 0,
            state: DownloadState::Cancelled,
        };
        gtk::glib::idle_add_local_once(move || {
            OBSERVER.with_borrow(|o| {
                if let Some(o) = o {
                    o(&p)
                }
            })
        });
        true
    }

    /// `bytes 100-999/1000` → (100, 1000; -1 when the total is `*`).
    pub(super) fn content_range(header: &str) -> Option<(i64, i64)> {
        let rest = header.trim().strip_prefix("bytes")?.trim();
        let (range, total) = rest.split_once('/')?;
        let start = range.split_once('-')?.0.trim().parse().ok()?;
        let total = if total.trim() == "*" { -1 } else { total.trim().parse().ok()? };
        Some((start, total))
    }

    /// What the response says about the file: Ok(true) the rest comes
    /// (append), Ok(false) all of it comes (write from the start), Err:
    /// nothing to write.
    fn check(id: u32, request: &Urlrequest) -> Result<bool, String> {
        let Some(response) = request.response() else { return Err("No answer".into()) };
        let status = response.status();
        let (from, total) = RUNNING.with_borrow(|r| r.get(&id).map(|c| (c.from, c.total))).unwrap_or((0, -1));
        match status {
            206 => {
                let header = CefString::from(&response.header_by_name(Some(&"Content-Range".into()))).to_string();
                match content_range(&header) {
                    // the same file (its size), from where it stopped
                    Some((start, size)) if start == from && (total < 0 || size < 0 || size == total) => {
                        if size > 0 {
                            RUNNING.with_borrow_mut(|r| {
                                if let Some(c) = r.get_mut(&id) {
                                    c.total = size;
                                }
                            });
                        }
                        Ok(true)
                    }
                    _ => Err("changed".into()),
                }
            }
            200 => Ok(false),
            416 if from > 0 && from == total => Err("complete".into()),
            s => Err(format!("The server answered {s} {}", CefString::from(&response.status_text()))),
        }
    }

    fn open(id: u32, append: bool, request: &Urlrequest) -> Result<(), String> {
        let path = RUNNING.with_borrow(|r| r.get(&id).map(|c| c.path.clone()));
        let Some(path) = path else { return Ok(()) };
        let file = if append { OpenOptions::new().append(true).open(&path) } else { File::create(&path) };
        let file = file.map_err(|e| format!("The file cannot be written ({e})"))?;
        let length = request.response().map(|r| {
            CefString::from(&r.header_by_name(Some(&"Content-Length".into()))).to_string().parse::<i64>().unwrap_or(-1)
        });
        RUNNING.with_borrow_mut(|r| {
            if let Some(c) = r.get_mut(&id) {
                if !append {
                    c.from = 0;
                    c.received = 0;
                    c.last_received = 0;
                    if let Some(n) = length.filter(|n| *n > 0) {
                        c.total = n;
                    }
                }
                c.checked = true;
                c.file = Some(file);
            }
        });
        Ok(())
    }

    /// Whether a request's callback is about the download as it is now (it
    /// asks, or is being paused).
    fn current(id: u32, attempt: u32) -> bool {
        RUNNING.with_borrow(|r| r.get(&id).is_some_and(|c| c.attempt == attempt && (c.request.is_some() || c.pausing)))
    }

    /// The first data or the end: look at the answer once.
    fn first(id: u32, request: &Urlrequest) -> bool {
        if RUNNING.with_borrow(|r| r.get(&id).is_none_or(|c| c.checked)) {
            return true;
        }
        match check(id, request).and_then(|append| open(id, append, request)) {
            Ok(()) => true,
            Err(e) => {
                request.cancel();
                let restarted = RUNNING.with_borrow_mut(|r| {
                    r.get_mut(&id).map(|c| {
                        c.request = None;
                        std::mem::replace(&mut c.restarted, true)
                    })
                });
                match e.as_str() {
                    "complete" => {
                        RUNNING.with_borrow_mut(|r| {
                            if let Some(c) = r.get_mut(&id) {
                                c.received = c.total;
                                c.state = DownloadState::Done;
                            }
                        });
                        report(id);
                    }
                    // another file now: all of it, once
                    "changed" if restarted == Some(false) => request_later(id),
                    "changed" => fail(id, "The file changed on the server"),
                    _ => fail(id, &e),
                }
                false
            }
        }
    }

    /// From the start, after this request's callbacks.
    fn request_later(id: u32) {
        gtk::glib::idle_add_local_once(move || {
            RUNNING.with_borrow_mut(|r| {
                if let Some(c) = r.get_mut(&id) {
                    c.checked = true;
                }
            });
            request(id, false);
        });
    }

    wrap_urlrequest_client! {
        struct ContinueClient {
            id: u32,
            attempt: u32,
        }

        impl UrlrequestClient {
            fn on_download_data(&self, request: Option<&mut Urlrequest>, data: *const u8, data_length: usize) {
                let Some(request) = request else { return };
                if data.is_null() || !current(self.id, self.attempt) || !first(self.id, request) {
                    return;
                }
                // SAFETY: CEF hands `data_length` bytes at `data` for this call
                let bytes = unsafe { std::slice::from_raw_parts(data, data_length) };
                let mut failed = None;
                let due = RUNNING.with_borrow_mut(|r| {
                    let c = r.get_mut(&self.id)?;
                    if let Some(f) = c.file.as_mut()
                        && let Err(e) = f.write_all(bytes)
                    {
                        failed = Some(e.to_string());
                    }
                    c.received += bytes.len() as i64;
                    let elapsed = c.last_report.elapsed();
                    (elapsed.as_millis() >= 500).then(|| {
                        c.speed = ((c.received - c.last_received) as f64 / elapsed.as_secs_f64()) as i64;
                        c.last_received = c.received;
                        c.last_report = Instant::now();
                    })
                });
                if let Some(e) = failed {
                    request.cancel();
                    return fail(self.id, &e);
                }
                if due.is_some() {
                    report(self.id);
                }
            }

            fn on_request_complete(&self, request: Option<&mut Urlrequest>) {
                let Some(request) = request else { return };
                let status = request.request_status();
                let id = self.id;
                // cancelled for something else: that reports itself
                if !current(id, self.attempt) {
                    return;
                }
                if status == UrlrequestStatus::from(sys::cef_urlrequest_status_t::UR_SUCCESS) {
                    if !first(id, request) {
                        return;
                    }
                    RUNNING.with_borrow_mut(|r| {
                        if let Some(c) = r.get_mut(&id) {
                            if let Some(f) = c.file.take() {
                                let _ = f.sync_all();
                            }
                            if c.total < 0 {
                                c.total = c.received;
                            }
                            c.speed = 0;
                            c.request = None;
                            c.state = DownloadState::Done;
                        }
                    });
                    return report(id);
                }
                let pausing = RUNNING.with_borrow_mut(|r| {
                    r.get_mut(&id).map(|c| {
                        c.file = None;
                        c.request = None;
                        c.speed = 0;
                        if c.pausing {
                            c.state = DownloadState::Paused;
                        }
                        c.pausing
                    })
                });
                if pausing == Some(true) {
                    return report(id);
                }
                fail(id, &format!("The connection was lost ({:?})", request.request_error().as_ref()));
            }
        }
    }
}

// ---- the CEF download handler ------------------------------------------------

wrap_download_handler! {
    pub(crate) struct SurfDownloadHandler {
        view: glib::WeakRef<WebView>,
    }

    impl DownloadHandler {
        fn can_download(
            &self,
            _browser: Option<&mut Browser>,
            _url: Option<&CefString>,
            _request_method: Option<&CefString>,
        ) -> ::std::os::raw::c_int {
            1
        }

        fn on_before_download(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            suggested_name: Option<&CefString>,
            callback: Option<&mut BeforeDownloadCallback>,
        ) -> ::std::os::raw::c_int {
            let (Some(item), Some(callback)) = (download_item, callback) else { return 0 };
            let url = CefString::from(&item.url()).to_string();
            let name = suggested_name.map(|s| s.to_string()).unwrap_or_default();
            // resumed after an interruption: CEF asks again; it stays where it is
            let current = CefString::from(&item.full_path()).to_string();
            if !current.is_empty() {
                callback.cont(Some(&current.as_str().into()), 0);
                return 1;
            }
            let chosen = CHOSEN.with_borrow_mut(|c| c.iter().position(|(u, _)| *u == url).map(|i| c.remove(i).1));
            if let Some(path) = chosen {
                callback.cont(Some(&path.display().to_string().as_str().into()), 0);
                return 1;
            }
            let view = self.view.upgrade();
            let request = DownloadRequest {
                id: item.id(),
                url,
                page_url: view.as_ref().map(|v| v.uri()).unwrap_or_default(),
                suggested_name: name.clone(),
                mime: CefString::from(&item.mime_type()).to_string(),
                total: item.total_bytes(),
                callback: callback.clone(),
            };
            let handled = HANDLER.with_borrow(|h| match h {
                Some(h) => {
                    h(view, request);
                    true
                }
                None => false,
            });
            if !handled {
                let name = if name.is_empty() { "download".to_string() } else { name };
                callback.cont(Some(&downloads_dir().join(name).display().to_string().as_str().into()), 0);
            }
            1
        }

        fn on_download_updated(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            callback: Option<&mut DownloadItemCallback>,
        ) {
            let Some(item) = download_item else { return };
            let id = item.id();
            if FINISHED.with_borrow(|f| f.contains(&id)) {
                return;
            }
            if let Some(cb) = callback {
                if CANCELLED.with_borrow_mut(|c| c.remove(&id)) {
                    cb.cancel();
                }
                ITEMS.with_borrow_mut(|i| i.insert(id, cb.clone()));
            }
            let state = if item.is_complete() != 0 {
                DownloadState::Done
            } else if item.is_canceled() != 0 {
                DownloadState::Cancelled
            } else if item.is_interrupted() != 0 {
                DownloadState::Failed(interrupt_reason(item.interrupt_reason()))
            } else if item.is_paused() != 0 {
                DownloadState::Paused
            } else {
                DownloadState::Running
            };
            let path = PathBuf::from(CefString::from(&item.full_path()).to_string());
            note_unfinished(&path, !state.is_final());
            // an interrupted one stays: it can be resumed
            if state.is_final() {
                ITEMS.with_borrow_mut(|i| i.remove(&id));
                FINISHED.with_borrow_mut(|f| f.insert(id));
            }
            // a download cancelled before it had a place: nothing to tell,
            // and nothing to keep
            if state == DownloadState::Cancelled && path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("surf-cancelled-")) {
                let _ = std::fs::remove_file(&path);
                return;
            }
            let progress = DownloadProgress {
                id,
                url: CefString::from(&item.url()).to_string(),
                path,
                received: item.received_bytes(),
                total: item.total_bytes(),
                speed: item.current_speed(),
                state,
            };
            OBSERVER.with_borrow(|o| {
                if let Some(o) = o {
                    o(&progress)
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reasons() {
        use cef::sys::cef_download_interrupt_reason_t as R;
        let said = |r: R| super::interrupt_reason(r.into());
        for (reason, words) in [
            (R::CEF_DOWNLOAD_INTERRUPT_REASON_NETWORK_FAILED, "The connection was lost"),
            (R::CEF_DOWNLOAD_INTERRUPT_REASON_FILE_NO_SPACE, "The disk is full"),
            (R::CEF_DOWNLOAD_INTERRUPT_REASON_FILE_ACCESS_DENIED, "The folder cannot be written to"),
            (R::CEF_DOWNLOAD_INTERRUPT_REASON_FILE_TOO_LARGE, "The file is too large for the disk"),
            (R::CEF_DOWNLOAD_INTERRUPT_REASON_SERVER_FORBIDDEN, "The server refused it"),
            (R::CEF_DOWNLOAD_INTERRUPT_REASON_SERVER_BAD_CONTENT, "The file is not on the server any more"),
            (R::CEF_DOWNLOAD_INTERRUPT_REASON_SERVER_FAILED, "The server stopped sending it"),
            (R::CEF_DOWNLOAD_INTERRUPT_REASON_USER_SHUTDOWN, "The browser was closed"),
            (R::CEF_DOWNLOAD_INTERRUPT_REASON_CRASH, "The browser stopped"),
        ] {
            assert_eq!(said(reason), words);
        }
        assert!(said(R::CEF_DOWNLOAD_INTERRUPT_REASON_FILE_BLOCKED).starts_with("Interrupted ("));
    }

    #[test]
    fn content_ranges() {
        assert_eq!(super::continued::content_range("bytes 100-999/1000"), Some((100, 1000)));
        assert_eq!(super::continued::content_range("bytes 5-9/*"), Some((5, -1)));
        assert_eq!(super::continued::content_range("items 1-2/3"), None);
        assert!(super::DownloadState::Done.is_final() && !super::DownloadState::Failed(String::new()).is_final());
    }
}
