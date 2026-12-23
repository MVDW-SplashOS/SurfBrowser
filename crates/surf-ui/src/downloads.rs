//! Downloads go through SplashOS Downloads (com.splashos.Downloads, its own
//! app and repo): its rules say where a file goes and whether to ask, its
//! window lists the downloads, and it fetches videos with yt-dlp. The
//! browser does the downloading of ordinary files itself and reports the
//! progress (Track, Progress), and stops, pauses and goes on when
//! Downloads sends Cancel, Pause and Resume.
//!
//! Torrents and Usenet are Downloads' too: a magnet link a page goes to,
//! and a .torrent or .nzb file the browser fetched (into its cache, with
//! the page's cookies), open in Downloads' New Download.
//!
//! Without Downloads (not installed, or not answering) files go to the
//! Downloads folder and pages can still be saved; videos cannot.
//!
//! Not on SplashOS the browser does it all itself: its settings say where
//! files go and whether to ask, its own Downloads dialog
//! ([`crate::download_list`]) lists them, and magnet links go to the
//! system's torrent app.
//!
//! Ctrl+S ([`save_page`]): Downloads says what the page can be saved as
//! (Detect) and where (Plan); the save dialog offers those as a choice
//! ("Save as: Video / Audio Only / Web Page, Single File / …").

// FileDialog has no choices ("Save as: Video / Web Page …"): the older
// FileChooserNative, through the portal, has.
#![allow(deprecated)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};
use surf_engine::{DownloadProgress, DownloadRequest, DownloadState, PageFormat, WebView};

pub const NAME: &str = "com.splashos.Downloads";
pub const PATH: &str = "/com/splashos/Downloads";
pub const IFACE: &str = "com.splashos.Downloads1";

/// What a page can be saved as: (id, label, extension).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub label: String,
    pub extension: String,
}

/// The parts of a running download the browser does itself.
#[derive(Default)]
struct Tracked {
    /// the engine's download id → Downloads' job id (None: Track not answered yet)
    jobs: HashMap<u32, Option<String>>,
    /// a path we chose for a download whose engine id is not known yet
    by_path: HashMap<PathBuf, Option<String>>,
    /// where the downloads we started ourselves go
    path_of: HashMap<u32, PathBuf>,
    /// the newest progress not yet sent (Track not answered, or throttled)
    pending: HashMap<u32, DownloadProgress>,
    last_sent: HashMap<u32, Instant>,
    /// .torrent and .nzb files being fetched for Downloads
    torrents: HashMap<u32, PathBuf>,
}

thread_local! {
    static STATE: RefCell<Tracked> = RefCell::default();
    static SUBSCRIPTIONS: RefCell<Vec<gio::SignalSubscriptionId>> = const { RefCell::new(Vec::new()) };
}

fn bus() -> Option<gio::DBusConnection> {
    gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>).ok()
}

/// Not on SplashOS: the browser keeps its own list.
fn local() -> bool {
    !crate::on_splashos()
}

/// Where a download goes, and whether to ask, when Downloads doesn't say.
fn local_plan() -> (PathBuf, bool) {
    let prefs = crate::prefs::Prefs::load();
    if local() { (prefs.download_folder(), prefs.download_ask()) } else { (downloads_dir(), false) }
}

/// Call Downloads (D-Bus starts it); `done` gets the reply. Not on SplashOS
/// there is no Downloads to call.
fn call(method: &str, args: glib::Variant, done: impl FnOnce(Result<glib::Variant, glib::Error>) + 'static) {
    if local() {
        return done(Err(glib::Error::new(gio::IOErrorEnum::NotSupported, "not SplashOS")));
    }
    let Some(conn) = bus() else {
        return done(Err(glib::Error::new(gio::IOErrorEnum::NotConnected, "no session bus")));
    };
    conn.call(
        Some(NAME),
        PATH,
        IFACE,
        method,
        Some(&args),
        None,
        gio::DBusCallFlags::NONE,
        // yt-dlp's first start takes a few seconds
        30_000,
        None::<&gio::Cancellable>,
        done,
    );
}

