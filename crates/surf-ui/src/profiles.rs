//! Profiles, as Chrome's: people (or uses) with their own bookmarks,
//! history, passwords, cookies, extensions and settings. Each profile is a
//! Surf process of its own (`--profile=ID`), as Chromium can open one
//! profile folder per process; a window of another profile opens that
//! process, or a window in it when it runs. Guest windows (`--guest`) are a
//! profile that is deleted when they close.
//!
//! The first profile keeps Surf's folders as they were; the others live in
//! `profiles/ID` inside them. What belongs to the computer and not to a
//! person stays shared: filter lists, dangerous site lists, translation
//! models, the GPU's state, Tor.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use gtk::prelude::*;
use gtk::{gio, glib};
use serde::{Deserialize, Serialize};
use surf_extensions::json_file;

/// This process's profile: None for the first one.
static CURRENT: OnceLock<Option<String>> = OnceLock::new();

const GUEST: &str = "guest";
/// The sign-in window's (surf-browser's sign_in.rs): it never sees the
/// person's own cookies, and is deleted when it closes.
const SIGN_IN: &str = "signin";

/// The argument of a Surf that restarted itself.
pub const RESTARTED: &str = "--restarted";

/// Reads `--profile=ID` or `--guest` from the arguments; before anything
/// opens a profile's files.
pub fn init(args: &[String]) {
    let id = if args.iter().any(|a| a.starts_with("--sign-in=")) {
        Some(SIGN_IN.to_string())
    } else if args.iter().any(|a| a == "--guest") {
        Some(GUEST.to_string())
    } else {
        args.iter().find_map(|a| a.strip_prefix("--profile=")).filter(|id| valid_id(id)).map(str::to_string)
    };
    let _ = CURRENT.set(id);
}

/// Makes Surf's folders ready, before anything opens a profile's files (and
/// after SplashBrowser's were moved: it moves nothing to a folder that is
/// there).
pub fn prepare(args: &[String]) {
    // the history, open tabs, bookmarks and the log (with addresses in it)
    // are nobody else's to read
    for dir in [Some(shared_data_dir()), Some(shared_cache_dir()), state_dir()].into_iter().flatten() {
        if let Err(e) = private_dir(&dir) {
            eprintln!("surf-browser: others may be able to read {}: {e}", dir.display());
        }
    }
    // a guest starts empty (one that crashed left its files); not when it
    // restarts, nor when this only opens a window in the one that runs
    if is_guest() && !in_use(GUEST) && !args.iter().any(|a| a == RESTARTED) {
        remove_guest();
    }
    if current() == Some(SIGN_IN) && !in_use("sign-in") {
        end_sign_in();
    }
}

/// Makes a folder only this user can open, whether it is new or not.
fn private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let mode = std::fs::metadata(dir)?.permissions().mode();
    if mode & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode & 0o700))?;
    }
    Ok(())
}

/// Whether another process uses this temporary profile. If not, this one
/// does from now on, until it ends (however it ends).
fn in_use(name: &str) -> bool {
    static HELD: Mutex<Vec<File>> = Mutex::new(Vec::new());
    let dir = shared_cache_dir();
    let file = std::fs::create_dir_all(&dir).and_then(|()| File::create(dir.join(format!("{name}.lock"))));
    let locked = file.map_err(TryLockError::Error).and_then(|f| f.try_lock().map(|()| f));
    match locked {
        Ok(file) => {
            HELD.lock().unwrap_or_else(|e| e.into_inner()).push(file);
            false
        }
        Err(TryLockError::WouldBlock) => true,
        Err(TryLockError::Error(e)) => {
            eprintln!("surf-browser: {name}.lock: {e}");
            false
        }
    }
}

/// An id is a folder name and a part of the application id.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id.chars().all(|c| c.is_ascii_alphanumeric())
        && id != "default"
        && id != SIGN_IN
}

/// This process's profile id (None: the first profile).
pub fn current() -> Option<&'static str> {
    CURRENT.get().and_then(Option::as_deref)
}

pub fn is_guest() -> bool {
    current() == Some(GUEST)
}

/// Surf's folder in `base` (data, cache): shared by all profiles.
fn shared(base: PathBuf) -> PathBuf {
    // (tests leave the files of whoever runs them alone)
    let tests = || std::env::temp_dir().join(format!("surf-ui-tests-{}", std::process::id()));
    let base = if cfg!(test) { tests().join(base.file_name().expect("a name")) } else { base };
    base.join("surf-browser")
}

/// Where the profile keeps its data.
pub fn data_dir() -> PathBuf {
    match current() {
        None => shared_data_dir(),
        Some(GUEST) => shared_cache_dir().join("guest/data"),
        Some(SIGN_IN) => shared_cache_dir().join("sign-in/data"),
        Some(id) => shared_data_dir().join("profiles").join(id),
    }
}

/// Where the profile keeps its cache.
pub fn cache_dir() -> PathBuf {
    match current() {
        None => shared_cache_dir(),
        Some(GUEST) => shared_cache_dir().join("guest/cache"),
        Some(SIGN_IN) => shared_cache_dir().join("sign-in/cache"),
        Some(id) => shared_cache_dir().join("profiles").join(id),
    }
}

