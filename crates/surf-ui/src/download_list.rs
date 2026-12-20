//! The browser's own list of downloads, for systems without SplashOS
//! Downloads (on SplashOS that app lists them). Kept in the browser's
//! database (`db.rs`, table `downloads`); the Downloads dialog
//! (Ctrl+Shift+Y) shows it, and a toolbar button appears once something
//! downloads.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use rusqlite::{Connection, params};
use serde_json::Value;
use surf_engine::{DownloadProgress, DownloadState};

/// Kept at most.
const LIMIT: usize = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Running,
    Paused,
    Done,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Its row in the database.
    row: i64,
    pub url: String,
    pub path: PathBuf,
    pub received: i64,
    /// -1: not known.
    pub total: i64,
    pub state: State,
    /// seconds since 1970
    pub started: i64,
    /// The engine's id (this run of the browser only).
    pub id: Option<u32>,
    /// bytes per second
    pub speed: i64,
    /// Why it failed (this run only).
    pub error: String,
}

impl State {
    fn name(self) -> &'static str {
        match self {
            State::Running => "running",
            State::Paused => "paused",
            State::Done => "done",
            State::Failed => "failed",
            State::Cancelled => "cancelled",
        }
    }
}

impl Item {
    /// One the browser kept (one that ran is read as failed: the browser
    /// stopped while it ran; Try Again goes on with it).
    fn from_row(r: &rusqlite::Row) -> rusqlite::Result<Item> {
        let stored = r.get::<_, String>(5)?;
        let state = match stored.as_str() {
            "done" => State::Done,
            "cancelled" => State::Cancelled,
            "paused" => State::Paused,
            _ => State::Failed,
        };
        let error = if stored == "running" { "The browser was closed".to_string() } else { String::new() };
        Ok(Item {
            row: r.get(0)?,
            url: r.get(1)?,
            path: PathBuf::from(r.get::<_, String>(2)?),
            received: r.get(3)?,
            total: r.get(4)?,
            state,
            started: r.get(6)?,
            id: None,
            speed: 0,
            error,
        })
    }

    /// It can be paused, resumed or tried again: not over.
    pub fn unfinished(&self) -> bool {
        matches!(self.state, State::Running | State::Paused)
    }

    pub fn name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.url.clone())
    }
}

/// What changed: one download's progress, or the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Progress(u32),
    List,
}

type Handler = Rc<dyn Fn(Change)>;

struct Inner {
    db: Rc<Connection>,
    /// newest first
    items: RefCell<Vec<Item>>,
    handlers: RefCell<Vec<Handler>>,
    /// Something downloaded since the browser started.
    active: Cell<bool>,
}

#[derive(Clone)]
pub struct Downloads(Rc<Inner>);

thread_local! {
    static STORE: RefCell<Option<Downloads>> = const { RefCell::new(None) };
}

pub fn store() -> Downloads {
    STORE.with_borrow_mut(|s| {
        s.get_or_insert_with(|| {
            let db = crate::db::shared();
            // the downloads.json of earlier versions
            crate::db::import_once("downloads.json", |text| import_json(&db, text));
            Downloads::with(db)
        })
        .clone()
    })
}

fn now() -> i64 {
    glib::DateTime::now_utc().map(|d| d.to_unix()).unwrap_or_default()
}

impl Downloads {
    /// The list in the database at `path` (for tests).
    pub fn at(path: &Path) -> Downloads {
        Downloads::with(Rc::new(crate::db::open_or_memory(path)))
    }

    fn with(db: Rc<Connection>) -> Downloads {
        let load = |db: &Connection| -> rusqlite::Result<Vec<Item>> {
            let mut st = db.prepare(
                "SELECT id, url, path, received, total, state, started FROM downloads
                 ORDER BY started DESC, id DESC LIMIT ?1",
            )?;
            st.query_map([LIMIT as i64], Item::from_row)?.collect()
        };
        let items = crate::db::check("read the downloads", load(&db)).unwrap_or_default();
        // the browser stopped while these ran
        crate::db::check(
            "mark stopped downloads",
            db.execute("UPDATE downloads SET state = 'failed' WHERE state = 'running'", []),
        );
        Downloads(Rc::new(Inner {
            db,
            items: RefCell::new(items),
            handlers: RefCell::default(),
            active: Cell::new(false),
        }))
    }

