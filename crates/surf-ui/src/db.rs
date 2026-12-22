//! The browser's database, `$XDG_DATA_HOME/surf-browser/browser.sqlite`
//! (`SURF_DATABASE` names another file): the history (pages and their
//! visits), the downloads list, the sites hidden from the new tab page and
//! the sites with shields down.
//! Things that are written often, grow, or are searched live here; small
//! documents stay JSON files (bookmarks, as in Chrome; the settings, which
//! are SplashOS Settings' format; the extension registry).
//!
//! One connection, on the GTK main thread. The JSON files of earlier
//! versions are read in once and kept as `<name>.json.imported`.

use std::cell::OnceCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use rusqlite::Connection;

/// The schema, by version (`PRAGMA user_version`): each step once.
const MIGRATIONS: &[&str] = &[
    // 1: history, downloads, hidden sites
    "CREATE TABLE pages (
        id INTEGER PRIMARY KEY,
        url TEXT NOT NULL UNIQUE,
        title TEXT NOT NULL DEFAULT ''
     );
     CREATE TABLE visits (
        page INTEGER NOT NULL REFERENCES pages(id) ON DELETE CASCADE,
        time INTEGER NOT NULL
     );
     CREATE INDEX visits_by_page ON visits(page, time);
     CREATE INDEX visits_by_time ON visits(time);
     CREATE TABLE downloads (
        id INTEGER PRIMARY KEY,
        url TEXT NOT NULL,
        path TEXT NOT NULL,
        received INTEGER NOT NULL DEFAULT 0,
        total INTEGER NOT NULL DEFAULT -1,
        state TEXT NOT NULL,
        started INTEGER NOT NULL
     );
     CREATE TABLE hidden_sites (host TEXT PRIMARY KEY);",
    // 2: the shield menu's sites with something off
    "CREATE TABLE site_shields (
        site TEXT PRIMARY KEY,
        ads INTEGER NOT NULL,
        cookie_banners INTEGER NOT NULL,
        paywalls INTEGER NOT NULL
     );",
    // 3: camera and microphone answers per site (Chromium keeps the rest)
    "CREATE TABLE site_permissions (
        origin TEXT NOT NULL,
        permission TEXT NOT NULL,
        allowed INTEGER NOT NULL,
        PRIMARY KEY (origin, permission)
     );",
    // 4: sites whose passwords are never saved
    "CREATE TABLE no_passwords (origin TEXT PRIMARY KEY);",
];

pub fn path() -> PathBuf {
    std::env::var_os("SURF_DATABASE")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::profiles::data_dir().join("browser.sqlite"))
}

/// Open (and create or bring up to date) the database at `path`.
pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let conn = Connection::open(path)?;
    // another window of the browser is not another process: but wait a
    // moment rather than fail if something else holds it
    conn.busy_timeout(std::time::Duration::from_secs(2))?;
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;")?;
    migrate(&conn)?;
    Ok(conn)
}

fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    for (i, step) in MIGRATIONS.iter().enumerate().skip(version.max(0) as usize) {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(step)?;
        tx.pragma_update(None, "user_version", i as i64 + 1)?;
        tx.commit()?;
    }
    Ok(())
}

/// A database that is only in memory: when the file cannot be opened, the
/// browser still works (and forgets at exit).
pub fn open_or_memory(path: &Path) -> Connection {
    open(path).unwrap_or_else(|e| {
        log::warn!("cannot open {}: {e}; nothing is kept this time", path.display());
        let conn = Connection::open_in_memory().expect("SQLite works in memory");
        let _ = conn.execute_batch("PRAGMA foreign_keys = ON;");
        migrate(&conn).expect("the schema is valid");
        conn
    })
}

thread_local! {
    static SHARED: OnceCell<Rc<Connection>> = const { OnceCell::new() };
}

/// The browser's database (one connection for the main thread).
pub fn shared() -> Rc<Connection> {
    SHARED.with(|s| s.get_or_init(|| Rc::new(open_or_memory(&path()))).clone())
}

/// An earlier version's JSON file next to the database, read once: `read`
/// gets its text, then it is renamed to `<name>.imported`.
pub fn import_once(name: &str, read: impl FnOnce(&str)) {
    let Some(dir) = path().parent().map(Path::to_path_buf) else { return };
    let file = dir.join(name);
    let Ok(text) = std::fs::read_to_string(&file) else { return };
    read(&text);
    let done = dir.join(format!("{name}.imported"));
    match std::fs::rename(&file, &done) {
        Ok(()) => log::info!("{} is in the database now (the old file is {})", name, done.display()),
        Err(e) => log::warn!("cannot rename {}: {e}", file.display()),
    }
}

/// Log a failed write: the browser goes on with what it has in memory.
pub fn check<T>(what: &str, r: rusqlite::Result<T>) -> Option<T> {
    r.map_err(|e| log::warn!("database: {what}: {e}")).ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn migrates_once() {
        let dir = std::env::temp_dir().join(format!("surf-db-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("browser.sqlite");
        let conn = super::open(&path).unwrap();
        conn.execute("INSERT INTO hidden_sites (host) VALUES ('example.com')", []).unwrap();
        drop(conn);
        let again = super::open(&path).unwrap();
        let version: i64 = again.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        let hosts: i64 = again.query_row("SELECT COUNT(*) FROM hidden_sites", [], |r| r.get(0)).unwrap();
        assert_eq!((version, hosts), (super::MIGRATIONS.len() as i64, 1));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn older_files_are_read_once() {
        let dir = crate::profiles::data_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let read = |name: &str| {
            let mut text = String::new();
            super::import_once(name, |t| text = t.into());
            text
        };
        std::fs::write(dir.join("old.json"), "[1]").unwrap();
        assert_eq!((read("old.json").as_str(), read("old.json").as_str()), ("[1]", ""));
        // it cannot be renamed: read, all the same
        std::fs::write(dir.join("more.json"), "[2]").unwrap();
        std::fs::create_dir_all(dir.join("more.json.imported/x")).unwrap();
        assert_eq!(read("more.json"), "[2]");
    }
}