/// `$XDG_DATA_HOME/surf-browser`: the first profile's, and the shared data.
pub fn shared_data_dir() -> PathBuf {
    shared(glib::user_data_dir())
}

/// `$XDG_CACHE_HOME/surf-browser`.
pub fn shared_cache_dir() -> PathBuf {
    shared(glib::user_cache_dir())
}

/// `$XDG_STATE_HOME/surf-browser`: the logs.
pub fn state_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(shared(base))
}

/// The settings file of a profile other than the first (whose settings are
/// SplashOS's, in Settings → Apps).
pub fn settings_file() -> Option<PathBuf> {
    current().map(|_| data_dir().join("settings.json"))
}

/// The application id: one running Surf per profile.
pub fn app_id() -> String {
    match current() {
        None => crate::APP_ID.to_string(),
        Some(id) => format!("{}.Profile_{id}", crate::APP_ID),
    }
}

/// The keyring attribute that keeps profiles' passwords apart (none for the
/// first profile, whose passwords are those saved before profiles).
pub fn keyring_attribute() -> Option<(&'static str, &'static str)> {
    current().map(|id| ("surf-profile", id))
}

/// Whether a keyring item with `attributes` is this profile's.
pub fn owns(attributes: &std::collections::HashMap<String, String>) -> bool {
    attributes.get("surf-profile").map(String::as_str) == current()
}

/// The attributes to look for this profile's items with.
pub fn keyring_search(schema: &str) -> Vec<(&str, &str)> {
    let mut a = vec![("xdg:schema", schema)];
    a.extend(keyring_attribute());
    a
}

fn remove_guest() {
    remove_temporary(GUEST);
}

/// The sign-in window closed: its profile goes.
pub fn end_sign_in() {
    if current() == Some(SIGN_IN) {
        remove_temporary("sign-in");
    }
}

fn remove_temporary(name: &str) {
    let dir = shared_cache_dir().join(name);
    if let Err(e) = std::fs::remove_dir_all(&dir)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("surf-browser: {}: {e}", dir.display());
    }
}

/// A guest window closed for good: its profile goes.
pub fn end_guest() {
    if is_guest() {
        remove_guest();
    }
}

// ---- the list --------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    /// None: the first profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
}

fn list_file() -> PathBuf {
    shared_data_dir().join("profiles.json")
}

/// The profiles there are folders of, for when the list is damaged: a new
/// profile must not get the folder of one that is there.
fn found() -> Vec<Profile> {
    let Ok(folders) = std::fs::read_dir(shared_data_dir().join("profiles")) else { return Vec::new() };
    let mut ids: Vec<_> =
        folders.flatten().filter(|f| f.path().is_dir()).map(|f| f.file_name().to_string_lossy().into_owned()).collect();
    ids.sort();
    ids.into_iter().map(|id| Profile { name: format!("Profile {id}"), id: Some(id) }).collect()
}

/// The profiles, the first one first (named "Personal" until renamed).
pub fn list() -> Vec<Profile> {
    let mut list: Vec<Profile> = match json_file::read(&list_file()) {
        Ok(list) => list.unwrap_or_default(),
        Err(e) => {
            log::warn!("profiles: {e}");
            found()
        }
    };
    list.retain(|p| p.id.as_deref().is_none_or(valid_id));
    if !list.iter().any(|p| p.id.is_none()) {
        list.insert(0, Profile { id: None, name: "Personal".into() });
    }
    list
}

fn save(list: &Vec<Profile>) -> Result<(), String> {
    json_file::write(&list_file(), list)
}

/// This process's profile's name.
pub fn current_name() -> String {
    if is_guest() {
        return "Guest".into();
    }
    list().into_iter().find(|p| p.id.as_deref() == current()).map(|p| p.name).unwrap_or_else(|| "Profile".into())
}

/// A new id: the lowest "pN" not taken.
fn new_id(list: &[Profile]) -> String {
    (2..).map(|n| format!("p{n}")).find(|id| !list.iter().any(|p| p.id.as_deref() == Some(id))).expect("an id")
}

/// Adds a profile; its id.
pub fn add(name: &str) -> Result<String, String> {
    let mut list = list();
    let id = new_id(&list);
    list.push(Profile { id: Some(id.clone()), name: name.trim().to_string() });
    save(&list)?;
    Ok(id)
}

pub fn rename(id: Option<&str>, name: &str) -> Result<(), String> {
    let mut list = list();
    let p = list.iter_mut().find(|p| p.id.as_deref() == id).ok_or("no such profile")?;
    p.name = name.trim().to_string();
    save(&list)
}

/// Whether a profile's Surf runs now (it owns its application id).
pub fn running(id: Option<&str>) -> bool {
    let name = match id {
        None => crate::APP_ID.to_string(),
        Some(id) => format!("{}.Profile_{id}", crate::APP_ID),
    };
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>) else { return false };
    bus.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        Some(&(name,).to_variant()),
        Some(glib::VariantTy::new("(b)").expect("type")),
        gio::DBusCallFlags::NONE,
        1000,
        None::<&gio::Cancellable>,
    )
    .ok()
    .and_then(|v| v.get::<(bool,)>())
    .is_some_and(|(b,)| b)
}

