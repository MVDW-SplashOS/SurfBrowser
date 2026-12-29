//! The open tabs, kept for the next start: `session.json` in the data
//! folder has the normal windows (never private or Tor ones) with their
//! tabs and groups, written a moment after something changed. The next
//! start opens them again when the user wants that ("On Startup"), offers
//! them when Surf did not close properly, and otherwise leaves them to
//! Ctrl+Shift+T.
//!
//! The windows of the last session stay in the file until there is
//! something new worth keeping: a start that fails, or that shows only an
//! empty tab, loses nothing.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::time::Duration;

use gtk::glib;
use serde::{Deserialize, Serialize};

use crate::prefs::Prefs;
use crate::window;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedTab {
    pub url: String,
    pub title: String,
    pub pinned: bool,
    pub group: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedGroup {
    pub id: u32,
    pub name: String,
    pub color: String,
    pub collapsed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedWindow {
    pub tabs: Vec<SavedTab>,
    /// The tab in front.
    pub active: usize,
    pub groups: Vec<SavedGroup>,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct File {
    /// Surf closed properly.
    clean: bool,
    /// Starts after a crash that opened the tabs by themselves and did not
    /// last: not again after [`MAX_TRIES`], a page may be what crashes it.
    tries: u32,
    /// When it was written (Unix time).
    time: i64,
    windows: Vec<SavedWindow>,
}

const MAX_TRIES: u32 = 2;
/// A start that lasts this long was not stopped by one of its pages.
const LASTED: Duration = Duration::from_secs(60);
const DELAY: Duration = Duration::from_secs(2);

#[derive(Default)]
struct State {
    /// What is in the file (None: not started, nothing is written).
    file: RefCell<Option<File>>,
    /// The session before, until it was opened again.
    previous: RefCell<Vec<SavedWindow>>,
    previous_time: Cell<i64>,
    crashed: Cell<bool>,
    pending: Cell<bool>,
    /// Surf is closing: the windows that go now are the ones to keep.
    frozen: Cell<bool>,
    restored: RefCell<Vec<Box<dyn Fn()>>>,
}

thread_local! {
    static STATE: State = State::default();
}

fn path() -> PathBuf {
    crate::profiles::data_dir().join("session.json")
}

fn read(path: &Path) -> File {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(File { clean: true, ..File::default() })
}

fn write(path: &Path, file: &File) {
    let new = path.with_extension("json.new");
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&new, serde_json::to_vec(file).expect("JSON values")))
        .and_then(|()| std::fs::rename(&new, path));
    if let Err(e) = written {
        log::warn!("session: cannot write {}: {e}", path.display());
    }
}

/// Changes the file, if that changes anything.
fn update(f: impl FnOnce(&mut File)) {
    STATE.with(|s| {
        let mut file = s.file.borrow_mut();
        let Some(file) = file.as_mut() else { return };
        let before = file.clone();
        f(file);
        if *file != before {
            file.time = glib::DateTime::now_utc().map_or(0, |t| t.to_unix());
            write(&path(), file);
        }
    });
}

/// Whether the user wants the last tabs at every start.
fn wanted() -> bool {
    Prefs::load().get("startup").as_str() == Some("last-tabs")
}

/// At the start: reads the last session and opens its windows when they are
/// wanted (`restart`: Surf restarted itself, they always are). Returns
/// whether it opened any.
pub fn start(restart: bool) -> bool {
    start_with(|crashed, tries| restart || wanted() && !(crashed && tries >= MAX_TRIES))
}

/// A browser window opens in a Surf that started for a website app: the
/// session starts with it, the windows of the last one only offered.
pub fn start_quietly() {
    if STATE.with(|s| s.file.borrow().is_none()) {
        start_with(|_, _| false);
    }
}

fn start_with(wanted: impl Fn(bool, u32) -> bool) -> bool {
    if STATE.with(|s| s.file.borrow().is_some()) {
        return false;
    }
    let file = read(&path());
    let crashed = !file.clean && !file.windows.is_empty();
    let open = !file.windows.is_empty() && wanted(crashed, file.tries);
    log::info!(
        "session: {} windows from the last time{}",
        file.windows.len(),
        if crashed { ", which did not close properly" } else { "" }
    );
    STATE.with(|s| {
        s.previous.replace(file.windows.clone());
        s.previous_time.set(file.time);
        s.crashed.set(crashed && !open);
        s.file.replace(Some(file));
    });
    update(|f| {
        f.clean = false;
        f.tries = if crashed && open { f.tries + 1 } else { 0 };
    });
    glib::timeout_add_local_once(LASTED, || update(|f| f.tries = 0));
    if open {
        return restore();
    }
    STATE.with(|s| window::remember_windows(&s.previous.borrow(), s.previous_time.get()));
    false
}

/// The last session ended in a crash, and its tabs are not open again yet.
pub(crate) fn crashed() -> bool {
    STATE.with(|s| s.crashed.get())
}

/// The user does not want the tabs of the crashed session (Ctrl+Shift+T
/// still has them).
pub(crate) fn decline() {
    STATE.with(|s| s.crashed.set(false));
    tell();
}

/// Opens the windows of the last session; whether there were any.
pub(crate) fn restore() -> bool {
    let (windows, time) = STATE.with(|s| {
        s.crashed.set(false);
        (s.previous.take(), s.previous_time.get())
    });
    window::forget_windows(&windows, time);
    let opened = window::open_windows(&windows);
    log::info!("session: opened {opened} windows again");
    tell();
    opened > 0
}

fn tell() {
    let listeners = STATE.with(|s| s.restored.take());
    for f in listeners {
        f();
    }
}

/// `window` was opened again by itself (Ctrl+Shift+T). Once all of the last
/// session's are, there is nothing left to offer.
pub(crate) fn reopened(window: &SavedWindow) {
    let done = STATE.with(|s| {
        let mut previous = s.previous.borrow_mut();
        previous.retain(|w| w != window);
        previous.is_empty() && s.crashed.replace(false)
    });
    if done {
        tell();
    }
}

/// `f` runs once the tabs of a crashed session are no longer offered: they
/// are open again, forgotten, or declined.
pub(crate) fn connect_restored(f: impl Fn() + 'static) {
    STATE.with(|s| s.restored.borrow_mut().push(Box::new(f)));
}

/// Something about the tabs changed: saved in a moment.
pub(crate) fn changed() {
    if STATE.with(|s| s.frozen.get() || s.pending.replace(true)) {
        return;
    }
    glib::timeout_add_local_once(DELAY, || {
        STATE.with(|s| s.pending.set(false));
        save();
    });
}

/// Saves the open windows now. The last one that closes stays: it is what
/// was open when Surf closed.
pub(crate) fn save() {
    if STATE.with(|s| s.frozen.get()) {
        return;
    }
    let windows = window::saved_windows();
    if !windows.is_empty() {
        update(|f| f.windows = windows);
    }
}

/// Surf closes all its windows: they are the session, however long each
/// takes.
pub fn freeze() {
    save();
    STATE.with(|s| s.frozen.set(true));
}

/// Surf closed properly.
pub fn finish() {
    update(|f| f.clean = true);
}

/// The history is cleared: so are the tabs of the session before, unless
/// they are open.
pub(crate) fn forget(since: i64) {
    window::forget_closed(since);
    if STATE.with(|s| s.previous_time.get() < since) {
        return;
    }
    STATE.with(|s| {
        s.previous.take();
        s.crashed.set(false);
    });
    tell();
    update(|f| f.windows = window::saved_windows());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_and_reads() {
        let dir = std::env::temp_dir().join(format!("surf-session-{}", std::process::id()));
        let path = dir.join("session.json");
        // no file: nothing to offer, and no crash
        assert_eq!(read(&path), File { clean: true, ..File::default() });
        let tab = SavedTab { url: "https://a.example/".into(), title: "A".into(), pinned: true, group: Some(2) };
        let window = SavedWindow { tabs: vec![tab], width: 900, ..SavedWindow::default() };
        let file = File { clean: false, tries: 1, time: 5, windows: vec![window] };
        write(&path, &file);
        assert_eq!(read(&path), file);
        // a damaged file
        std::fs::write(&path, b"{\"windows\": [").unwrap();
        assert!(read(&path).windows.is_empty());
        // one of a later version, with more in it
        std::fs::write(&path, br#"{"new": 1, "clean": false, "windows": [{"tabs": [{"url": "x", "more": 2}]}]}"#)
            .unwrap();
        assert_eq!(read(&path).windows[0].tabs[0].url, "x");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn no_place_to_write() {
        let file = std::env::temp_dir().join(format!("surf-session-file-{}", std::process::id()));
        std::fs::write(&file, "").unwrap();
        write(&file.join("session.json"), &File::default());
        assert!(file.is_file());
        std::fs::remove_file(&file).unwrap();
    }

    #[gtk::test]
    fn what_was_offered_goes() {
        let window = |url: &str| SavedWindow {
            tabs: vec![SavedTab { url: url.into(), ..SavedTab::default() }],
            ..SavedWindow::default()
        };
        write(&path(), &File { clean: false, tries: 0, time: 50, windows: vec![window("a"), window("b")] });
        start_quietly();
        start_quietly(); // (only the first counts)
        assert!(!start_with(|_, _| true));
        let left = || STATE.with(|s| s.previous.borrow().len());
        assert_eq!(left(), 2);
        // not wanted: no longer offered, but not lost
        let told = std::rc::Rc::new(Cell::new(0));
        let t = told.clone();
        connect_restored(move || t.set(t.get() + 1));
        assert!(crashed());
        decline();
        assert_eq!((crashed(), told.get(), left()), (false, 1, 2));
        STATE.with(|s| s.crashed.set(true));
        // all opened again by themselves: nothing to offer
        reopened(&window("a"));
        assert_eq!((left(), STATE.with(|s| s.crashed.get())), (1, true));
        reopened(&window("b"));
        assert_eq!((left(), STATE.with(|s| s.crashed.get())), (0, false));
        // the history from before the session is cleared, and all of it
        STATE.with(|s| s.previous.replace(vec![window("c")]));
        forget(i64::MAX);
        assert_eq!(left(), 1);
        forget(0);
        assert_eq!(left(), 0);
    }
}
