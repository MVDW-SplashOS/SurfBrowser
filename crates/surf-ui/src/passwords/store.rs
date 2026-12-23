//! Where passwords are kept: the desktop's keyring. Without one (SplashOS
//! has none yet), a file in the profile that only this user can read, which
//! moves into the keyring once there is one. Everything here blocks: off
//! the main thread.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::keyring::{self, Item};

const SCHEMA: &str = "com.splashos.Surf.Password";

/// A saved sign-in; its password is read when it is needed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// `https://example.com`
    pub origin: String,
    pub username: String,
    place: Place,
}

#[cfg(test)]
impl Entry {
    pub(crate) fn in_file(origin: &str, username: &str) -> Self {
        Self { origin: origin.into(), username: username.into(), place: Place::File }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Place {
    Keyring(String),
    File,
}

/// A sign-in with its password.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Login {
    pub origin: String,
    pub username: String,
    pub password: String,
}

#[derive(Clone, Debug, Default)]
pub struct Loaded {
    pub entries: Vec<Entry>,
    /// The keyring is closed: some are not listed.
    pub locked: bool,
    /// No keyring: kept in the file.
    pub in_file: bool,
}

/// One change at a time.
static LOCK: Mutex<()> = Mutex::new(());

fn file() -> PathBuf {
    crate::profiles::data_dir().join("passwords.json")
}

use crate::keyring::missing as no_keyring;

fn read_file(path: &Path) -> Result<Vec<Login>, String> {
    match std::fs::read(path) {
        Ok(data) => serde_json::from_slice(&data).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn write_file(path: &Path, logins: &[Login]) -> Result<(), String> {
    write_private(path, logins)
}

/// Writes a list to a file only this user can read; an empty one: no file.
pub(crate) fn write_private<T: serde::Serialize>(path: &Path, logins: &[T]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let write = || -> std::io::Result<()> {
        if logins.is_empty() {
            return match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let new = path.with_extension("json.new");
        // (a leftover could have other permissions)
        let _ = std::fs::remove_file(&new);
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new)?;
        f.write_all(&serde_json::to_vec(logins)?)?;
        f.sync_all()?;
        std::fs::rename(&new, path)
    };
    write().map_err(|e| format!("{}: {e}", path.display()))
}

fn put(list: &mut Vec<Login>, login: Login) {
    list.retain(|l| l.origin != login.origin || l.username != login.username);
    list.push(login);
}

fn attributes(login: &Login) -> Vec<(&str, &str)> {
    let mut a = vec![("xdg:schema", SCHEMA), ("origin", login.origin.as_str()), ("username", login.username.as_str())];
    // (another profile's are kept apart)
    a.extend(crate::profiles::keyring_attribute());
    a
}

fn store_in(k: &keyring::Keyring, login: &Login) -> Result<(), String> {
    let site = login.origin.split_once("://").map_or(login.origin.as_str(), |(_, h)| h);
    k.store(&format!("Password for {site} (Surf)"), &attributes(login), &login.password)
}

/// The sign-ins there are; `unlock`: ask to open a closed keyring.
pub fn load(unlock: bool) -> Result<Loaded, String> {
    let _one = LOCK.lock();
    let path = file();
    let from_keyring = keyring::with(|k| {
        // saved while there was no keyring
        let moved = read_file(&path)?;
        if !moved.is_empty() {
            for login in &moved {
                store_in(k, login)?;
            }
            write_file(&path, &[])?;
            log::info!("passwords: {} moved into the keyring", moved.len());
        }
        let found = k.search(&crate::profiles::keyring_search(SCHEMA))?;
        let (mut items, mut locked) = (found.open, found.locked);
        if unlock && !locked.is_empty() {
            let opened = k.unlock(locked.clone())?;
            locked.retain(|i| !opened.contains(i));
            items.extend(opened);
        }
        let mut entries = Vec::new();
        for item in items {
            let Ok(mut a) = k.attributes(&item) else { continue };
            if !crate::profiles::owns(&a) {
                continue;
            }
            if let Some(origin) = a.remove("origin") {
                let username = a.remove("username").unwrap_or_default();
                entries.push(Entry { origin, username, place: Place::Keyring(item.as_str().to_string()) });
            }
        }
        Ok(Loaded { entries, locked: !locked.is_empty(), in_file: false })
    });
    let mut loaded = match from_keyring {
        Err(e) if no_keyring(&e) => Loaded {
            entries: read_file(&path)?
                .into_iter()
                .map(|l| Entry { origin: l.origin, username: l.username, place: Place::File })
                .collect(),
            locked: false,
            in_file: true,
        },
        other => other?,
    };
    loaded.entries.sort_by_cached_key(|e| (super::host(&e.origin).to_string(), e.username.clone()));
    Ok(loaded)
}

pub fn password(entry: &Entry) -> Result<String, String> {
    let _one = LOCK.lock();
    match &entry.place {
        Place::File => read_file(&file())?
            .into_iter()
            .find(|l| l.origin == entry.origin && l.username == entry.username)
            .map(|l| l.password)
            .ok_or_else(|| "it is no longer saved".into()),
        Place::Keyring(path) => keyring::with(|k| {
            let item = Item::try_from(path.clone()).map_err(|e| e.to_string())?;
            let secret = k.unlock(vec![item]).and_then(|open| k.secrets(open))?;
            let secret = secret.into_iter().next().ok_or("the keyring was not opened")?;
            String::from_utf8(secret).map_err(|e| e.to_string())
        }),
    }
}

/// Saves sign-ins, over ones with the same site and user name.
pub fn save(logins: &[Login]) -> Result<(), String> {
    let _one = LOCK.lock();
    match keyring::with(|k| logins.iter().try_for_each(|l| store_in(k, l))) {
        Err(e) if no_keyring(&e) => {
            let mut all = read_file(&file())?;
            for login in logins {
                put(&mut all, login.clone());
            }
            write_file(&file(), &all)
        }
        other => other,
    }
}

pub fn delete(entries: &[Entry]) -> Result<(), String> {
    let _one = LOCK.lock();
    let items: Vec<Item> = entries
        .iter()
        .filter_map(|e| match &e.place {
            Place::Keyring(path) => Item::try_from(path.clone()).ok(),
            Place::File => None,
        })
        .collect();
    if items.len() < entries.len() {
        let mut all = read_file(&file())?;
        all.retain(|l| !entries.iter().any(|e| e.origin == l.origin && e.username == l.username));
        write_file(&file(), &all)?;
    }
    if items.is_empty() {
        return Ok(());
    }
    keyring::with(|k| items.iter().try_for_each(|i| k.delete(i)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login(user: &str, password: &str) -> Login {
        Login { origin: "https://example.com".into(), username: user.into(), password: password.into() }
    }

    #[test]
    fn the_file_is_private_and_goes_when_empty() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("surf-passwords-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("passwords.json");
        let mut all = read_file(&path).unwrap();
        put(&mut all, login("a", "1"));
        put(&mut all, login("b", "2"));
        put(&mut all, login("a", "3"));
        write_file(&path, &all).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let read = read_file(&path).unwrap();
        let read: Vec<_> = read.iter().map(|l| (l.username.as_str(), l.password.as_str())).collect();
        assert_eq!(read, [("b", "2"), ("a", "3")]);
        write_file(&path, &[]).unwrap();
        assert!(!path.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Run in a session with a Secret Service of its own.
    #[test]
    #[ignore]
    fn keeps_in_the_keyring() {
        save(&[login("a", "1"), login("b", "2"), login("a", "3")]).unwrap();
        let loaded = load(true).unwrap();
        assert!(!loaded.in_file && !loaded.locked);
        let found: Vec<_> = loaded.entries.iter().map(|e| (e.username.as_str(), password(e).unwrap())).collect();
        assert_eq!(found, [("a", "3".to_string()), ("b", "2".to_string())]);
        delete(&loaded.entries).unwrap();
        assert!(load(true).unwrap().entries.is_empty());
    }

    #[test]
    fn without_a_keyring() {
        save(&[login("me", "one"), login("you", "two")]).unwrap();
        save(&[login("me", "three")]).unwrap();
        let all = load(false).unwrap();
        assert!(all.in_file && !all.locked);
        assert_eq!(all.entries.iter().map(|e| password(e).unwrap()).collect::<Vec<_>>(), ["three", "two"]);
        delete(&all.entries[..1]).unwrap();
        assert!(password(&all.entries[0]).unwrap_err().contains("no longer"));
        // one in a keyring that is not there
        let away = Entry { place: Place::Keyring("/org/x".into()), ..all.entries[1].clone() };
        assert!(password(&away).is_err() && delete(&[away]).is_err());
        delete(&[]).unwrap();
        // a file that cannot be read, or written
        std::fs::remove_file(file()).unwrap();
        std::fs::create_dir_all(file().join("x")).unwrap();
        assert!(load(false).is_err());
        assert!(write_file(&file(), &[login("me", "x")]).is_err());
        std::fs::remove_dir_all(file()).unwrap();
    }
}