/// Install the download handler (once per process).
pub fn install() {
    surf_engine::set_download_handler(|view, request| on_download(view.as_ref(), request));
    surf_engine::set_download_observer(on_progress);
    surf_engine::set_scheme_handler(&["magnet"], |url| {
        // elsewhere: a link for another app (app_links.rs)
        if local() {
            return false;
        }
        log::info!("magnet link: to Downloads");
        open_in_downloads(url);
        true
    });
    if let Some(conn) = bus().filter(|_| !local()) {
        let subscribe = |signal: &str, f: fn(&glib::Variant)| {
            conn.signal_subscribe(
                Some(NAME),
                Some(IFACE),
                Some(signal),
                Some(PATH),
                None,
                gio::DBusSignalFlags::NONE,
                move |_, _, _, _, _, args| f(args),
            )
        };
        let ids = vec![
            subscribe("Cancel", |args| {
                let Some((job,)) = args.get::<(String,)>() else { return };
                if let Some(id) = engine_id(&job) {
                    log::info!("download {id}: cancelled in Downloads");
                    surf_engine::cancel_download(id);
                }
            }),
            subscribe("Pause", |args| {
                let Some((job,)) = args.get::<(String,)>() else { return };
                if let Some(id) = engine_id(&job) {
                    log::info!("download {id}: paused in Downloads");
                    surf_engine::pause_download(id);
                }
            }),
            subscribe("Resume", |args| {
                let Some((job, url, path, total)) = args.get::<(String, String, String, i64)>() else { return };
                resume_job(&job, &url, Path::new(&path), total);
            }),
        ];
        SUBSCRIPTIONS.with_borrow_mut(|s| *s = ids);
    }
}

/// The engine's download for Downloads' job.
fn engine_id(job: &str) -> Option<u32> {
    STATE.with_borrow(|s| s.jobs.iter().find(|(_, j)| j.as_deref() == Some(job)).map(|(e, _)| *e))
}

/// Downloads' Resume (or Try Again): go on with the download, also one
/// from an earlier run of the browser (asking the server for the rest).
fn resume_job(job: &str, url: &str, path: &Path, total: i64) {
    if let Some(id) = engine_id(job)
        && surf_engine::resume_download(id)
    {
        log::info!("download {id}: resumed in Downloads");
        return;
    }
    if url.is_empty() || !path.is_absolute() {
        return;
    }
    let id = surf_engine::continue_download(url, path, total);
    log::info!("download {id}: going on with {} for Downloads", path.display());
    STATE.with_borrow_mut(|s| {
        s.jobs.retain(|_, j| j.as_deref() != Some(job));
        s.jobs.insert(id, Some(job.to_string()));
    });
}

/// Open `address` (a magnet link, a file's path) in Downloads' New Download.
pub fn open_in_downloads(address: &str) {
    let uri = if address.starts_with('/') {
        glib::filename_to_uri(address, None).map(|u| u.to_string()).unwrap_or_default()
    } else {
        address.to_string()
    };
    let Some(conn) = bus() else { return };
    let args = (vec![uri], HashMap::<String, glib::Variant>::new()).to_variant();
    let local = address.starts_with('/').then(|| PathBuf::from(address));
    conn.call(
        Some(NAME),
        PATH,
        "org.freedesktop.Application",
        "Open",
        Some(&args),
        None,
        gio::DBusCallFlags::NONE,
        30_000,
        None::<&gio::Cancellable>,
        move |r| {
            let Err(e) = r else { return };
            log::warn!("cannot open in Downloads: {e}");
            // a .torrent or .nzb file then goes where downloads go, for another app
            if let Some(path) = local {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let dir = downloads_dir();
                let _ = std::fs::create_dir_all(&dir);
                let to = free_path(&dir, &name);
                // the cache may be on another file system
                if std::fs::rename(&path, &to).is_err() && std::fs::copy(&path, &to).is_ok() {
                    let _ = std::fs::remove_file(&path);
                }
                log::info!("{} is in {}", name, dir.display());
            }
        },
    );
}

/// Is this download for Downloads to open: a .torrent or .nzb file?
pub fn opens_in_downloads(name: &str, mime: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let mime = mime.to_ascii_lowercase();
    matches!(mime.as_str(), "application/x-bittorrent" | "application/x-nzb")
        || name.ends_with(".torrent")
        || name.ends_with(".nzb")
}