    pub fn items(&self) -> Vec<Item> {
        self.0.items.borrow().clone()
    }

    pub fn item(&self, id: u32) -> Option<Item> {
        self.0.items.borrow().iter().find(|i| i.id == Some(id)).cloned()
    }

    /// Something downloaded since the browser started.
    pub fn active(&self) -> bool {
        self.0.active.get()
    }

    pub fn running(&self) -> usize {
        self.0.items.borrow().iter().filter(|i| i.state == State::Running).count()
    }

    pub fn connect_changed(&self, f: impl Fn(Change) + 'static) {
        self.0.handlers.borrow_mut().push(Rc::new(f));
    }

    fn emit(&self, change: Change) {
        let handlers: Vec<_> = self.0.handlers.borrow().clone();
        for h in handlers {
            h(change);
        }
    }

    /// Write an item's row again.
    fn write(&self, i: &Item) {
        crate::db::check(
            "update a download",
            self.0.db.execute(
                "UPDATE downloads SET url = ?2, path = ?3, received = ?4, total = ?5, state = ?6 WHERE id = ?1",
                params![i.row, i.url, i.path.display().to_string(), i.received, i.total, i.state.name()],
            ),
        );
    }

    fn add(&self, mut item: Item) {
        let db = &self.0.db;
        let inserted = db.execute(
            "INSERT INTO downloads (url, path, received, total, state, started) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                item.url,
                item.path.display().to_string(),
                item.received,
                item.total,
                item.state.name(),
                item.started
            ],
        );
        if crate::db::check("add a download", inserted).is_some() {
            item.row = db.last_insert_rowid();
        }
        // the oldest go
        crate::db::check(
            "trim the downloads",
            db.execute(
                "DELETE FROM downloads WHERE id NOT IN (SELECT id FROM downloads ORDER BY started DESC, id DESC LIMIT ?1)",
                [LIMIT as i64],
            ),
        );
        let mut items = self.0.items.borrow_mut();
        items.insert(0, item);
        items.truncate(LIMIT);
    }

    /// A download the engine starts.
    pub fn start(&self, id: u32, url: &str, path: &Path, total: i64) {
        // the engine can report before the browser chose the path
        if let Some(i) = self.0.items.borrow_mut().iter_mut().find(|i| i.id == Some(id)) {
            i.url = url.into();
            i.path = path.into();
            i.total = total;
        }
        if let Some(i) = self.item(id) {
            self.write(&i);
            return self.emit(Change::List);
        }
        self.add(Item {
            row: 0,
            url: url.into(),
            path: path.into(),
            received: 0,
            total,
            state: State::Running,
            started: now(),
            id: Some(id),
            speed: 0,
            error: String::new(),
        });
        self.0.active.set(true);
        self.emit(Change::List);
    }

    /// The engine's report on a download (one not started with [`start`]
    /// is added).
    pub fn progress(&self, p: &DownloadProgress) {
        if self.item(p.id).is_none() {
            self.start(p.id, &p.url, &p.path, p.total);
        }
        let state = match p.state {
            DownloadState::Running => State::Running,
            DownloadState::Paused => State::Paused,
            DownloadState::Done => State::Done,
            DownloadState::Failed(_) => State::Failed,
            DownloadState::Cancelled => State::Cancelled,
        };
        let changed = {
            let mut items = self.0.items.borrow_mut();
            let Some(i) = items.iter_mut().find(|i| i.id == Some(p.id)) else { return };
            // the engine can report once more after the end
            if matches!(i.state, State::Done | State::Cancelled) {
                return;
            }
            let changed = i.state != state;
            i.received = p.received;
            i.total = p.total;
            i.speed = if state == State::Running { p.speed } else { 0 };
            i.state = state;
            i.error = match &p.state {
                DownloadState::Failed(why) => why.clone(),
                _ => String::new(),
            };
            if !p.path.as_os_str().is_empty() {
                i.path.clone_from(&p.path);
            }
            if state == State::Done && i.total < 0 {
                i.total = i.received;
            }
            changed
        };
        if !changed {
            self.emit(Change::Progress(p.id));
        } else {
            // written when it ends, not at every report
            if let Some(i) = self.item(p.id) {
                self.write(&i);
            }
            self.emit(Change::List);
        }
    }

    /// A page saved (it has no download of the engine).
    pub fn saved(&self, url: &str, path: &Path, size: i64) {
        self.add(Item {
            row: 0,
            url: url.into(),
            path: path.into(),
            received: size,
            total: size,
            state: State::Done,
            started: now(),
            id: None,
            speed: 0,
            error: String::new(),
        });
        self.0.active.set(true);
        self.emit(Change::List);
    }

    /// Pause a running download.
    pub fn pause(&self, index: usize) {
        let id = self.0.items.borrow().get(index).filter(|i| i.state == State::Running).and_then(|i| i.id);
        if let Some(id) = id {
            surf_engine::pause_download(id);
        }
    }

    /// Go on with a paused or failed download, from where it stopped (one
    /// from an earlier run of the browser too).
    pub fn resume(&self, index: usize) {
        let Some(i) = self.0.items.borrow().get(index).cloned() else { return };
        if !matches!(i.state, State::Paused | State::Failed) {
            return;
        }
        if i.id.is_some_and(surf_engine::resume_download) {
            return;
        }
        log::info!("download {}: going on from an earlier run", i.url);
        let id = surf_engine::continue_download(&i.url, &i.path, i.total);
        {
            let mut items = self.0.items.borrow_mut();
            let Some(item) = items.iter_mut().find(|x| x.row == i.row) else { return };
            item.id = Some(id);
            item.state = State::Running;
            item.error.clear();
        }
        self.0.active.set(true);
        if let Some(item) = self.item(id) {
            self.write(&item);
        }
        self.emit(Change::List);
    }

    /// Stop a running or paused download for good (its part goes).
    pub fn cancel(&self, index: usize) {
        let Some(i) = self.0.items.borrow().get(index).cloned().filter(Item::unfinished) else { return };
        if let Some(id) = i.id {
            surf_engine::cancel_download(id);
            // the engine knew it: it reports Cancelled
            if self.item(id).is_some_and(|x| x.state == State::Cancelled) {
                return;
            }
        }
        // paused in an earlier run: nothing of the engine's
        let _ = std::fs::remove_file(&i.path);
        {
            let mut items = self.0.items.borrow_mut();
            let Some(item) = items.iter_mut().find(|x| x.row == i.row) else { return };
            item.state = State::Cancelled;
            item.speed = 0;
        }
        if let Some(item) = self.0.items.borrow().iter().find(|x| x.row == i.row) {
            self.write(item);
        }
        self.emit(Change::List);
    }

    /// Take a finished download off the list (the file stays).
    pub fn remove(&self, index: usize) {
        {
            let mut items = self.0.items.borrow_mut();
            if items.get(index).is_none_or(Item::unfinished) {
                return;
            }
            let gone = items.remove(index);
            crate::db::check("remove a download", self.0.db.execute("DELETE FROM downloads WHERE id = ?1", [gone.row]));
        }
        self.emit(Change::List);
    }

    /// Take every finished download off the list.
    pub fn clear(&self) {
        self.clear_since(0);
    }

    /// Those started since `since` (Unix time).
    pub fn clear_since(&self, since: i64) {
        self.0.items.borrow_mut().retain(|i| i.unfinished() || i.started < since);
        crate::db::check(
            "clear the downloads",
            self.0
                .db
                .execute("DELETE FROM downloads WHERE state NOT IN ('running', 'paused') AND started >= ?1", [since]),
        );
        self.emit(Change::List);
    }
}

