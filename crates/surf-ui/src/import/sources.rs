//! Other browsers' profiles on this computer, and what can be read from
//! them: Firefox (and LibreWolf) and the Chromium family (Chrome, Chromium,
//! Brave, Edge, Vivaldi, Opera), installed from packages, Flatpak or Snap.
//!
//! Their databases are read from copies: a running Firefox keeps
//! places.sqlite locked, and nothing here may change another browser's
//! files.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use serde_json::Value;

/// History older than this stays behind.
const HISTORY_DAYS: i64 = 365;
/// Visits read at most (the newest).
const HISTORY_VISITS: i64 = 100_000;
/// Seconds between 1601-01-01 (Chromium's epoch) and 1970-01-01.
const CHROMIUM_EPOCH: i64 = 11_644_473_600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Firefox,
    Chromium,
}

/// One profile of one browser.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    /// "Firefox", "Google Chrome", …
    pub browser: String,
    /// The profile's own name, when the browser has several.
    pub profile: String,
    pub family: Family,
    pub dir: PathBuf,
}

impl Source {
    /// "Firefox" or "Google Chrome (Work)".
    pub fn label(&self) -> String {
        if self.profile.is_empty() { self.browser.clone() } else { format!("{} ({})", self.browser, self.profile) }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bookmark {
    pub title: String,
    pub url: String,
    /// Surf's folder for it: "" is the bookmarks bar.
    pub folder: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visit {
    pub url: String,
    pub title: String,
    /// Unix time, seconds.
    pub time: i64,
}

/// An extension of a Chromium-family profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extension {
    pub id: String,
    pub name: String,
    pub from: Origin,
}

/// Where an extension comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Installed from a package: from the Web Store (fresh, signed, with
    /// updates), else a copy of the browser's installed folder, which is how
    /// ungoogled-chromium and sideloaded packages get it.
    Package { copy: Option<PathBuf> },
    /// Unpacked (a developer's folder): loaded from there, as there.
    Folder(PathBuf),
}

/// What a profile has.
#[derive(Clone, Debug, Default)]
pub struct Found {
    pub bookmarks: Vec<Bookmark>,
    pub history: Vec<Visit>,
    pub extensions: Vec<Extension>,
    /// Site icons of the bookmarks' and history's sites: host → image
    /// (PNG, or SVG from Firefox).
    pub icons: Vec<(String, Vec<u8>)>,
    pub cookies: super::cookies::Cookies,
    /// Firefox's are not read.
    pub logins: super::cookies::Logins,
}

/// Icons for at most this many sites (the most visited ones first).
const ICON_SITES: usize = 3000;

// ---- finding them ----------------------------------------------------------

/// Every profile with something to import, under `home`.
pub fn find(home: &Path) -> Vec<Source> {
    let mut found = Vec::new();
    let firefoxes = [
        ("Firefox", ".mozilla/firefox"),
        ("Firefox", ".var/app/org.mozilla.firefox/.mozilla/firefox"),
        ("Firefox", "snap/firefox/common/.mozilla/firefox"),
        ("LibreWolf", ".librewolf"),
        ("LibreWolf", ".var/app/io.gitlab.librewolf-community/.librewolf"),
    ];
    for (browser, dir) in firefoxes {
        found.extend(firefox_profiles(browser, &home.join(dir)));
    }
    let chromiums = [
        ("Google Chrome", ".config/google-chrome"),
        ("Google Chrome", ".var/app/com.google.Chrome/config/google-chrome"),
        ("Chromium", ".config/chromium"),
        ("Chromium", ".var/app/org.chromium.Chromium/config/chromium"),
        ("Chromium", ".var/app/io.github.ungoogled_software.ungoogled_chromium/config/chromium"),
        ("Chromium", "snap/chromium/common/chromium"),
        ("Brave", ".config/BraveSoftware/Brave-Browser"),
        ("Brave", ".var/app/com.brave.Browser/config/BraveSoftware/Brave-Browser"),
        ("Microsoft Edge", ".config/microsoft-edge"),
        ("Microsoft Edge", ".var/app/com.microsoft.Edge/config/microsoft-edge"),
        ("Vivaldi", ".config/vivaldi"),
        ("Vivaldi", ".var/app/com.vivaldi.Vivaldi/config/vivaldi"),
        ("Opera", ".config/opera"),
    ];
    for (browser, dir) in chromiums {
        found.extend(chromium_profiles(browser, &home.join(dir)));
    }
    found
}

/// The profiles in profiles.ini, the default first.
fn firefox_profiles(browser: &str, root: &Path) -> Vec<Source> {
    let Ok(text) = std::fs::read_to_string(root.join("profiles.ini")) else { return Vec::new() };
    let mut sections: Vec<HashMap<String, String>> = Vec::new();
    let mut defaults: Vec<String> = Vec::new();
    let mut install = false;
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            install = name.starts_with("Install");
            if name.starts_with("Profile") {
                sections.push(HashMap::new());
            }
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        if install {
            // [Install…] Default= is the profile the browser opens
            if k == "Default" {
                defaults.push(v.to_string());
            }
        } else if let Some(s) = sections.last_mut() {
            s.insert(k.to_string(), v.to_string());
        }
    }
    let mut profiles: Vec<(bool, Source)> = sections
        .iter()
        .filter_map(|s| {
            let path = s.get("Path")?;
            let dir = if s.get("IsRelative").is_none_or(|r| r == "1") { root.join(path) } else { PathBuf::from(path) };
            if !dir.join("places.sqlite").exists() {
                return None;
            }
            let first = defaults.contains(path) || s.get("Default").is_some_and(|d| d == "1");
            Some((
                first,
                Source {
                    browser: browser.to_string(),
                    profile: s.get("Name").cloned().unwrap_or_default(),
                    family: Family::Firefox,
                    dir,
                },
            ))
        })
        .collect();
    profiles.sort_by_key(|(first, _)| !first);
    let only_one = profiles.len() == 1;
    profiles
        .into_iter()
        .map(|(_, mut s)| {
            // Firefox names its only profile "default-release": no need to say
            if only_one {
                s.profile.clear();
            }
            s
        })
        .collect()
}

