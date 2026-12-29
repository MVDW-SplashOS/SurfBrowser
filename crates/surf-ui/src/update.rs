//! Updates of the AppImage (on a distribution, its packages update Surf).
//!
//! Every build replaces the AppImage of the release on GitHub, also under
//! the same version. One is new when it was put there after this file was
//! written and its checksum differs. It is downloaded next to the running
//! one, compared with the checksum GitHub gives, and renamed over it: the
//! same path, so desktop files and the default browser stay right, and the
//! running Surf keeps the old image until it restarts.

use std::cell::RefCell;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use adw::prelude::*;
use gtk::{gio, glib};
use serde_json::Value;

use crate::http;

use crate::{appimage, background};

const RELEASES: &str = "https://api.github.com/repos/MVDW-SplashOS/SurfBrowser/releases?per_page=100";
/// Downloads come from here, whatever the list says.
const DOWNLOADS: &str = "https://github.com/MVDW-SplashOS/SurfBrowser/releases/download/";
const NAME: &str = "Surf-x86_64.AppImage";
/// The first check after a start, and the time between them.
const FIRST: u32 = 30;
const EVERY: u32 = 10 * 60;

#[derive(Debug, Clone, PartialEq)]
struct Image {
    url: String,
    sha256: String,
    size: u64,
    /// When it was put there (Unix time).
    time: i64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Wanted {
    Never,
    /// Ask, with a bar in the window.
    Ask,
    Install,
}

#[derive(Debug, Clone, PartialEq)]
enum State {
    Nothing,
    Found(Image),
    Downloading(u8),
    /// In place: the next start is the new one.
    Installed,
    Failed(String),
}

thread_local! {
    static STATE: RefCell<State> = const { RefCell::new(State::Nothing) };
    /// The checksum of one that could not be installed: not downloaded
    /// again and again by itself.
    static REFUSED: RefCell<Option<String>> = const { RefCell::new(None) };
    /// What the user closed the bar on: not shown again.
    static CLOSED: RefCell<Option<State>> = const { RefCell::new(None) };
    static LISTENERS: RefCell<Vec<Rc<dyn Fn()>>> = const { RefCell::new(Vec::new()) };
}

fn set(state: State) {
    STATE.set(state);
    tell();
}

fn tell() {
    let listeners: Vec<_> = LISTENERS.with_borrow(|l| l.clone());
    for f in listeners {
        f();
    }
}

/// The user closed the bar, in all windows: it comes back when there is
/// something else to say (a newer version, the end of the download), or when
/// the user looks for updates.
pub(crate) fn close() {
    let state = STATE.with_borrow(Clone::clone);
    if let State::Failed(_) = state {
        // (the next check finds it again)
        return set(State::Nothing);
    }
    CLOSED.set(Some(state));
    tell();
}

fn closed(state: &State) -> bool {
    CLOSED.with_borrow(|closed| match (closed, state) {
        (Some(State::Downloading(_)), State::Downloading(_)) => true,
        (closed, state) => closed.as_ref() == Some(state),
    })
}

/// The AppImage to start at a restart, once it was updated.
pub fn installed() -> Option<PathBuf> {
    appimage::image().filter(|_| STATE.with_borrow(|s| *s == State::Installed))
}

/// The newest AppImage in GitHub's list of releases.
fn newest(releases: &Value) -> Option<Image> {
    let assets = releases.as_array()?.iter().filter(|r| r["draft"] != true).filter_map(|r| r["assets"].as_array());
    let images = assets.flatten().filter(|a| a["name"] == NAME && a["state"] == "uploaded").filter_map(|a| {
        let time = glib::DateTime::from_iso8601(a["updated_at"].as_str()?, None).ok()?.to_unix();
        let url = a["browser_download_url"].as_str().filter(|u| u.starts_with(DOWNLOADS))?.to_string();
        let sha256 = a["digest"].as_str()?.strip_prefix("sha256:")?.to_lowercase();
        Some(Image { url, sha256, size: a["size"].as_u64()?, time })
    });
    images.max_by_key(|i| i.time)
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut context = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buffer = vec![0; 1 << 20];
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(hex(context.finish().as_ref())),
            n => context.update(&buffer[..n]),
        }
    }
}