/// The downloads.json of earlier versions: [{url, path, received, total,
/// state, started}].
fn import_json(db: &Connection, text: &str) {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(text) else { return };
    let run = || -> rusqlite::Result<()> {
        let tx = db.unchecked_transaction()?;
        // oldest first, so that the newest get the highest ids
        for v in items.iter().rev() {
            let (Some(url), Some(path)) = (v["url"].as_str(), v["path"].as_str()) else { continue };
            let state = match v["state"].as_str() {
                Some("done") => "done",
                Some("cancelled") => "cancelled",
                _ => "failed",
            };
            tx.execute(
                "INSERT INTO downloads (url, path, received, total, state, started) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    url,
                    path,
                    v["received"].as_i64().unwrap_or(0),
                    v["total"].as_i64().unwrap_or(-1),
                    state,
                    v["started"].as_i64().unwrap_or(0)
                ],
            )?;
        }
        tx.commit()
    };
    crate::db::check("import downloads.json", run());
}

// ---- how a download is shown ---------------------------------------------------

fn size(bytes: i64) -> String {
    glib::format_size(bytes.max(0) as u64).to_string()
}

fn host(url: &str) -> String {
    glib::Uri::parse(url, glib::UriFlags::NONE).ok().and_then(|u| u.host()).map(|h| h.to_string()).unwrap_or_default()
}