/// Fetch a .torrent or .nzb into the cache, then let Downloads ask what to do.
fn start_torrent(request: DownloadRequest, name: &str) {
    let dir = glib::user_cache_dir().join("surf-browser/torrents");
    let _ = std::fs::create_dir_all(&dir);
    let path = free_path(&dir, name);
    log::info!("download {}: a torrent, for Downloads", request.id);
    STATE.with_borrow_mut(|s| s.torrents.insert(request.id, path.clone()));
    request.save_to(&path);
}

/// Show the downloads: SplashOS Downloads' window, else the browser's
/// own dialog.
pub fn show_manager(parent: &gtk::Window) {
    if local() {
        return crate::download_list::show(parent);
    }
    call("Show", glib::Variant::tuple_from_iter(Vec::<glib::Variant>::new()), |r| {
        if let Err(e) = r {
            log::warn!("cannot show Downloads: {e}");
        }
    });
}

fn downloads_dir() -> PathBuf {
    glib::user_special_dir(glib::UserDirectory::Downloads).unwrap_or_else(|| glib::home_dir().join("Downloads"))
}

/// `dir/name`, or `dir/name (2).ext` when that is taken.
pub fn free_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    (2..).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| !p.exists()).expect("some number is free")
}

/// A file name from a page title: no slashes, not too long.
pub fn file_name(title: &str, url: &str, extension: &str) -> String {
    let mut stem: String = title
        .chars()
        .map(|c| if matches!(c, '/' | '\\' | '\0') || c.is_control() { '-' } else { c })
        .collect::<String>()
        .trim()
        .trim_start_matches('.')
        .to_string();
    if stem.is_empty() {
        stem = glib::Uri::parse(url, glib::UriFlags::NONE)
            .ok()
            .and_then(|u| u.host())
            .map(|h| h.to_string())
            .unwrap_or_else(|| "page".into());
    }
    if stem.chars().count() > 120 {
        stem = stem.chars().take(120).collect::<String>().trim_end().to_string();
    }
    if extension.is_empty() { stem } else { format!("{stem}.{extension}") }
}

/// `path` with its extension changed to `ext`, if it has another one of
/// `known`.
pub fn with_extension(path: &Path, ext: &str, known: &[String]) -> PathBuf {
    let current = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if current == ext {
        return path.to_path_buf();
    }
    if known.contains(&current) {
        return path.with_extension(ext);
    }
    let mut s = path.as_os_str().to_owned();
    s.push(format!(".{ext}"));
    PathBuf::from(s)
}

// ---- downloads the page starts ----------------------------------------------

fn on_download(view: Option<&WebView>, request: DownloadRequest) {
    let name = if request.suggested_name.is_empty() { "download".to_string() } else { request.suggested_name.clone() };
    if opens_in_downloads(&name, &request.mime) && bus().is_some() && !local() {
        return start_torrent(request, &name);
    }
    let args = (request.url.as_str(), request.page_url.as_str(), name.as_str(), request.mime.as_str()).to_variant();
    let parent = view.and_then(|v| v.root()).and_downcast::<gtk::Window>();
    call("Plan", args, move |r| {
        let (folder, ask) = match r.ok().and_then(|v| v.get::<(String, bool)>()) {
            Some((f, a)) => (PathBuf::from(f), a),
            None => local_plan(),
        };
        if !ask {
            let _ = std::fs::create_dir_all(&folder);
            let path = free_path(&folder, &name);
            return start(request, path);
        }
        let dialog = save_dialog(parent.as_ref(), "Save File", &folder, &name, &[]);
        let keep = dialog.clone();
        let request = RefCell::new(Some(request));
        dialog.connect_response(move |d, response| {
            let _keep = &keep;
            let Some(request) = request.borrow_mut().take() else { return };
            match d.file().and_then(|f| f.path()).filter(|_| response == gtk::ResponseType::Accept) {
                Some(path) => start(request, path),
                None => request.cancel(),
            }
        });
        dialog.show();
    });
}