/// The profiles named in Local State, "Default" first.
fn chromium_profiles(browser: &str, root: &Path) -> Vec<Source> {
    let state: Value = std::fs::read_to_string(root.join("Local State"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null);
    let mut dirs: Vec<(String, String)> = state["profile"]["info_cache"]
        .as_object()
        .map(|o| o.iter().map(|(d, v)| (d.clone(), v["name"].as_str().unwrap_or(d).to_string())).collect())
        .unwrap_or_default();
    if dirs.is_empty() {
        dirs.push(("Default".into(), String::new()));
    }
    dirs.sort_by_key(|(d, _)| (d != "Default", d.clone()));
    let only_one = dirs.len() == 1;
    dirs.into_iter()
        .filter(|(d, _)| {
            let dir = root.join(d);
            ["Bookmarks", "History", "Network/Cookies", "Cookies"].iter().any(|f| dir.join(f).exists())
        })
        .map(|(d, name)| Source {
            browser: browser.to_string(),
            profile: if only_one { String::new() } else { name },
            family: Family::Chromium,
            dir: root.join(d),
        })
        .collect()
}

// ---- reading them ----------------------------------------------------------

/// Reads a profile (in a worker thread: databases can be large).
pub fn read(source: &Source, now: i64) -> Result<Found, String> {
    let since = now - HISTORY_DAYS * 86_400;
    let work = tempdir()?;
    let mut result = match source.family {
        Family::Firefox => read_firefox(&source.dir, &work, since),
        Family::Chromium => read_chromium(&source.dir, &work, since),
    };
    if let Ok(found) = &mut result {
        // icons are a bonus: without them the rest still comes
        let icons = match source.family {
            Family::Firefox => firefox_icons(&source.dir, &work),
            Family::Chromium => chromium_icons(&source.dir, &work),
        };
        match icons {
            Ok(icons) => found.icons = pick_icons(found, icons),
            Err(e) => log::info!("import: no site icons: {e}"),
        }
        let cookies = match source.family {
            Family::Firefox => super::cookies::firefox(&source.dir, &work, now),
            Family::Chromium => super::cookies::chromium(&source.dir, &work, now),
        };
        match cookies {
            Ok(cookies) => found.cookies = cookies,
            Err(e) => log::info!("import: no cookies: {e}"),
        }
        if source.family == Family::Chromium {
            match super::cookies::chromium_logins(&source.dir, &work) {
                Ok(logins) => found.logins = logins,
                Err(e) => log::info!("import: no passwords: {e}"),
            }
        }
    }
    let _ = std::fs::remove_dir_all(&work);
    result
}

/// (page or icon address, image, width) of every icon the browser keeps.
type IconRow = (String, Vec<u8>, i64);

/// Firefox's favicons.sqlite: icons of pages, and sites' own (root) ones.
fn firefox_icons(dir: &Path, work: &Path) -> Result<Vec<IconRow>, String> {
    let file = dir.join("favicons.sqlite");
    if !file.exists() {
        return Ok(Vec::new());
    }
    let db = open_copy(&file, work)?;
    let q = |e: rusqlite::Error| format!("favicons.sqlite: {e}");
    let mut st = db
        .prepare(
            "SELECT p.page_url, i.data, i.width FROM moz_icons_to_pages ip
               JOIN moz_pages_w_icons p ON p.id = ip.page_id JOIN moz_icons i ON i.id = ip.icon_id
             WHERE length(i.data) > 0
             UNION ALL
             SELECT icon_url, data, width FROM moz_icons WHERE root = 1 AND length(data) > 0",
        )
        .map_err(q)?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(q)?;
    Ok(rows.filter_map(Result::ok).collect())
}

/// Chromium's Favicons database: PNG bitmaps of each page's icon.
fn chromium_icons(dir: &Path, work: &Path) -> Result<Vec<IconRow>, String> {
    let file = dir.join("Favicons");
    if !file.exists() {
        return Ok(Vec::new());
    }
    let db = open_copy(&file, work)?;
    let q = |e: rusqlite::Error| format!("Favicons: {e}");
    let mut st = db
        .prepare(
            "SELECT m.page_url, b.image_data, b.width FROM icon_mapping m
               JOIN favicon_bitmaps b ON b.icon_id = m.icon_id
             WHERE length(b.image_data) > 0",
        )
        .map_err(q)?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(q)?;
    Ok(rows.filter_map(Result::ok).collect())
}

/// One icon per site of the bookmarks and history: the size closest to
/// 32 px (sharp at 16 px on any screen), small ones last.
fn pick_icons(found: &Found, rows: Vec<IconRow>) -> Vec<(String, Vec<u8>)> {
    let mut visits: HashMap<String, usize> = HashMap::new();
    for url in found.bookmarks.iter().map(|b| &b.url) {
        if let Some(h) = crate::favicons::host(url) {
            *visits.entry(h).or_default() += 1_000_000;
        }
    }
    for url in found.history.iter().map(|v| &v.url) {
        if let Some(h) = crate::favicons::host(url) {
            *visits.entry(h).or_default() += 1;
        }
    }
    let mut sites: Vec<(&String, &usize)> = visits.iter().collect();
    sites.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    let wanted: std::collections::HashSet<&String> = sites.into_iter().take(ICON_SITES).map(|(h, _)| h).collect();
    let score = |width: i64| if width < 16 { 1000 + (16 - width) } else { (width - 32).abs() };
    let mut best: HashMap<String, (i64, Vec<u8>)> = HashMap::new();
    for (url, data, width) in rows {
        let Some(host) = crate::favicons::host(&url).filter(|h| wanted.contains(h)) else { continue };
        // SVG has no width in Firefox's table: as good as any
        let s = if data.starts_with(b"<") || width <= 0 { 1 } else { score(width) };
        match best.get(&host) {
            Some((known, _)) if *known <= s => {}
            _ => {
                best.insert(host, (s, data));
            }
        }
    }
    let mut out: Vec<(String, Vec<u8>)> = best.into_iter().map(|(h, (_, d))| (h, d)).collect();
    out.sort();
    out
}

fn tempdir() -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join(format!(
        "surf-import-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// A copy of the database `file` (with its write-ahead log), opened.
pub(super) fn open_copy(file: &Path, work: &Path) -> Result<Connection, String> {
    let name = file.file_name().ok_or("no file name")?;
    let copy = work.join(name);
    std::fs::copy(file, &copy).map_err(|e| format!("{}: {e}", file.display()))?;
    for suffix in ["-wal", "-shm"] {
        let mut side = file.as_os_str().to_owned();
        side.push(suffix);
        let mut side_copy = copy.as_os_str().to_owned();
        side_copy.push(suffix);
        let _ = std::fs::copy(PathBuf::from(side), PathBuf::from(side_copy));
    }
    Connection::open_with_flags(&copy, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(|e| format!("{}: {e}", file.display()))
}

/// Pages worth importing, as Surf's history keeps them.
fn web(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://") || url.starts_with("file://")
}

/// Where a bookmark goes: `chain` is the folders from its root down; the
/// bar's top level stays on the bar, a folder (at any depth) goes into
/// the top folder it is in (Surf has one level), and the other roots'
/// loose bookmarks into a folder named after the root.
fn folder_for(root_is_bar: bool, root_name: &str, chain: &[String]) -> String {
    match chain.first() {
        Some(top) => top.clone(),
        None if root_is_bar => String::new(),
        None => root_name.to_string(),
    }
}

fn read_firefox(dir: &Path, work: &Path, since: i64) -> Result<Found, String> {
    let db = open_copy(&dir.join("places.sqlite"), work)?;
    let q = |e: rusqlite::Error| format!("places.sqlite: {e}");
    // the tree: id → (type, parent, title, url, guid)
    let mut st = db
        .prepare(
            "SELECT b.id, b.type, b.parent, IFNULL(b.title, ''), p.url, b.guid
             FROM moz_bookmarks b LEFT JOIN moz_places p ON p.id = b.fk ORDER BY b.parent, b.position",
        )
        .map_err(q)?;
    type Row = (i64, i64, i64, String, Option<String>, String);
    let rows: Vec<Row> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))
        .map_err(q)?
        .collect::<Result<_, _>>()
        .map_err(q)?;
    let by_id: HashMap<i64, &Row> = rows.iter().map(|r| (r.0, r)).collect();
    let roots: HashMap<&str, (bool, &str)> = [
        ("toolbar_____", (true, "")),
        ("menu________", (false, "Bookmarks Menu")),
        ("unfiled_____", (false, "Other Bookmarks")),
        ("mobile______", (false, "Mobile Bookmarks")),
    ]
    .into_iter()
    .collect();
    let mut bookmarks = Vec::new();
    for row in rows.iter().filter(|r| r.1 == 1) {
        let Some(url) = row.4.as_deref().filter(|u| web(u)) else { continue };
        // up to the root
        let mut chain = Vec::new();
        let mut parent = row.2;
        let root = loop {
            let Some(p) = by_id.get(&parent) else { break None };
            if let Some(root) = roots.get(p.5.as_str()) {
                break Some(*root);
            }
            chain.push(p.3.clone());
            parent = p.2;
        };
        let Some((is_bar, root_name)) = root else { continue };
        chain.reverse();
        let title = if row.3.is_empty() { url.to_string() } else { row.3.clone() };
        bookmarks.push(Bookmark { title, url: url.to_string(), folder: folder_for(is_bar, root_name, &chain) });
    }
    // visit_date: microseconds since 1970
    let mut st = db
        .prepare(
            "SELECT p.url, IFNULL(p.title, ''), v.visit_date / 1000000 FROM moz_historyvisits v
             JOIN moz_places p ON p.id = v.place_id
             WHERE v.visit_date >= ?1 * 1000000 ORDER BY v.visit_date DESC LIMIT ?2",
        )
        .map_err(q)?;
    let history = st
        .query_map([since, HISTORY_VISITS], |r| Ok(Visit { url: r.get(0)?, title: r.get(1)?, time: r.get(2)? }))
        .map_err(q)?
        .filter_map(Result::ok)
        .filter(|v| web(&v.url))
        .collect();
    Ok(Found {
        bookmarks,
        history,
        extensions: Vec::new(),
        icons: Vec::new(),
        cookies: Default::default(),
        logins: Default::default(),
    })
}

fn read_chromium(dir: &Path, work: &Path, since: i64) -> Result<Found, String> {
    let mut found = Found::default();
    if let Ok(text) = std::fs::read_to_string(dir.join("Bookmarks")) {
        let value: Value = serde_json::from_str(&text).map_err(|e| format!("Bookmarks: {e}"))?;
        for (key, is_bar, name) in
            [("bookmark_bar", true, ""), ("other", false, "Other Bookmarks"), ("synced", false, "Mobile Bookmarks")]
        {
            walk_chromium(&value["roots"][key], is_bar, name, &mut Vec::new(), &mut found.bookmarks);
        }
    }
    if dir.join("History").exists() {
        let db = open_copy(&dir.join("History"), work)?;
        let q = |e: rusqlite::Error| format!("History: {e}");
        // visit_time: microseconds since 1601
        let mut st = db
            .prepare(
                "SELECT u.url, IFNULL(u.title, ''), v.visit_time / 1000000 - ?1 FROM visits v
                 JOIN urls u ON u.id = v.url
                 WHERE v.visit_time >= (?2 + ?1) * 1000000 ORDER BY v.visit_time DESC LIMIT ?3",
            )
            .map_err(q)?;
        found.history = st
            .query_map([CHROMIUM_EPOCH, since, HISTORY_VISITS], |r| {
                Ok(Visit { url: r.get(0)?, title: r.get(1)?, time: r.get(2)? })
            })
            .map_err(q)?
            .filter_map(Result::ok)
            .filter(|v| web(&v.url))
            .collect();
    }
    found.extensions = chromium_extensions(dir);
    Ok(found)
}

fn walk_chromium(node: &Value, is_bar: bool, root_name: &str, chain: &mut Vec<String>, out: &mut Vec<Bookmark>) {
    for child in node["children"].as_array().into_iter().flatten() {
        let name = child["name"].as_str().unwrap_or_default();
        match child["type"].as_str() {
            Some("url") => {
                let Some(url) = child["url"].as_str().filter(|u| web(u)) else { continue };
                let title = if name.is_empty() { url } else { name };
                out.push(Bookmark {
                    title: title.to_string(),
                    url: url.to_string(),
                    folder: folder_for(is_bar, root_name, chain),
                });
            }
            Some("folder") => {
                chain.push(name.to_string());
                walk_chromium(child, is_bar, root_name, chain, out);
                chain.pop();
            }
            _ => {}
        }
    }
}

/// The profile's Web Store extensions that are turned on (not the
/// browser's own components).
fn chromium_extensions(dir: &Path) -> Vec<Extension> {
    let mut settings = serde_json::Map::new();
    for file in ["Preferences", "Secure Preferences"] {
        let value: Value = std::fs::read_to_string(dir.join(file))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        if let Some(o) = value["extensions"]["settings"].as_object() {
            for (id, v) in o {
                let entry = settings.entry(id.clone()).or_insert_with(|| Value::Object(Default::default()));
                if let (Some(e), Some(v)) = (entry.as_object_mut(), v.as_object()) {
                    e.extend(v.clone());
                }
            }
        }
    }
    let mut out: Vec<Extension> = settings
        .iter()
        .filter(|(id, s)| {
            surf_extensions::crx::is_id(id)
                // turned off ones stay behind
                && s["disable_reasons"].as_array().is_none_or(|a| a.is_empty())
                && s["disable_reasons"].as_i64().is_none_or(|r| r == 0)
                && s["state"].as_i64().is_none_or(|st| st == 1)
        })
        .filter_map(|(id, s)| {
            let from = match s["location"].as_i64()? {
                // installed by the user: from the store or a package
                1 => Origin::Package { copy: installed_copy(dir, id, s) },
                // unpacked: from the extensions page, or --load-extension
                4 | 8 => {
                    let path = PathBuf::from(s["path"].as_str()?);
                    if !path.is_absolute() || !path.join("manifest.json").is_file() {
                        return None;
                    }
                    Origin::Folder(path)
                }
                // the browser's own, policies', other programs'
                _ => return None,
            };
            Some(Extension { id: id.clone(), name: extension_name(dir, id, s), from })
        })
        .collect();
    out.sort_by_key(|e| e.name.to_lowercase());
    out
}

/// The folder the browser installed a package into: `path` in its settings
/// (`<id>/<version>`), else the newest version there.
fn installed_copy(dir: &Path, id: &str, settings: &Value) -> Option<PathBuf> {
    let root = dir.join("Extensions");
    let named = settings["path"].as_str().map(|p| root.join(p)).filter(|p| p.starts_with(root.join(id)));
    named.filter(|p| p.join("manifest.json").is_file()).or_else(|| {
        let versions = std::fs::read_dir(root.join(id)).ok()?;
        versions.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.join("manifest.json").is_file()).max()
    })
}

/// Its name: from the preferences, else its manifest (localized names
/// looked up in its default locale).
fn extension_name(dir: &Path, id: &str, settings: &Value) -> String {
    if let Some(n) = settings["manifest"]["name"].as_str().filter(|n| !n.starts_with("__MSG_")) {
        return n.to_string();
    }
    let versions = dir.join("Extensions").join(id);
    let manifest_dir = std::fs::read_dir(&versions).ok().and_then(|d| d.filter_map(Result::ok).map(|e| e.path()).max());
    let Some(manifest_dir) = manifest_dir else { return id.to_string() };
    let manifest: Value = std::fs::read_to_string(manifest_dir.join("manifest.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let name = manifest["name"].as_str().unwrap_or(id);
    let Some(key) = name.strip_prefix("__MSG_").and_then(|n| n.strip_suffix("__")) else { return name.to_string() };
    let locale = manifest["default_locale"].as_str().unwrap_or("en");
    let messages: Value = std::fs::read_to_string(manifest_dir.join("_locales").join(locale).join("messages.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    // message names are case-insensitive
    messages
        .as_object()
        .and_then(|m| m.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)))
        .and_then(|(_, v)| v["message"].as_str())
        .unwrap_or(id)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("surf-import-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const NOW: i64 = 1_800_000_000;

    #[test]
    fn reads_firefox() {
        let home = temp("firefox");
        let root = home.join(".mozilla/firefox");
        let profile = root.join("abcd.default-release");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(
            root.join("profiles.ini"),
            "[Install4F96D1932A9F858E]\nDefault=abcd.default-release\n\n[Profile0]\nName=default-release\nIsRelative=1\nPath=abcd.default-release\n",
        )
        .unwrap();
        let db = Connection::open(profile.join("places.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE moz_places (id INTEGER PRIMARY KEY, url TEXT, title TEXT);
             CREATE TABLE moz_bookmarks (id INTEGER PRIMARY KEY, type INTEGER, fk INTEGER, parent INTEGER,
                position INTEGER, title TEXT, guid TEXT);
             CREATE TABLE moz_historyvisits (id INTEGER PRIMARY KEY, place_id INTEGER, visit_date INTEGER);
             INSERT INTO moz_bookmarks VALUES (1, 2, NULL, 0, 0, '', 'root________');
             INSERT INTO moz_bookmarks VALUES (2, 2, NULL, 1, 0, 'toolbar', 'toolbar_____');
             INSERT INTO moz_bookmarks VALUES (3, 2, NULL, 1, 1, 'menu', 'menu________');
             INSERT INTO moz_places VALUES (10, 'https://a.example/', 'A');
             INSERT INTO moz_places VALUES (11, 'https://b.example/', 'B');
             INSERT INTO moz_places VALUES (12, 'https://c.example/', NULL);
             INSERT INTO moz_places VALUES (13, 'place:sort=8', 'Recent');
             INSERT INTO moz_bookmarks VALUES (20, 1, 10, 2, 0, 'On the bar', 'x1');
             INSERT INTO moz_bookmarks VALUES (21, 2, NULL, 2, 1, 'News', 'x2');
             INSERT INTO moz_bookmarks VALUES (22, 2, NULL, 21, 0, 'Deeper', 'x3');
             INSERT INTO moz_bookmarks VALUES (23, 1, 11, 22, 0, 'Deep', 'x4');
             INSERT INTO moz_bookmarks VALUES (24, 1, 12, 3, 0, NULL, 'x5');
             INSERT INTO moz_bookmarks VALUES (25, 1, 13, 3, 1, 'Recent', 'x6');
             INSERT INTO moz_historyvisits VALUES (1, 10, 1799999000000000);
             INSERT INTO moz_historyvisits VALUES (2, 11, 1799999500000000);
             INSERT INTO moz_historyvisits VALUES (3, 11, 1000000000000000);",
        )
        .unwrap();
        drop(db);
        // a: page icons at 16 and 32 px (32 wins); b: the site's own icon;
        // elsewhere.example: no bookmark or visit, so not wanted
        let db = Connection::open(profile.join("favicons.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE moz_icons (id INTEGER PRIMARY KEY, icon_url TEXT, width INTEGER, root INTEGER, data BLOB);
             CREATE TABLE moz_pages_w_icons (id INTEGER PRIMARY KEY, page_url TEXT);
             CREATE TABLE moz_icons_to_pages (page_id INTEGER, icon_id INTEGER);
             INSERT INTO moz_icons VALUES (1, 'https://a.example/i.png', 16, 0, x'0116');
             INSERT INTO moz_icons VALUES (2, 'https://a.example/i.png', 32, 0, x'0132');
             INSERT INTO moz_icons VALUES (3, 'https://b.example/favicon.ico', 16, 1, x'02');
             INSERT INTO moz_icons VALUES (4, 'https://elsewhere.example/favicon.ico', 16, 1, x'03');
             INSERT INTO moz_pages_w_icons VALUES (1, 'https://a.example/');
             INSERT INTO moz_icons_to_pages VALUES (1, 1), (1, 2);",
        )
        .unwrap();
        drop(db);
        let sources = find(&home);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].label(), "Firefox");
        let found = read(&sources[0], NOW).unwrap();
        assert_eq!(
            found.bookmarks,
            [
                Bookmark { title: "On the bar".into(), url: "https://a.example/".into(), folder: "".into() },
                Bookmark {
                    title: "https://c.example/".into(),
                    url: "https://c.example/".into(),
                    folder: "Bookmarks Menu".into()
                },
                Bookmark { title: "Deep".into(), url: "https://b.example/".into(), folder: "News".into() },
            ]
        );
        // newest first; the one from 2001 is too old
        assert_eq!(
            found.history,
            [
                Visit { url: "https://b.example/".into(), title: "B".into(), time: 1_799_999_500 },
                Visit { url: "https://a.example/".into(), title: "A".into(), time: 1_799_999_000 },
            ]
        );
        assert_eq!(found.icons, [("a.example".to_string(), vec![1, 0x32]), ("b.example".to_string(), vec![2])]);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn reads_chromium() {
        let home = temp("chrome");
        let root = home.join(".config/google-chrome");
        let profile = root.join("Default");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(root.join("Local State"), r#"{"profile":{"info_cache":{"Default":{"name":"Me"}}}}"#).unwrap();
        std::fs::write(
            profile.join("Bookmarks"),
            r#"{"roots":{
                "bookmark_bar":{"children":[
                    {"type":"url","name":"Bar","url":"https://bar.example/"},
                    {"type":"folder","name":"Work","children":[
                        {"type":"folder","name":"Sub","children":[{"type":"url","name":"W","url":"https://w.example/"}]}]}]},
                "other":{"children":[{"type":"url","name":"O","url":"https://o.example/"},
                                     {"type":"url","name":"JS","url":"javascript:void(0)"}]},
                "synced":{"children":[]}}}"#,
        )
        .unwrap();
        let ext = "aapbdbdomjkkjkaonfhkkikfgjllcleb";
        let side = "cjpalhdlnbpafiamejdnhcphjbkeiagm";
        let dev = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let gone = "cccccccccccccccccccccccccccccccc";
        let dev_dir = home.join("src/my-extension");
        std::fs::create_dir_all(&dev_dir).unwrap();
        std::fs::write(dev_dir.join("manifest.json"), "{}").unwrap();
        let dev_dir = dev_dir.display();
        let side_dir = profile.join("Extensions").join(side).join("1.0_0");
        std::fs::create_dir_all(&side_dir).unwrap();
        std::fs::write(side_dir.join("manifest.json"), "{}").unwrap();
        std::fs::write(
            profile.join("Secure Preferences"),
            format!(
                r#"{{"extensions":{{"settings":{{
                    "{ext}":{{"location":1,"from_webstore":true,"state":1,"path":"{ext}/2.0.16_0"}},
                    "{side}":{{"location":1,"from_webstore":false,"manifest":{{"name":"Sideloaded"}}}},
                    "{dev}":{{"location":4,"path":"{dev_dir}","manifest":{{"name":"Mine"}}}},
                    "{gone}":{{"location":4,"path":"/nonexistent/x","manifest":{{"name":"Gone"}}}},
                    "mhjfbmdgcfjbbpaeojofohoefgiehjai":{{"location":5,"manifest":{{"name":"PDF Viewer"}}}},
                    "nmmhkkegccagdldgiimedpiccmgmieda":{{"location":1,"from_webstore":true,"disable_reasons":[1]}}}}}}}}"#
            ),
        )
        .unwrap();
        let mdir = profile.join("Extensions").join(ext).join("2.0.16_0");
        std::fs::create_dir_all(mdir.join("_locales/en")).unwrap();
        std::fs::write(mdir.join("manifest.json"), r#"{"name":"__MSG_extName__","default_locale":"en"}"#).unwrap();
        std::fs::write(mdir.join("_locales/en/messages.json"), r#"{"extname":{"message":"Translate"}}"#).unwrap();
        let db = Connection::open(profile.join("History")).unwrap();
        db.execute_batch(
            "CREATE TABLE urls (id INTEGER PRIMARY KEY, url TEXT, title TEXT);
             CREATE TABLE visits (id INTEGER PRIMARY KEY, url INTEGER, visit_time INTEGER);
             INSERT INTO urls VALUES (1, 'https://bar.example/', 'Bar');
             INSERT INTO urls VALUES (2, 'chrome://settings/', 'Settings');",
        )
        .unwrap();
        let t = (NOW - 60 + CHROMIUM_EPOCH) * 1_000_000;
        db.execute("INSERT INTO visits VALUES (1, 1, ?1), (2, 2, ?1)", [t]).unwrap();
        drop(db);
        let db = Connection::open(profile.join("Favicons")).unwrap();
        db.execute_batch(
            "CREATE TABLE icon_mapping (id INTEGER PRIMARY KEY, page_url TEXT, icon_id INTEGER);
             CREATE TABLE favicon_bitmaps (id INTEGER PRIMARY KEY, icon_id INTEGER, image_data BLOB, width INTEGER);
             INSERT INTO icon_mapping VALUES (1, 'https://bar.example/', 1), (2, 'https://o.example/x', 2);
             INSERT INTO favicon_bitmaps VALUES (1, 1, x'0116', 16), (2, 1, x'0164', 64), (3, 2, x'', 16);",
        )
        .unwrap();
        drop(db);
        let sources = find(&home);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].label(), "Google Chrome");
        let found = read(&sources[0], NOW).unwrap();
        let folders: Vec<(&str, &str)> = found.bookmarks.iter().map(|b| (b.url.as_str(), b.folder.as_str())).collect();
        assert_eq!(
            folders,
            [("https://bar.example/", ""), ("https://w.example/", "Work"), ("https://o.example/", "Other Bookmarks")]
        );
        assert_eq!(found.history, [Visit { url: "https://bar.example/".into(), title: "Bar".into(), time: NOW - 60 }]);
        // 64 px is nearer 32 than 16 is not: |64-32| = 32 > |16-32| = 16
        assert_eq!(found.icons, [("bar.example".to_string(), vec![1, 0x16])]);
        assert_eq!(
            found.extensions,
            [
                Extension { id: dev.into(), name: "Mine".into(), from: Origin::Folder(home.join("src/my-extension")) },
                Extension {
                    id: side.into(),
                    name: "Sideloaded".into(),
                    from: Origin::Package { copy: Some(side_dir) }
                },
                Extension {
                    id: ext.into(),
                    name: "Translate".into(),
                    from: Origin::Package { copy: Some(mdir.clone()) }
                },
            ]
        );
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn several_profiles_have_names() {
        let home = temp("profiles");
        let root = home.join(".config/chromium");
        for d in ["Default", "Profile 1"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
            std::fs::write(root.join(d).join("Bookmarks"), "{}").unwrap();
        }
        std::fs::write(
            root.join("Local State"),
            r#"{"profile":{"info_cache":{"Profile 1":{"name":"Work"},"Default":{"name":"Person 1"}}}}"#,
        )
        .unwrap();
        let labels: Vec<String> = find(&home).iter().map(Source::label).collect();
        assert_eq!(labels, ["Chromium (Person 1)", "Chromium (Work)"]);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn broken_databases() {
        let dir = temp("broken");
        let work = temp("broken-work");
        for name in ["places.sqlite", "favicons.sqlite", "Favicons", "History"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        std::fs::write(dir.join("Bookmarks"), "{}").unwrap();
        let said = |r: Result<(), String>, name: &str| assert!(r.unwrap_err().starts_with(name), "{name}");
        said(firefox_icons(&dir, &work).map(|_| ()), "favicons.sqlite: ");
        said(chromium_icons(&dir, &work).map(|_| ()), "Favicons: ");
        said(read_firefox(&dir, &work, 0).map(|_| ()), "places.sqlite: ");
        said(read_chromium(&dir, &work, 0).map(|_| ()), "History: ");
        assert!(open_copy(&dir.join("none"), &work).is_err());
        std::fs::remove_dir_all(dir).unwrap();
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn odd_bookmarks() {
        let node = serde_json::json!({"children": [
            {"type": "separator"}, {"type": "url", "url": "javascript:1"},
            {"type": "url", "url": "https://a.example/", "name": ""}
        ]});
        let mut out = Vec::new();
        walk_chromium(&node, true, "", &mut Vec::new(), &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].title, "https://a.example/");
    }
}