/// The line under the file's name.
pub fn status(i: &Item) -> String {
    match i.state {
        State::Running => {
            let mut s =
                if i.total > 0 { format!("{} of {}", size(i.received), size(i.total)) } else { size(i.received) };
            if i.speed > 0 {
                s.push_str(&format!(" — {}/s", size(i.speed)));
                if i.total > i.received {
                    let left = (i.total - i.received) / i.speed;
                    s.push_str(&format!(", {} left", time_left(left)));
                }
            }
            s
        }
        State::Done if !i.path.exists() => "Deleted".into(),
        State::Done => {
            [size(i.total), host(&i.url)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" — ")
        }
        State::Paused => {
            let done =
                if i.total > 0 { format!("{} of {}", size(i.received), size(i.total)) } else { size(i.received) };
            format!("Paused — {done}")
        }
        State::Failed if i.error.is_empty() => "Failed".into(),
        State::Failed => format!("Failed: {}", i.error),
        State::Cancelled => "Cancelled".into(),
    }
}

fn time_left(seconds: i64) -> String {
    match seconds {
        s if s < 60 => format!("{s} s"),
        s if s < 3600 => format!("{} min", s / 60),
        s => format!("{} h {} min", s / 3600, s / 60 % 60),
    }
}

fn fraction(i: &Item) -> f64 {
    if i.total > 0 { (i.received as f64 / i.total as f64).clamp(0.0, 1.0) } else { 0.0 }
}

fn icon(i: &Item) -> gtk::Image {
    let (kind, _) = gio::content_type_guess(Some(&i.path), &[]);
    let image = gtk::Image::from_gicon(&gio::content_type_get_symbolic_icon(&kind));
    image.set_pixel_size(24);
    image
}

fn launch(path: &Path, folder: bool, parent: Option<gtk::Window>) {
    let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
    let path = path.to_path_buf();
    let done = move |r: Result<(), glib::Error>| {
        if let Err(e) = r {
            log::warn!("cannot open {}: {e}", path.display());
        }
    };
    if folder {
        launcher.open_containing_folder(parent.as_ref(), None::<&gio::Cancellable>, done);
    } else {
        launcher.launch(parent.as_ref(), None::<&gio::Cancellable>, done);
    }
}

// ---- the Downloads dialog ----------------------------------------------------

/// A running download's row, to follow its progress without building the
/// list again.
struct Running {
    row: adw::ActionRow,
    bar: gtk::ProgressBar,
}