/// Download `request` to `path` and tell Downloads.
fn start(request: DownloadRequest, path: PathBuf) {
    let id = request.id;
    STATE.with_borrow_mut(|s| s.jobs.insert(id, None));
    let args =
        (request.url.as_str(), request.page_url.as_str(), path.display().to_string(), request.total).to_variant();
    log::info!("download {id}: {} → {}", request.url, path.display());
    if local() {
        crate::download_list::store().start(id, &request.url, &path, request.total);
        request.save_to(&path);
        return;
    }
    request.save_to(&path);
    call("Track", args, move |r| {
        let job = r.ok().and_then(|v| v.get::<(String,)>()).map(|v| v.0);
        let pending = STATE.with_borrow_mut(|s| {
            if let Some(j) = s.jobs.get_mut(&id) {
                j.clone_from(&job);
            }
            s.pending.remove(&id)
        });
        if let Some(p) = pending {
            on_progress(&p);
        }
    });
}

fn on_progress(p: &DownloadProgress) {
    if local() {
        if p.state != DownloadState::Running {
            log::info!("download {}: {:?}", p.id, p.state);
        }
        return crate::download_list::store().progress(p);
    }
    if let Some(path) = STATE.with_borrow(|s| s.torrents.get(&p.id).cloned()) {
        if p.state.is_final() || matches!(p.state, DownloadState::Failed(_)) {
            STATE.with_borrow_mut(|s| s.torrents.remove(&p.id));
            match &p.state {
                DownloadState::Done => open_in_downloads(&path.display().to_string()),
                other => log::warn!("download {}: the torrent file: {other:?}", p.id),
            }
        }
        return;
    }
    let job = STATE.with_borrow_mut(|s| {
        if !s.jobs.contains_key(&p.id) {
            // one we started ourselves (WebView::download): known by its path
            let by_path = s.by_path.remove(&p.path);
            if by_path.is_some() {
                s.path_of.insert(p.id, p.path.clone());
            }
            s.jobs.insert(p.id, by_path.flatten());
        }
        s.jobs.get(&p.id).cloned().flatten()
    });
    // a failed one stays known: Downloads can ask to go on with it
    let finished = p.state.is_final();
    let changed = p.state != DownloadState::Running;
    let Some(job) = job else {
        // Track has not answered (or Downloads is missing): keep the newest
        STATE.with_borrow_mut(|s| s.pending.insert(p.id, p.clone()));
        if changed {
            log::info!("download {}: {:?}", p.id, p.state);
        }
        return;
    };
    // at most four reports a second, and always the last
    let now = Instant::now();
    let send =
        changed || STATE.with_borrow(|s| s.last_sent.get(&p.id).is_none_or(|t| now - *t >= Duration::from_millis(250)));
    if !send {
        return;
    }
    let state = match &p.state {
        DownloadState::Running => "running",
        DownloadState::Paused => "paused",
        DownloadState::Done => "done",
        DownloadState::Failed(_) => "failed",
        DownloadState::Cancelled => "cancelled",
    };
    STATE.with_borrow_mut(|s| {
        s.last_sent.insert(p.id, now);
        if finished {
            s.jobs.remove(&p.id);
            s.pending.remove(&p.id);
            s.last_sent.remove(&p.id);
            s.path_of.remove(&p.id);
        }
    });
    if changed {
        log::info!("download {}: {state}", p.id);
    }
    call("Progress", (job.as_str(), p.received, p.total, p.speed, state).to_variant(), |r| {
        if let Err(e) = r {
            log::debug!("Downloads did not take the progress: {e}");
        }
    });
}

// ---- Ctrl+S --------------------------------------------------------------------

fn local_choices(url: &str) -> Vec<Choice> {
    let c = |id: &str, label: &str, ext: &str| Choice { id: id.into(), label: label.into(), extension: ext.into() };
    let path = glib::Uri::parse(url, glib::UriFlags::NONE).map(|u| u.path().to_string()).unwrap_or_default();
    let last = path.rsplit('/').next().unwrap_or("");
    match last.rsplit_once('.') {
        Some((_, ext)) if !matches!(ext, "html" | "htm" | "php" | "asp" | "aspx" | "jsp") && !ext.is_empty() => {
            vec![c("file", &format!("File (.{ext})"), ext)]
        }
        _ => vec![c("page", "Web Page, Single File", "mhtml"), c("page-html", "Web Page, HTML Only", "html")],
    }
}