fn agent(whole: u64) -> http::Agent {
    http::agent(http::Timeouts { connect: Some(20), read: Some(60), whole: Some(whole) }, Some("Surf"))
}

/// A newer AppImage than `image`, if there is one.
fn look(image: &Path) -> Result<Option<Image>, String> {
    let Some(new) = published()? else { return Ok(None) };
    let written = std::fs::metadata(image).and_then(|m| m.modified()).map_err(|e| e.to_string())?;
    let written = written.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    if new.time <= written {
        return Ok(None);
    }
    // (read the 200 MB once, not at every check)
    static OWN: Mutex<Option<(i64, String)>> = Mutex::new(None);
    let mut own = OWN.lock().map_err(|e| e.to_string())?;
    if own.as_ref().is_none_or(|(at, _)| *at != written) {
        *own = Some((written, sha256(image).map_err(|e| e.to_string())?));
    }
    Ok(own.as_ref().is_some_and(|(_, sum)| *sum != new.sha256).then_some(new))
}

/// The AppImage GitHub has now. An unchanged list is not sent again, nor
/// counted in the 60 questions an hour GitHub answers an address.
fn published() -> Result<Option<Image>, String> {
    static LAST: Mutex<Option<(String, Option<Image>)>> = Mutex::new(None);
    let mut last = LAST.lock().map_err(|e| e.to_string())?;
    let headers: Vec<_> = last.iter().map(|(tag, _)| ("If-None-Match", tag.as_str())).collect();
    let response = http::get(&agent(60), RELEASES, &headers)?;
    if response.status().as_u16() == 304 {
        return Ok(last.as_ref().and_then(|(_, image)| image.clone()));
    }
    let tag = response.headers().get("ETag").and_then(|v| v.to_str().ok()).map(str::to_string);
    let mut body = Vec::new();
    http::reader(response).take(32 << 20).read_to_end(&mut body).map_err(|e| e.to_string())?;
    let releases: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    let image = newest(&releases);
    *last = tag.map(|tag| (tag, image.clone()));
    Ok(image)
}