/// The Downloads dialog.
pub fn show(parent: &impl IsA<gtk::Widget>) {
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let empty = adw::StatusPage::builder()
        .icon_name("folder-download-symbolic")
        .title("No Downloads")
        .description("Files you download are listed here")
        .vexpand(true)
        .build();
    let scroller = gtk::ScrolledWindow::builder()
        .child(
            &adw::Clamp::builder()
                .child(&list)
                .maximum_size(720)
                .margin_top(12)
                .margin_bottom(12)
                .margin_start(12)
                .margin_end(12)
                .build(),
        )
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let stack = gtk::Stack::new();
    stack.add_named(&scroller, Some("list"));
    stack.add_named(&empty, Some("empty"));

    let clear =
        gtk::Button::builder().label("Clear List").tooltip_text("Remove finished downloads from the list").build();
    let folder = ui_button("folder-open-symbolic", "Open Downloads Folder");
    let header = adw::HeaderBar::new();
    header.pack_start(&folder);
    header.pack_end(&clear);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&stack));
    let dialog = adw::Dialog::builder().title("Downloads").content_width(640).content_height(560).child(&view).build();

    let running: Rc<RefCell<HashMap<u32, Running>>> = Rc::default();
    let window = || parent.as_ref().root().and_downcast::<gtk::Window>();
    let parent_window = window();

    let fill: Rc<dyn Fn()> = {
        let (list, stack, clear, running) = (list.clone(), stack.clone(), clear.clone(), running.clone());
        let parent_window = parent_window.clone();
        Rc::new(move || {
            while let Some(c) = list.first_child() {
                list.remove(&c);
            }
            running.borrow_mut().clear();
            let items = store().items();
            stack.set_visible_child_name(if items.is_empty() { "empty" } else { "list" });
            clear.set_sensitive(items.iter().any(|i| !i.unfinished()));
            for (index, i) in items.iter().enumerate() {
                let row = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(&i.name()).as_str())
                    .subtitle(glib::markup_escape_text(&status(i)).as_str())
                    .title_lines(1)
                    .subtitle_lines(1)
                    .build();
                row.add_prefix(&icon(i));
                match i.state {
                    State::Running | State::Paused => {
                        let bar = gtk::ProgressBar::builder().valign(gtk::Align::Center).width_request(120).build();
                        bar.set_fraction(fraction(i));
                        if i.total <= 0 && i.state == State::Running {
                            bar.pulse();
                        }
                        row.add_suffix(&bar);
                        let toggle = if i.state == State::Running {
                            let b = ui_button("media-playback-pause-symbolic", "Pause");
                            b.connect_clicked(move |_| store().pause(index));
                            b
                        } else {
                            let b = ui_button("media-playback-start-symbolic", "Resume");
                            b.connect_clicked(move |_| store().resume(index));
                            b
                        };
                        row.add_suffix(&toggle);
                        let cancel = ui_button("process-stop-symbolic", "Cancel");
                        cancel.connect_clicked(move |_| store().cancel(index));
                        row.add_suffix(&cancel);
                        if let Some(id) = i.id.filter(|_| i.state == State::Running) {
                            running.borrow_mut().insert(id, Running { row: row.clone(), bar });
                        }
                    }
                    State::Failed => {
                        row.add_css_class("dim-label");
                        let again = ui_button("view-refresh-symbolic", "Try Again");
                        again.set_tooltip_text(Some(if i.received > 0 { "Go On" } else { "Try Again" }));
                        again.connect_clicked(move |_| store().resume(index));
                        row.add_suffix(&again);
                    }
                    State::Done if i.path.exists() => {
                        let show = ui_button("folder-open-symbolic", "Show in Folder");
                        let (path, w) = (i.path.clone(), parent_window.clone());
                        show.connect_clicked(move |_| launch(&path, true, w.clone()));
                        row.add_suffix(&show);
                        row.set_activatable(true);
                        row.set_tooltip_text(Some("Open"));
                        let (path, w) = (i.path.clone(), parent_window.clone());
                        row.connect_activated(move |_| launch(&path, false, w.clone()));
                    }
                    _ => row.add_css_class("dim-label"),
                }
                if !i.unfinished() {
                    let remove = ui_button("window-close-symbolic", "Remove from List");
                    remove.connect_clicked(move |_| store().remove(index));
                    row.add_suffix(&remove);
                }
                list.append(&row);
            }
        })
    };
    fill();
    let weak = Rc::downgrade(&fill);
    let r = running.clone();
    store().connect_changed(move |change| {
        let Some(fill) = weak.upgrade() else { return };
        if let Change::Progress(id) = change
            && let (Some(shown), Some(i)) = (r.borrow().get(&id), store().item(id))
        {
            shown.row.set_subtitle(&glib::markup_escape_text(&status(&i)));
            if i.total > 0 {
                shown.bar.set_fraction(fraction(&i));
            } else {
                shown.bar.pulse();
            }
            return;
        }
        fill();
    });
    // the closure lives as long as the dialog
    dialog.connect_closed(move |_| {
        let _ = &fill;
    });
    clear.connect_clicked(|_| store().clear());
    let w = parent_window.clone();
    folder.connect_clicked(move |_| {
        let dir = crate::prefs::Prefs::load().download_folder();
        let _ = std::fs::create_dir_all(&dir);
        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(&dir)));
        launcher.launch(w.as_ref(), None::<&gio::Cancellable>, |r| {
            if let Err(e) = r {
                log::warn!("cannot open the downloads folder: {e}");
            }
        });
    });
    dialog.present(Some(parent));
}