/// Deletes a profile other than the first, with all it keeps (its
/// passwords in the keyring go by `done`'s caller). Not while it runs.
pub fn remove(id: &str) -> Result<(), String> {
    if !valid_id(id) || id == GUEST {
        return Err("not a profile that can be deleted".into());
    }
    if running(Some(id)) {
        return Err("Close its windows first".into());
    }
    let mut list = list();
    list.retain(|p| p.id.as_deref() != Some(id));
    save(&list)?;
    for dir in [shared_data_dir().join("profiles").join(id), shared_cache_dir().join("profiles").join(id)] {
        if let Err(e) = std::fs::remove_dir_all(&dir)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(format!("{}: {e}", dir.display()));
        }
    }
    Ok(())
}

/// Opens a window of a profile (None: the first; Some("guest"): a guest
/// window): in this process for its own, else by starting Surf for it (a
/// running one opens a window).
pub fn open(id: Option<&str>) {
    if id == current() && !is_guest() {
        if let Some(app) = gio::Application::default() {
            app.activate();
        }
        return;
    }
    // an AppImage runs from a mount that goes when it ends: the image itself
    let exe = std::env::var_os("APPIMAGE").map(PathBuf::from).or_else(|| std::env::current_exe().ok());
    let Some(exe) = exe else { return };
    let mut command = std::process::Command::new(exe);
    match id {
        None => {}
        Some(GUEST) => {
            command.arg("--guest");
        }
        Some(id) => {
            command.arg(format!("--profile={id}"));
        }
    }
    // (not this one's log)
    command.env_remove("SURF_PROFILE_DIR");
    match command.spawn() {
        Ok(child) => {
            log::info!("profiles: opened {} (process {})", id.unwrap_or("the first profile"), child.id());
            // reaped when it ends
            std::thread::spawn(move || {
                let mut child = child;
                let _ = child.wait();
            });
        }
        Err(e) => log::warn!("profiles: cannot start Surf for {id:?}: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids() {
        assert!(valid_id("p2") && valid_id("guest"));
        assert!(!valid_id("") && !valid_id("../x") && !valid_id("a.b") && !valid_id("default"));
        let list =
            vec![Profile { id: None, name: "Personal".into() }, Profile { id: Some("p2".into()), name: "Work".into() }];
        assert_eq!(new_id(&list), "p3");
        assert_eq!(new_id(&list[..1]), "p2");
        let json = serde_json::to_string(&list).unwrap();
        assert_eq!(json, r#"[{"name":"Personal"},{"id":"p2","name":"Work"}]"#);
    }

    #[test]
    fn private_folders() {
        use std::os::unix::fs::PermissionsExt;
        let top = std::env::temp_dir().join(format!("surf-private-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let mode = |dir: &Path| std::fs::metadata(dir).unwrap().permissions().mode() & 0o777;
        let dir = top.join("new");
        private_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        // one from before
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        private_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        std::fs::write(top.join("file"), "").unwrap();
        assert!(private_dir(&top.join("file")).is_err());
        std::fs::remove_dir_all(&top).unwrap();
    }

    #[test]
    fn one_uses_a_temporary_profile() {
        assert!(!in_use("test"));
        assert!(in_use("test"));
        assert!(!in_use("other"));
    }

    #[test]
    fn the_list() {
        assert!(!running(Some("p9")));
        let id = add(" Work ").unwrap();
        rename(Some(&id), "Home").unwrap();
        rename(None, " Me ").unwrap();
        let names = || list().into_iter().map(|p| p.name).collect::<Vec<_>>();
        assert_eq!((names(), current_name().as_str()), (vec!["Me".to_string(), "Home".to_string()], "Me"));
        assert!(rename(Some("p9"), "x").is_err());
        let folder = shared_data_dir().join("profiles").join(&id);
        std::fs::create_dir_all(&folder).unwrap();
        assert!(remove(GUEST).is_err() && remove("../x").is_err());
        remove(&id).unwrap();
        assert!(!folder.exists());
        assert_eq!(names(), ["Me"]);
        // a damaged list: the profiles are still there
        let id = add("Work").unwrap();
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(list_file(), "[{").unwrap();
        assert_eq!(names(), ["Personal".to_string(), format!("Profile {id}")]);
        assert_ne!(add("New").unwrap(), id);
        assert_eq!(std::fs::read_to_string(json_file::damaged_copy(&list_file())).unwrap(), "[{");
        for p in list().into_iter().filter_map(|p| p.id) {
            remove(&p).unwrap();
        }
        // something in the way
        let id = add("Work").unwrap();
        std::fs::write(&folder, "").unwrap();
        assert!(remove(&id).unwrap_err().contains(&id));
        std::fs::remove_file(list_file()).unwrap();
        std::fs::create_dir_all(list_file().join("x")).unwrap();
        assert!(add("Work").unwrap_err().contains("profiles.json"));
        std::fs::remove_dir_all(list_file()).unwrap();
    }
}