/// Downloads `new` over `image`; `done` counts the bytes. Every build
/// replaces the one before, so what was found earlier may be gone: the list
/// is read again (GitHub's answer can be a minute old).
fn install(image: &Path, new: &Image, done: &AtomicU64) -> Result<(), String> {
    let now = look(image)?;
    let new = now.as_ref().unwrap_or(new);
    let part = image.with_extension("AppImage.part");
    let result = download(&part, new, done).and_then(|()| {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(image).map_or(0o755, |m| m.permissions().mode() & 0o777 | 0o100);
        std::fs::set_permissions(&part, std::fs::Permissions::from_mode(mode))
            .and_then(|()| std::fs::rename(&part, image))
            .map_err(|e| e.to_string())
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

fn download(part: &Path, new: &Image, done: &AtomicU64) -> Result<(), String> {
    let mut file = std::fs::File::create(part).map_err(|e| format!("{}: {e}", part.display()))?;
    let response = http::get(&agent(6 * 3600), &new.url, &[])?;
    let mut reader = http::reader(response).take(new.size + 1);
    let mut context = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buffer = vec![0; 1 << 18];
    loop {
        let n = reader.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        context.update(&buffer[..n]);
        file.write_all(&buffer[..n]).map_err(|e| e.to_string())?;
        done.fetch_add(n as u64, Ordering::Relaxed);
    }
    if hex(context.finish().as_ref()) != new.sha256 {
        return Err("the download is not complete".into());
    }
    file.sync_all().map_err(|e| e.to_string())
}

/// Looks for a newer AppImage now and then; `wanted` is asked each time.
pub fn start(wanted: impl Fn() -> Wanted + 'static) {
    if appimage::image().is_none() {
        return;
    }
    let wanted = Rc::new(wanted);
    let w = wanted.clone();
    background::after(FIRST, move || check(&w));
    background::every(EVERY, move || check(&wanted));
}

fn check(wanted: &Rc<impl Fn() -> Wanted + 'static>) {
    if wanted() != Wanted::Never {
        let wanted = wanted.clone();
        look_again(move || wanted(), false, |_| {});
    }
}

/// What came of a check.
#[derive(Debug, Clone, PartialEq)]
enum Checked {
    /// No AppImage: the distribution updates Surf.
    Packaged,
    Newest,
    /// The bar in the windows offers it, or says how far it is.
    New,
    Failed(String),
}

fn busy() -> bool {
    STATE.with_borrow(|s| matches!(s, State::Downloading(_) | State::Installed))
}

/// `asked`: by the user, who may try again what failed before.
fn look_again(wanted: impl Fn() -> Wanted + 'static, asked: bool, done: impl FnOnce(Checked) + 'static) {
    let Some(image) = appimage::image() else { return done(Checked::Packaged) };
    if asked && CLOSED.take().is_some() {
        tell();
    }
    if busy() {
        return done(Checked::New);
    }
    glib::spawn_future_local(async move {
        let found = gio::spawn_blocking(move || look(&image)).await.unwrap_or_else(|_| Err("the check stopped".into()));
        // (another check was faster, and its download runs)
        if busy() {
            return done(Checked::New);
        }
        done(match found {
            Ok(Some(new)) => {
                let found = State::Found(new.clone());
                let refused = !asked && REFUSED.with_borrow(|r| r.as_ref() == Some(&new.sha256));
                let install = wanted() == Wanted::Install && !refused;
                if STATE.with_borrow(|s| *s != found) || (asked && install) {
                    log::info!("update: a new AppImage, {}", new.sha256);
                    if install { fetch(new) } else { set(found) }
                }
                Checked::New
            }
            Ok(None) => {
                log::debug!("update: this AppImage is the newest");
                if STATE.with_borrow(|s| *s != State::Nothing) {
                    set(State::Nothing);
                }
                Checked::Newest
            }
            Err(e) => {
                log::warn!("update: cannot look for a new AppImage: {e}");
                Checked::Failed(e)
            }
        });
    });
}

/// Told whether all filter lists came.
pub type ListsCame = Box<dyn FnOnce(bool)>;
/// Fetches the filter lists.
pub type FetchLists = Box<dyn FnOnce(ListsCame)>;

/// "Check for Updates": looks now, whatever the settings say about looking
/// by itself, for a new Surf and new filter lists (`lists`: none with content
/// blocking off), and says what came of it.
pub fn check_now(parent: Option<&gtk::Window>, wanted: impl Fn() -> Wanted + 'static, lists: Option<FetchLists>) {
    let dialog = adw::AlertDialog::new(Some("Check for Updates"), Some("Checking…"));
    dialog.add_response("close", "Close");
    dialog.present(parent);
    // the two answers, in any order
    type Answers = (Option<Checked>, Option<Option<bool>>);
    let answers: Rc<RefCell<Answers>> = Rc::default();
    let weak = dialog.downgrade();
    let show = Rc::new(move |answers: &Answers| {
        if let (Some(dialog), (Some(surf), Some(lists))) = (weak.upgrade(), answers) {
            dialog.set_body(&summary(surf, *lists));
        }
    });
    let (a, s) = (answers.clone(), show.clone());
    look_again(wanted, true, move |surf| {
        a.borrow_mut().0 = Some(surf);
        s(&a.borrow());
    });
    let listed = move |all: Option<bool>| {
        answers.borrow_mut().1 = Some(all);
        show(&answers.borrow());
    };
    match lists {
        Some(fetch) => fetch(Box::new(move |all| listed(Some(all)))),
        None => listed(None),
    }
}

fn summary(surf: &Checked, lists: Option<bool>) -> String {
    let surf = match surf {
        Checked::Packaged => "Surf is updated together with your system.".to_string(),
        Checked::Newest => "Surf is up to date.".to_string(),
        Checked::New => "There is a new version of Surf: see the bar at the top of the window.".to_string(),
        Checked::Failed(e) => format!("Could not look for a new version of Surf: {e}"),
    };
    let lists = match lists {
        Some(true) => "The filter lists are up to date.",
        Some(false) => "Some filter lists could not be fetched. The ones you had stay in use.",
        None => return surf,
    };
    format!("{surf}\n\n{lists}")
}

fn fetch(new: Image) {
    let Some(image) = appimage::image() else { return };
    CLOSED.set(None);
    set(State::Downloading(0));
    let done = Arc::new(AtomicU64::new(0));
    let (count, size) = (done.clone(), new.size.max(1));
    let sum = new.sha256.clone();
    glib::timeout_add_local(Duration::from_millis(500), move || {
        if !STATE.with_borrow(|s| matches!(s, State::Downloading(_))) {
            return glib::ControlFlow::Break;
        }
        let percent = State::Downloading((count.load(Ordering::Relaxed) * 100 / size).min(100) as u8);
        if STATE.with_borrow(|s| *s != percent) {
            set(percent);
        }
        glib::ControlFlow::Continue
    });
    glib::spawn_future_local(async move {
        let result = gio::spawn_blocking(move || install(&image, &new, &done)).await;
        set(match result.unwrap_or_else(|_| Err("the download stopped".into())) {
            Ok(()) => {
                log::info!("update: installed, used from the next start");
                State::Installed
            }
            Err(e) => {
                log::warn!("update: {e}");
                REFUSED.set(Some(sum));
                State::Failed(e)
            }
        });
    });
}

/// The bar in a window: a new version, its download, the restart.
pub fn banner() -> adw::Banner {
    let banner = adw::Banner::new("");
    let weak = banner.downgrade();
    let show = move || {
        let Some(banner) = weak.upgrade() else { return };
        let state = STATE.with_borrow(Clone::clone);
        if closed(&state) {
            return banner.set_revealed(false);
        }
        let (title, button) = match &state {
            State::Nothing => return banner.set_revealed(false),
            State::Found(new) => {
                (format!("A new version of Surf is available ({} MB)", new.size / 1_000_000), Some("Update"))
            }
            State::Downloading(percent) => (format!("Downloading the new version of Surf: {percent}%"), None),
            State::Installed => ("Surf is updated. Restart it to use the new version".to_string(), Some("Restart")),
            State::Failed(e) => (format!("Surf could not be updated: {e}"), None),
        };
        banner.set_title(&glib::markup_escape_text(&title));
        banner.set_button_label(button);
        banner.set_revealed(true);
    };
    show();
    LISTENERS.with_borrow_mut(|l| l.push(Rc::new(show)));
    banner.connect_button_clicked(|banner| match STATE.with_borrow(Clone::clone) {
        State::Found(new) => fetch(new),
        State::Installed => {
            let _ = banner.activate_action(crate::extensions::RESTART_ACTION, None);
        }
        State::Nothing | State::Downloading(_) | State::Failed(_) => {}
    });
    banner
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Asks GitHub.
    #[test]
    #[ignore]
    fn an_unchanged_list_is_kept() {
        let first = published().unwrap().unwrap();
        assert!(first.url.ends_with(NAME));
        assert_eq!(published().unwrap(), Some(first));
        let first = http::get(&agent(60), RELEASES, &[]).unwrap();
        let tag = first.headers().get("ETag").unwrap().to_str().unwrap().to_string();
        assert_eq!(http::get(&agent(60), RELEASES, &[("If-None-Match", &tag)]).unwrap().status().as_u16(), 304);
        // an old file that is not the newest
        let old = std::env::temp_dir().join(format!("surf-old-{}", std::process::id()));
        let file = std::fs::File::create(&old).unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000_000)).unwrap();
        assert!(look(&old).unwrap().is_some() && look(&old).unwrap().is_some());
        std::fs::remove_file(&old).unwrap();
    }

    fn asset(name: &str, tag: &str, at: &str) -> Value {
        json!({"name": name, "state": "uploaded", "size": 5, "updated_at": at, "digest": "sha256:AB",
               "browser_download_url": format!("{DOWNLOADS}{tag}/{name}")})
    }

    #[test]
    fn finds_the_newest() {
        let releases = json!([
            {"draft": false, "assets": [asset("cef.tar.bz2", "cef-1", "2026-12-21T00:00:00Z")]},
            {"draft": false, "assets": [asset(NAME, "v0.3.0", "2026-12-20T11:30:30Z"), {"name": NAME}]},
            {"draft": true, "assets": [asset(NAME, "v0.5.0", "2026-12-25T00:00:00Z")]},
            {"draft": false, "assets": [asset(NAME, "v0.2.0", "2026-12-01T00:00:00Z")]},
        ]);
        let new = newest(&releases).unwrap();
        assert_eq!((new.sha256.as_str(), new.time), ("ab", 1_797_766_230));
        assert!(new.url.ends_with("v0.3.0/Surf-x86_64.AppImage"));
        let mut other = asset(NAME, "v1", "2026-12-20T11:30:30Z");
        other["browser_download_url"] = json!("https://example.com/Surf-x86_64.AppImage");
        assert_eq!(newest(&json!([{"assets": [other]}])), None);
        assert_eq!(newest(&json!({"message": "rate limit"})), None);
    }

    #[test]
    fn what_a_check_says() {
        assert_eq!(summary(&Checked::Newest, None), "Surf is up to date.");
        let both = summary(&Checked::New, Some(true));
        assert!(both.contains("new version") && both.contains("lists are up to date"));
        let failed = summary(&Checked::Failed("no network".into()), Some(false));
        assert!(failed.contains("no network") && failed.contains("could not be fetched"));
        assert!(summary(&Checked::Packaged, None).contains("your system"));
    }

    #[gtk::test]
    fn what_the_banner_says() {
        adw::init().unwrap();
        let banner = banner();
        assert!(!banner.is_revealed());
        let new = Image { url: String::new(), sha256: "ab".into(), size: 5_000_000, time: 0 };
        for (state, words, button) in [
            (State::Found(new), "(5 MB)", true),
            (State::Downloading(7), "7%", false),
            (State::Installed, "is updated", true),
            (State::Failed("no <room>".into()), "no &lt;room&gt;", false),
        ] {
            set(state);
            assert!(banner.is_revealed() && banner.title().contains(words), "{}", banner.title());
            assert_eq!(banner.button_label().is_some_and(|l| !l.is_empty()), button);
        }
        // seen: gone
        close();
        assert!(!banner.is_revealed());
        banner.emit_by_name::<()>("button-clicked", &[]);
        // closed: until there is something else to say
        let found = |sum: &str| State::Found(Image { url: String::new(), sha256: sum.into(), size: 5, time: 0 });
        for (state, same, other) in
            [(found("a"), found("a"), found("b")), (State::Downloading(7), State::Downloading(8), State::Installed)]
        {
            set(state);
            close();
            assert!(!banner.is_revealed());
            set(same);
            assert!(!banner.is_revealed());
            set(other);
            assert!(banner.is_revealed());
        }
        set(State::Nothing);
        banner.emit_by_name::<()>("button-clicked", &[]);
        assert!(installed().is_none());
    }
}