fn ui_button(icon: &str, tip: &str) -> gtk::Button {
    gtk::Button::builder().icon_name(icon).tooltip_text(tip).valign(gtk::Align::Center).css_classes(["flat"]).build()
}

/// The toolbar's Downloads button: shown once something downloads, and
/// highlighted while something does.
pub fn toolbar_button() -> gtk::Button {
    let button = gtk::Button::builder()
        .icon_name("folder-download-symbolic")
        .tooltip_text("Downloads")
        .action_name("win.downloads")
        .build();
    let sync = {
        let button = button.downgrade();
        move || {
            let Some(button) = button.upgrade() else { return };
            let s = store();
            button.set_visible(s.active());
            let n = s.running();
            if n > 0 {
                button.add_css_class("accent");
                button.set_tooltip_text(Some(&match n {
                    1 => "Downloads — 1 file downloading".to_string(),
                    n => format!("Downloads — {n} files downloading"),
                }));
            } else {
                button.remove_css_class("accent");
                button.set_tooltip_text(Some("Downloads"));
            }
        }
    };
    sync();
    store().connect_changed(move |change| {
        if change == Change::List {
            sync();
        }
    });
    button
}

#[cfg(test)]
mod tests {
    use super::*;

    fn progress(id: u32, received: i64, total: i64, state: DownloadState) -> DownloadProgress {
        DownloadProgress {
            id,
            url: "https://example.com/a.iso".into(),
            path: PathBuf::from("/nowhere/a.iso"),
            received,
            total,
            speed: 1000,
            state,
        }
    }