/// Save what the page shows: asks Downloads what that can be, then shows
/// the save dialog with those as a choice.
pub fn save_page(parent: &gtk::Window, view: &WebView) {
    let url = view.uri();
    if url.is_empty() || url == "about:blank" {
        return;
    }
    let (parent, view) = (parent.clone(), view.clone());
    call("Detect", (url.as_str(),).to_variant(), move |r| {
        let mut choices: Vec<Choice> = match r {
            Ok(v) => v
                .get::<(Vec<(String, String, String)>,)>()
                .map(|v| v.0.into_iter().map(|(id, label, extension)| Choice { id, label, extension }).collect())
                .unwrap_or_default(),
            Err(e) => {
                log::warn!("Downloads is not answering ({e}): saving the page only");
                local_choices(&url)
            }
        };
        if choices.is_empty() {
            choices = local_choices(&url);
        }
        let first = choices[0].clone();
        let name = if first.id == "file" {
            glib::Uri::parse(&url, glib::UriFlags::NONE)
                .ok()
                .and_then(|u| {
                    u.path()
                        .rsplit('/')
                        .next()
                        .map(|s| glib::Uri::unescape_string(s, None::<&str>).map_or(s.to_string(), |u| u.to_string()))
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| file_name(&view.title(), &url, &first.extension))
        } else {
            file_name(&view.title(), &url, &first.extension)
        };
        let kind_name = if first.id == "audio" { format!("x.{}", first.extension) } else { name.clone() };
        call("Plan", (url.as_str(), url.as_str(), kind_name.as_str(), "").to_variant(), move |r| {
            let folder = r
                .ok()
                .and_then(|v| v.get::<(String, bool)>())
                .map_or_else(|| local_plan().0, |(f, _)| PathBuf::from(f));
            let _ = std::fs::create_dir_all(&folder);
            let dialog = save_dialog(Some(&parent), "Save", &folder, &name, &choices);
            let keep = dialog.clone();
            dialog.connect_response(move |d, response| {
                let _keep = &keep;
                if response != gtk::ResponseType::Accept {
                    return;
                }
                let Some(path) = d.file().and_then(|f| f.path()) else { return };
                let chosen = d.choice("what").map(|c| c.to_string()).unwrap_or_else(|| choices[0].id.clone());
                let Some(choice) = choices.iter().find(|c| c.id == chosen).cloned() else { return };
                let known: Vec<String> = choices.iter().map(|c| c.extension.clone()).collect();
                let path = with_extension(&path, &choice.extension, &known);
                save_as(&view, &url, &choice.id, path);
            });
            dialog.show();
        });
    });
}

fn save_as(view: &WebView, url: &str, choice: &str, path: PathBuf) {
    log::info!("save {url} as {choice} → {}", path.display());
    match choice {
        "video" | "audio" => {
            call("Fetch", (url, choice, path.display().to_string()).to_variant(), |r| {
                if let Err(e) = r {
                    log::warn!("Downloads cannot fetch it: {e}");
                }
            });
        }
        "file" => {
            STATE.with_borrow_mut(|s| s.by_path.insert(path.clone(), None));
            let p = path.clone();
            call("Track", (url, url, path.display().to_string(), -1i64).to_variant(), move |r| {
                let job = r.ok().and_then(|v| v.get::<(String,)>()).map(|v| v.0);
                let pending = STATE.with_borrow_mut(|s| {
                    if let Some(j) = s.by_path.get_mut(&p) {
                        j.clone_from(&job);
                        return None;
                    }
                    // the download already reported: its engine id is known
                    let id = s.path_of.iter().find(|(_, path)| **path == p).map(|(id, _)| *id)?;
                    s.jobs.insert(id, job.clone());
                    s.pending.remove(&id)
                });
                if let Some(p) = pending {
                    on_progress(&p);
                }
            });
            view.download(url, &path);
        }
        _ => {
            let format = if choice == "page-html" { PageFormat::HtmlOnly } else { PageFormat::SingleFile };
            let (u, p) = (url.to_string(), path.clone());
            view.save_page(&path, format, move |r| {
                let (size, state) = match &r {
                    Ok(n) => (*n as i64, "done"),
                    Err(e) => {
                        log::warn!("cannot save {u}: {e}");
                        (0, "failed")
                    }
                };
                if r.is_err() {
                    return;
                }
                if local() {
                    return crate::download_list::store().saved(&u, &p, size);
                }
                // shown in Downloads like any other download
                call("Track", (u.as_str(), u.as_str(), p.display().to_string(), size).to_variant(), move |r| {
                    let Some((job,)) = r.ok().and_then(|v| v.get::<(String,)>()) else { return };
                    call("Progress", (job.as_str(), size, size, 0i64, state).to_variant(), |_| {});
                });
            });
        }
    }
}

fn save_dialog(
    parent: Option<&gtk::Window>,
    title: &str,
    folder: &Path,
    name: &str,
    choices: &[Choice],
) -> gtk::FileChooserNative {
    let d =
        gtk::FileChooserNative::new(Some(title), parent, gtk::FileChooserAction::Save, Some("_Save"), Some("_Cancel"));
    d.set_modal(true);
    let _ = d.set_current_folder(Some(&gio::File::for_path(folder)));
    d.set_current_name(name);
    if choices.len() > 1 {
        let options: Vec<(&str, &str)> = choices.iter().map(|c| (c.id.as_str(), c.label.as_str())).collect();
        d.add_choice("what", "Save as", &options);
        d.set_choice("what", &choices[0].id);
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(
            file_name("Rick Astley - Never Gonna Give You Up (Official Video)", "u", "mp4"),
            "Rick Astley - Never Gonna Give You Up (Official Video).mp4"
        );
        assert_eq!(file_name("a/b\\c", "u", "html"), "a-b-c.html");
        assert_eq!(file_name("  ", "https://example.com/x", "mhtml"), "example.com.mhtml");
        assert_eq!(file_name("...hidden", "u", ""), "hidden");
        assert_eq!(file_name(&"x".repeat(300), "u", "mp4").len(), 124);
    }

    #[test]
    fn extensions() {
        let known = ["mp4".to_string(), "m4a".to_string(), "mhtml".to_string(), "html".to_string()];
        assert_eq!(with_extension(Path::new("/d/Song.mp4"), "m4a", &known), Path::new("/d/Song.m4a"));
        assert_eq!(with_extension(Path::new("/d/Song.m4a"), "m4a", &known), Path::new("/d/Song.m4a"));
        assert_eq!(with_extension(Path::new("/d/v1.2 final"), "mp4", &known), Path::new("/d/v1.2 final.mp4"));
    }

    #[test]
    fn free_paths() {
        let dir = std::env::temp_dir().join(format!("surf-free-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(free_path(&dir, "a.pdf"), dir.join("a.pdf"));
        std::fs::write(dir.join("a.pdf"), "").unwrap();
        std::fs::write(dir.join("a (2).pdf"), "").unwrap();
        assert_eq!(free_path(&dir, "a.pdf"), dir.join("a (3).pdf"));
        std::fs::write(dir.join("README"), "").unwrap();
        assert_eq!(free_path(&dir, "README"), dir.join("README (2)"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn for_downloads() {
        assert!(opens_in_downloads("Debian.TORRENT", ""));
        assert!(opens_in_downloads("download", "application/x-bittorrent"));
        assert!(!opens_in_downloads("a.zip", "application/zip"));
        assert!(opens_in_downloads("Show{{pw}}.NZB", "") && opens_in_downloads("get", "application/x-nzb"));
    }

    #[test]
    fn without_downloads() {
        let ids = |u: &str| local_choices(u).into_iter().map(|c| c.id).collect::<Vec<_>>();
        assert_eq!(ids("https://example.com/"), ["page", "page-html"]);
        assert_eq!(ids("https://example.com/index.php"), ["page", "page-html"]);
        assert_eq!(ids("https://example.com/paper.pdf"), ["file"]);
    }

    #[test]
    fn a_page_without_a_name() {
        assert_eq!(file_name("", "about:blank", "html"), "page.html");
    }
}