    #[test]
    fn keeps_downloads() {
        let dir = std::env::temp_dir().join(format!("surf-download-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("browser.sqlite");
        let d = Downloads::at(&path);
        let changes = Rc::new(RefCell::new(Vec::new()));
        let c = changes.clone();
        d.connect_changed(move |ch| c.borrow_mut().push(ch));
        d.start(7, "https://example.com/a.iso", Path::new("/nowhere/a.iso"), 4000);
        d.progress(&progress(7, 1000, 4000, DownloadState::Running));
        assert_eq!(
            status(&d.item(7).unwrap()),
            format!("{} of {} — {}/s, 3 s left", size(1000), size(4000), size(1000))
        );
        // reported before it starts: one entry
        d.progress(&progress(9, 0, -1, DownloadState::Running));
        d.start(9, "https://example.com/b.zip", Path::new("/nowhere/b.zip"), 70);
        assert_eq!((d.items().len(), d.item(9).unwrap().name().as_str()), (2, "b.zip"));
        d.progress(&progress(9, 70, 70, DownloadState::Cancelled));
        d.clear();
        changes.borrow_mut().clear();
        d.progress(&progress(7, 1000, 4000, DownloadState::Running));
        // one the engine started itself (Save Page of a file)
        d.progress(&progress(8, 10, -1, DownloadState::Running));
        assert_eq!(d.items().len(), 2);
        d.progress(&progress(8, 50, -1, DownloadState::Done));
        d.progress(&progress(7, 1000, 4000, DownloadState::Running));
        d.saved("https://example.com/", Path::new("/nowhere/page.mhtml"), 99);
        assert_eq!(d.running(), 1);
        // the browser quits while 7 runs
        let again = Downloads::at(&path);
        let states: Vec<State> = again.items().iter().map(|i| i.state).collect();
        assert_eq!(states, [State::Done, State::Done, State::Failed]);
        assert_eq!(again.items()[1].total, 50);
        assert!(again.items().iter().all(|i| i.id.is_none()));
        // a report after the end changes nothing
        d.progress(&progress(8, 10, -1, DownloadState::Running));
        assert_eq!((d.items().len(), d.running()), (3, 1));
        assert_eq!(
            changes.borrow().as_slice(),
            [Change::Progress(7), Change::List, Change::Progress(8), Change::List, Change::Progress(7), Change::List]
        );
        d.clear();
        assert_eq!(d.items().len(), 1);
        d.remove(0);
        assert_eq!(d.items().len(), 1, "a running download stays");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn pauses_and_fails_stay_unfinished() {
        let dir = std::env::temp_dir().join(format!("surf-download-pause-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("browser.sqlite");
        let d = Downloads::at(&path);
        d.start(1, "https://example.com/a.iso", Path::new("/nowhere/a.iso"), 4000);
        d.start(2, "https://example.com/b.iso", Path::new("/nowhere/b.iso"), 4000);
        d.progress(&progress(1, 1000, 4000, DownloadState::Paused));
        d.progress(&progress(2, 2000, 4000, DownloadState::Failed("The connection was lost".into())));
        assert_eq!(status(&d.item(1).unwrap()), format!("Paused — {} of {}", size(1000), size(4000)));
        assert_eq!(status(&d.item(2).unwrap()), "Failed: The connection was lost");
        // a failed one goes on when the engine resumes it
        d.progress(&progress(2, 2500, 4000, DownloadState::Running));
        assert_eq!(d.item(2).unwrap().state, State::Running);
        d.clear();
        assert_eq!(d.items().len(), 2, "unfinished ones stay on Clear List");
        // the browser quits: paused stays paused, running can go on later
        let again = Downloads::at(&path);
        let states: Vec<State> = again.items().iter().map(|i| i.state).collect();
        assert_eq!(states, [State::Failed, State::Paused]);
        assert_eq!(again.items()[0].error, "The browser was closed");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn imports_the_old_file() {
        let db = crate::db::open_or_memory(Path::new("/nonexistent/dir/x.sqlite"));
        import_json(
            &db,
            r#"[{"url": "https://e.example/new.iso", "path": "/d/new.iso", "received": 5, "total": 5, "state": "done", "started": 20},
                {"url": "https://e.example/old.iso", "path": "/d/old.iso", "received": 1, "total": 9, "state": "running", "started": 10}]"#,
        );
        let d = Downloads::with(Rc::new(db));
        let names: Vec<(String, State)> = d.items().iter().map(|i| (i.name(), i.state)).collect();
        assert_eq!(names, [("new.iso".to_string(), State::Done), ("old.iso".to_string(), State::Failed)]);
    }

    #[test]
    fn times() {
        assert_eq!(time_left(42), "42 s");
        assert_eq!(time_left(600), "10 min");
        assert_eq!(time_left(3 * 3600 + 120), "3 h 2 min");
    }
}
