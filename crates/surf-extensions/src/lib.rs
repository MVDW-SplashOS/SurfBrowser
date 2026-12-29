//! Chrome extensions for SurfBrowser.
//!
//! Chromium's extension system runs inside CEF, but its installer needs
//! Chrome's windows (its dialogs crash a windowless browser). So
//! SurfBrowser installs extensions itself and hands Chromium the folders, at
//! start-up (`--load-extension`) and as they are added, with our CEF's
//! `extension_load` message (a stock CEF has no such API):
//!
//! ```text
//! <root>/registry.json            what is installed, enabled or not
//! <root>/<id>/current/            a Web Store extension, unpacked
//! <root>/<id>/update/             a newer version, swapped in at the next start
//!                                 (at once when the user installs it again)
//! ```
//!
//! Web Store packages are verified (see [`crx`]) and unpacked with the
//! developer's key in the manifest, so Chromium gives them their store id.
//! Extensions loaded from a folder ("unpacked", for developers) stay where
//! they are.

pub mod access;
pub mod crx;
pub mod json_file;
pub mod manifest;

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub use access::SiteAccess;
pub use manifest::Manifest;

/// The Chromium version Web Store requests claim (the engine's milestone).
pub const CHROME_VERSION: &str = "158.0.0.0";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// From the Chrome Web Store (updated from it).
    Store,
    /// A folder on the computer (an extension being developed).
    Folder(PathBuf),
}

#[derive(Clone, Debug)]
pub struct Extension {
    pub id: String,
    pub source: Source,
    pub enabled: bool,
    /// Where Chromium loads it from.
    pub dir: PathBuf,
    pub manifest: Manifest,
}

impl Extension {
    pub fn icon_path(&self) -> Option<PathBuf> {
        self.manifest.icon_path(&self.dir)
    }

    pub fn url(&self, path: &str) -> String {
        format!("chrome-extension://{}/{}", self.id, path.trim_start_matches('/'))
    }
}

/// Downloads a URL's body (the browser passes one built on its HTTP client).
pub type Fetch<'a> = &'a dyn Fn(&str) -> Result<Vec<u8>, String>;

/// The installed extensions, kept in `<root>/registry.json`.
pub struct Registry {
    root: PathBuf,
    entries: Vec<Value>,
}

/// registry.json.
#[derive(Default, Serialize, Deserialize)]
struct Listed {
    extensions: Vec<Value>,
}

/// The Web Store extensions there are files of, for when the list of them
/// is damaged. Off: which ones the user had turned off is not known.
fn found(root: &Path) -> Vec<Value> {
    let Ok(folders) = std::fs::read_dir(root) else { return Vec::new() };
    let mut ids: Vec<_> = folders
        .flatten()
        .filter(|f| f.path().join("current/manifest.json").is_file())
        .map(|f| f.file_name().to_string_lossy().into_owned())
        .filter(|id| crx::is_id(id))
        .collect();
    ids.sort();
    ids.into_iter().map(|id| json!({ "id": id, "enabled": false })).collect()
}

impl Registry {
    pub fn open(root: &Path) -> Self {
        let mut entries = match json_file::read::<Listed>(&root.join("registry.json")) {
            Ok(listed) => listed.unwrap_or_default().extensions,
            Err(e) => {
                let found = found(root);
                log::warn!("extensions: {e}; {} found by their files, turned off", found.len());
                found
            }
        };
        entries.retain(|e| e["id"].as_str().is_some_and(crx::is_id));
        Self { root: root.to_path_buf(), entries }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn save(&self) -> Result<(), String> {
        json_file::write(&self.root.join("registry.json"), &Listed { extensions: self.entries.clone() })
    }

    fn dir_of(&self, entry: &Value) -> PathBuf {
        match entry["path"].as_str() {
            Some(path) => PathBuf::from(path),
            None => self.root.join(entry["id"].as_str().unwrap_or_default()).join("current"),
        }
    }

    /// Every installed extension (unreadable ones left out, with a warning).
    pub fn list(&self) -> Vec<Extension> {
        self.entries
            .iter()
            .filter_map(|e| {
                let id = e["id"].as_str()?.to_string();
                let dir = self.dir_of(e);
                let manifest = Manifest::read(&dir).inspect_err(|err| log::warn!("extension {id}: {err}")).ok()?;
                let source = match e["path"].as_str() {
                    Some(p) => Source::Folder(PathBuf::from(p)),
                    None => Source::Store,
                };
                Some(Extension { id, source, enabled: e["enabled"].as_bool().unwrap_or(true), dir, manifest })
            })
            .collect()
    }

    pub fn get(&self, id: &str) -> Option<Extension> {
        self.list().into_iter().find(|e| e.id == id)
    }

    /// Start-up housekeeping, before Chromium starts: staged updates are
    /// swapped in, and folders of removed extensions are deleted.
    pub fn prepare(&self) {
        let Ok(entries) = std::fs::read_dir(&self.root) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if !path.is_dir() || !crx::is_id(&name) {
                continue;
            }
            let known = self.entries.iter().any(|e| e["id"] == name.as_str() && e["path"].is_null());
            if !known {
                log::info!("extension {name}: removing its files");
                let _ = std::fs::remove_dir_all(&path);
                continue;
            }
            self.apply_update(&name);
            fix_manifest(&path.join("current"));
            for leftover in ["new", "old"] {
                let _ = std::fs::remove_dir_all(path.join(leftover));
            }
        }
    }

    /// A newer version of `id` waits to be swapped in.
    pub fn has_update(&self, id: &str) -> bool {
        self.root.join(id).join("update/manifest.json").is_file()
    }

    /// Swaps in `id`'s staged update, if there is one (it must not run).
    pub fn apply_update(&self, id: &str) {
        let path = self.root.join(id);
        let update = path.join("update");
        if !update.join("manifest.json").is_file() {
            return;
        }
        let old = path.join("old");
        let _ = std::fs::remove_dir_all(&old);
        let swapped = std::fs::rename(path.join("current"), &old)
            .or_else(|e| if path.join("current").exists() { Err(e) } else { Ok(()) })
            .and_then(|()| std::fs::rename(&update, path.join("current")));
        match swapped {
            Ok(()) => log::info!("extension {id}: updated"),
            Err(e) => log::warn!("extension {id}: cannot apply its update: {e}"),
        }
        let _ = std::fs::remove_dir_all(&old);
    }

    /// Deletes a removed extension's files (it no longer runs). Folders the
    /// user added stay.
    pub fn delete_files(&self, id: &str) {
        if crx::is_id(id) && !self.entries.iter().any(|e| e["id"] == id) {
            let _ = std::fs::remove_dir_all(self.root.join(id));
        }
    }

    /// Installs (or reinstalls) `id` from the Chrome Web Store: [`stage`]
    /// then [`Registry::commit`].
    pub fn install_from_store(&mut self, id: &str, fetch: Fetch) -> Result<Extension, String> {
        let staged = stage(&self.root, id, fetch)?;
        self.commit(staged)
    }

    /// Installs a downloaded package. A new extension goes straight to
    /// `current`; one already installed (and so loaded) gets its new version
    /// staged for the next start.
    pub fn commit(&mut self, staged: Staged) -> Result<Extension, String> {
        let Staged { id, manifest, dir: staging } = staged;
        let id = id.as_str();
        let ext_dir = self.root.join(id);
        let installed = self.entries.iter().any(|e| e["id"] == id);
        let target = ext_dir.join(if installed && ext_dir.join("current").exists() { "update" } else { "current" });
        let _ = std::fs::remove_dir_all(&target);
        std::fs::rename(&staging, &target).map_err(|e| format!("{}: {e}", target.display()))?;
        // (an update changes nothing in the registry, which may have changed
        // since the update check in the background read it)
        if !installed {
            self.entries.push(json!({ "id": id, "enabled": true }));
            self.save()?;
        }
        Ok(Extension {
            id: id.to_string(),
            source: Source::Store,
            enabled: true,
            dir: ext_dir.join("current"),
            manifest,
        })
    }

    /// Adds an extension from a folder (it is loaded from there).
    pub fn add_folder(&mut self, dir: &Path) -> Result<Extension, String> {
        let dir = dir.canonicalize().map_err(|e| format!("{}: {e}", dir.display()))?;
        let manifest = Manifest::read(&dir)?;
        if manifest.manifest_version < 2 {
            return Err("manifest.json has no manifest_version".into());
        }
        // Chromium's id for an unpacked extension: its key's, else its path's
        let key = manifest::parse_json(&std::fs::read_to_string(dir.join("manifest.json")).unwrap_or_default())
            .ok()
            .and_then(|v| v["key"].as_str().map(String::from));
        let id = match key {
            Some(k) => {
                use base64::Engine;
                let bytes =
                    base64::engine::general_purpose::STANDARD.decode(k.trim()).map_err(|e| format!("key: {e}"))?;
                crx::id_from_bytes(&bytes)
            }
            None => crx::id_from_bytes(dir.as_os_str().as_encoded_bytes()),
        };
        self.entries.retain(|e| e["id"] != id.as_str());
        self.entries.push(json!({ "id": id, "enabled": true, "path": dir.to_string_lossy() }));
        self.save()?;
        Ok(Extension { id, source: Source::Folder(dir.clone()), enabled: true, dir, manifest })
    }

    /// Pinned extensions have a button of their own on the toolbar; the
    /// others are in the extensions menu (as in Chrome; new ones unpinned).
    pub fn is_pinned(&self, id: &str) -> bool {
        self.entries.iter().any(|e| e["id"] == id && e["pinned"].as_bool() == Some(true))
    }

    pub fn set_pinned(&mut self, id: &str, pinned: bool) -> Result<(), String> {
        for e in self.entries.iter_mut().filter(|e| e["id"] == id) {
            e["pinned"] = pinned.into();
        }
        self.save()
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<(), String> {
        for e in self.entries.iter_mut().filter(|e| e["id"] == id) {
            e["enabled"] = enabled.into();
        }
        self.save()
    }

    /// Removes `id`; its files go with [`Registry::delete_files`], or at the
    /// next start while it is still loaded.
    pub fn remove(&mut self, id: &str) -> Result<(), String> {
        self.entries.retain(|e| e["id"] != id);
        self.save()
    }

    /// Whether the daily update check is due.
    pub fn updates_due(&self, now: SystemTime) -> bool {
        let stamp = self.root.join("checked");
        let Ok(when) = std::fs::metadata(stamp).and_then(|m| m.modified()) else { return true };
        now.duration_since(when).map_or(true, |age| age > Duration::from_secs(24 * 3600))
    }

    /// Asks the Web Store for newer versions and stages them. Returns the
    /// names of the updated extensions.
    pub fn check_updates(&mut self, fetch: Fetch) -> Vec<String> {
        let mut updated = Vec::new();
        let mut failed = false;
        for ext in self.list().into_iter().filter(|e| e.source == Source::Store) {
            let check = fetch(&update_check_url(&ext.id, &ext.manifest.version))
                .map(|xml| parse_update(&String::from_utf8_lossy(&xml)));
            match check {
                Ok(Some((version, _))) if newer(&version, &ext.manifest.version) => {
                    match self.install_from_store(&ext.id, fetch) {
                        Ok(_) => updated.push(ext.manifest.name.clone()),
                        Err(e) => {
                            failed = true;
                            log::warn!("extension {}: update to {version} failed: {e}", ext.id);
                        }
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    failed = true;
                    log::warn!("extension {}: update check failed: {e}", ext.id);
                }
            }
        }
        if !failed {
            let _ = std::fs::create_dir_all(&self.root);
            let _ = std::fs::write(self.root.join("checked"), b"");
        }
        updated
    }
}

/// A downloaded, verified and unpacked package, not installed yet.
pub struct Staged {
    pub id: String,
    pub manifest: Manifest,
    dir: PathBuf,
}

impl Staged {
    pub fn discard(self) {
        let _ = std::fs::remove_dir_all(&self.dir);
        // the extension's folder, when nothing else is in it
        if let Some(parent) = self.dir.parent() {
            let _ = std::fs::remove_dir(parent);
        }
    }
}

/// Why an extension could not be added: the Web Store does not have it.
pub const NOT_IN_STORE: &str = "It is not in the Chrome Web Store, or not any more.";

/// Downloads `id` from the Chrome Web Store, verifies it and unpacks it
/// next to where it will be installed (`<root>/<id>/new`). Works off the
/// main thread: it only touches that folder.
pub fn stage(root: &Path, id: &str, fetch: Fetch) -> Result<Staged, String> {
    if !crx::is_id(id) {
        return Err(format!("“{id}” is not an extension id"));
    }
    // 404: an id the store never had
    let bytes =
        fetch(&download_url(id)).map_err(|e| if e.ends_with("status code 404") { NOT_IN_STORE.into() } else { e })?;
    if bytes.is_empty() {
        // the store's answer for what it does not (or no longer) offer
        return Err(NOT_IN_STORE.into());
    }
    let crx = crx::Crx::parse(bytes, Some(id))?;
    let dir = root.join(id).join("new");
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(e) = crx.unpack(&dir) {
        // (what was unpacked so far)
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }
    fix_manifest(&dir);
    let manifest = Manifest::read(&dir)?;
    Ok(Staged { id: id.to_string(), manifest, dir })
}

/// Stages a copy of an extension another Chromium installed (its
/// `Extensions/<id>/<version>` folder), for one the Web Store does not
/// have: sideloaded packages, ungoogled-chromium's installs. Chromium wrote
/// the package's public key into that manifest, so the id stays; without
/// one (or another id) it is not the extension it claims to be.
pub fn stage_folder(root: &Path, id: &str, src: &Path) -> Result<Staged, String> {
    if !crx::is_id(id) {
        return Err(format!("“{id}” is not an extension id"));
    }
    let text = std::fs::read_to_string(src.join("manifest.json")).map_err(|e| format!("manifest.json: {e}"))?;
    let value = manifest::parse_json(&text).map_err(|e| format!("manifest.json: {e}"))?;
    let key = value["key"].as_str().ok_or("its manifest has no key, so its id is unknown")?;
    use base64::Engine;
    let key = base64::engine::general_purpose::STANDARD.decode(key.trim()).map_err(|e| format!("key: {e}"))?;
    if crx::id_from_bytes(&key) != id {
        return Err("its key belongs to another extension".into());
    }
    let dir = root.join(id).join("new");
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(e) = copy_tree(src, &dir) {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }
    fix_manifest(&dir);
    let manifest = Manifest::read(&dir)?;
    if manifest.manifest_version < 2 {
        let _ = std::fs::remove_dir_all(&dir);
        return Err("manifest.json has no manifest_version".into());
    }
    Ok(Staged { id: id.to_string(), manifest, dir })
}

/// Makes an installed copy's manifest one Surf can serve.
///
/// `use_dynamic_url` in `web_accessible_resources` makes
/// `runtime.getURL()` give addresses with a per-session id in place of the
/// extension's; CEF's pages cannot load those, so pictures an extension
/// puts in a page (SponsorBlock's player buttons) stay broken. Without it
/// the resources are served at the extension's own address, which pages
/// may load as before. Folders the user added are left as they are.
pub fn fix_manifest(dir: &Path) {
    let path = dir.join("manifest.json");
    let Ok(text) = std::fs::read_to_string(&path) else { return };
    if !text.contains("use_dynamic_url") {
        return;
    }
    let Ok(mut value) = manifest::parse_json(&text) else { return };
    let mut changed = false;
    if let Some(list) = value["web_accessible_resources"].as_array_mut() {
        for entry in list.iter_mut().filter_map(serde_json::Value::as_object_mut) {
            changed |= entry.remove("use_dynamic_url").is_some();
        }
    }
    if !changed {
        return;
    }
    let Ok(out) = serde_json::to_string_pretty(&value) else { return };
    match std::fs::write(&path, out) {
        Ok(()) => log::info!("{}: no dynamic resource addresses", path.display()),
        Err(e) => log::warn!("{}: {e}", path.display()),
    }
}

/// Copies files and folders (no links; not Chromium's own `_metadata`,
/// its hashes of the store package).
fn copy_tree(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("{}: {e}", dst.display()))?;
    for entry in std::fs::read_dir(src).map_err(|e| format!("{}: {e}", src.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        if name == "_metadata" {
            continue;
        }
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        let to = dst.join(&name);
        if kind.is_dir() {
            copy_tree(&entry.path(), &to)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), &to).map_err(|e| format!("{}: {e}", entry.path().display()))?;
        }
    }
    Ok(())
}

/// Where the Web Store serves an extension's newest package.
pub fn download_url(id: &str) -> String {
    format!(
        "https://clients2.google.com/service/update2/crx?response=redirect&prodversion={CHROME_VERSION}\
         &acceptformat=crx3&x=id%3D{id}%26installsource%3Dondemand%26uc"
    )
}

fn update_check_url(id: &str, version: &str) -> String {
    format!(
        "https://clients2.google.com/service/update2/crx?prodversion={CHROME_VERSION}&acceptformat=crx3\
         &x=id%3D{id}%26v%3D{version}%26uc"
    )
}

/// The version and package address in an update check's answer, when it
/// offers one.
pub fn parse_update(xml: &str) -> Option<(String, String)> {
    let start = xml.find("<updatecheck")?;
    let element = &xml[start..start + xml[start..].find('>')?];
    let attr = |name: &str| {
        let at = element.find(&format!(" {name}=\""))? + name.len() + 3;
        let value = &element[at..at + element[at..].find('"')?];
        Some(value.replace("&amp;", "&"))
    };
    if attr("status").as_deref() != Some("ok") {
        return None;
    }
    Some((attr("version")?, attr("codebase")?))
}

/// Whether dotted version `a` is newer than `b`.
pub fn newer(a: &str, b: &str) -> bool {
    let parts = |v: &str| v.split('.').map(|p| p.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    let (a, b) = (parts(a), parts(b));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enabled(root: &Path) -> Vec<PathBuf> {
        Registry::open(root).list().into_iter().filter(|e| e.enabled).map(|e| e.dir).collect()
    }

    #[test]
    fn drops_dynamic_resource_urls() {
        let dir = std::env::temp_dir().join(format!("surf-ext-fix-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = r#"{ "manifest_version": 3, "key": "abc",
            "web_accessible_resources": [{ "resources": ["icons/a.svg"], "matches": ["<all_urls>"], "use_dynamic_url": true }] }"#;
        std::fs::write(dir.join("manifest.json"), manifest).unwrap();
        fix_manifest(&dir);
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("manifest.json")).unwrap()).unwrap();
        let entry = &v["web_accessible_resources"][0];
        assert!(entry.get("use_dynamic_url").is_none());
        assert_eq!(entry["resources"][0], "icons/a.svg");
        assert_eq!(v["key"], "abc");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn versions() {
        assert!(newer("1.10", "1.9"));
        assert!(newer("2025.1.2", "2025.1"));
        assert!(!newer("1.0", "1.0.0"));
        assert!(!newer("1.2", "1.10"));
    }

    #[test]
    fn update_answers() {
        let ok = r#"<?xml version="1.0"?><gupdate><app appid="x" status="ok"><updatecheck codebase="https://a.example/x.crx?a=1&amp;b=2" hash_sha256="00" size="9" status="ok" version="2.0"/></app></gupdate>"#;
        assert_eq!(parse_update(ok), Some(("2.0".into(), "https://a.example/x.crx?a=1&b=2".into())));
        assert_eq!(parse_update(r#"<updatecheck status="noupdate"/>"#), None);
    }

    #[test]
    fn install_update_remove() {
        let root = std::env::temp_dir().join(format!("surf-ext-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let v1 = crx::tests::zip_of(&[("manifest.json", r#"{"name":"E","version":"1.0","manifest_version":3}"#)]);
        let (crx1, id) = crx::tests::make_crx(&v1, false);
        let mut reg = Registry::open(&root);
        let ext = reg.install_from_store(&id, &|_| Ok(crx1.clone())).unwrap();
        assert_eq!(ext.manifest.version, "1.0");
        assert_eq!(enabled(&root), vec![root.join(&id).join("current")]);

        // a reinstall of a loaded extension waits for the next start; the
        // package is signed by another key here, so it must be refused
        let v2 = crx::tests::zip_of(&[("manifest.json", r#"{"name":"E","version":"2.0","manifest_version":3}"#)]);
        let (crx2, _) = crx::tests::make_crx(&v2, false);
        assert!(reg.install_from_store(&id, &|_| Ok(crx2.clone())).is_err());
        reg.install_from_store(&id, &|_| Ok(crx1.clone())).unwrap();
        assert!(root.join(&id).join("update/manifest.json").is_file());
        Registry::open(&root).prepare();
        assert!(!root.join(&id).join("update").exists());
        assert_eq!(Registry::open(&root).get(&id).unwrap().manifest.version, "1.0");

        assert!(!reg.is_pinned(&id));
        reg.set_pinned(&id, true).unwrap();
        assert!(Registry::open(&root).is_pinned(&id));
        reg.set_enabled(&id, false).unwrap();
        assert!(enabled(&root).is_empty());
        reg.remove(&id).unwrap();
        assert!(root.join(&id).exists()); // still loaded until the next start
        Registry::open(&root).prepare();
        assert!(!root.join(&id).exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn copies_of_another_browsers_install() {
        let root = std::env::temp_dir().join(format!("surf-ext-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // what Chromium leaves in Extensions/<id>/<version>: the package with
        // its key in the manifest, and its _metadata
        let zip = crx::tests::zip_of(&[("manifest.json", r#"{"name":"S","version":"1.2","manifest_version":3}"#)]);
        let (package, id) = crx::tests::make_crx(&zip, false);
        let installed = root.join("chromium").join(&id).join("1.2_0");
        crx::Crx::parse(package, Some(&id)).unwrap().unpack(&installed).unwrap();
        std::fs::create_dir_all(installed.join("_metadata")).unwrap();
        std::fs::write(installed.join("_metadata/verified_contents.json"), "[]").unwrap();

        let mut reg = Registry::open(&root.join("surf"));
        let staged = stage_folder(reg.root(), &id, &installed).unwrap();
        let ext = reg.commit(staged).unwrap();
        assert_eq!(ext.manifest.version, "1.2");
        assert!(ext.dir.join("manifest.json").is_file());
        assert!(!ext.dir.join("_metadata").exists());
        // a folder claiming another id, or without a key, is refused
        let other = "a".repeat(32);
        assert!(stage_folder(reg.root(), &other, &installed).is_err());
        std::fs::write(installed.join("manifest.json"), r#"{"name":"S","version":"1.2","manifest_version":3}"#)
            .unwrap();
        assert!(stage_folder(reg.root(), &id, &installed).is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn folders_keep_chromiums_id() {
        let root = std::env::temp_dir().join(format!("surf-ext-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("manifest.json"), r#"{"name":"Dev","version":"0.1","manifest_version":3}"#).unwrap();
        let mut reg = Registry::open(&root.join("reg"));
        let ext = reg.add_folder(&src).unwrap();
        assert_eq!(ext.id, crx::id_from_bytes(src.canonicalize().unwrap().as_os_str().as_encoded_bytes()));
        assert_eq!(enabled(&root.join("reg")), vec![src.canonicalize().unwrap()]);
        // a folder extension's files are not ours to delete
        reg.remove(&ext.id).unwrap();
        Registry::open(&root.join("reg")).prepare();
        assert!(src.join("manifest.json").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    fn temp(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("surf-ext-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn package(version: &str) -> (Vec<u8>, String) {
        let manifest = format!(r#"{{"name":"E","version":"{version}","manifest_version":3}}"#);
        crx::tests::make_crx(&crx::tests::zip_of(&[("manifest.json", &manifest)]), false)
    }

    #[test]
    fn looks_for_updates() {
        let root = temp("updates");
        let (old, id) = package("1.0");
        let mut reg = Registry::open(&root);
        assert!(reg.updates_due(SystemTime::now()));
        reg.install_from_store(&id, &|_| Ok(old.clone())).unwrap();
        // the same version, no answer, one whose package does not come, one that does
        let answer = |v: &str| format!(r#"<updatecheck codebase="https://a.example/x" version="{v}" status="ok"/>"#);
        let check = |url: &str| url.contains("%26v%3D1.0");
        assert!(reg.check_updates(&|_| Ok(answer("1.0").into_bytes())).is_empty());
        assert!(!reg.updates_due(SystemTime::now()));
        assert!(reg.updates_due(SystemTime::now() + Duration::from_secs(25 * 3600)));
        std::fs::remove_file(root.join("checked")).unwrap();
        assert!(reg.check_updates(&|_| Err("offline".into())).is_empty());
        let broken = |url: &str| if check(url) { Ok(answer("2.0").into_bytes()) } else { Err("offline".into()) };
        assert!(reg.check_updates(&broken).is_empty());
        assert!(reg.updates_due(SystemTime::now()));
        let good = |url: &str| if check(url) { Ok(answer("2.0").into_bytes()) } else { Ok(old.clone()) };
        assert_eq!(reg.check_updates(&good), ["E"]);
        assert!(reg.has_update(&id));
        // it is there already: swapped in, unless what is there cannot go
        reg.apply_update(&id);
        assert!(!reg.has_update(&id));
        reg.apply_update(&id);
        std::fs::remove_dir_all(root.join(&id).join("current")).unwrap();
        std::fs::create_dir_all(root.join(&id).join("update")).unwrap();
        std::fs::write(root.join(&id).join("update/manifest.json"), "{}").unwrap();
        reg.apply_update(&id);
        assert!(root.join(&id).join("current/manifest.json").is_file());
        reg.delete_files(&id); // still installed
        assert!(root.join(&id).exists());
        reg.remove(&id).unwrap();
        reg.delete_files(&id);
        assert!(!root.join(&id).exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_damaged_list_deletes_nothing() {
        let root = temp("damaged");
        let (package, id) = package("1.0");
        let mut reg = Registry::open(&root);
        reg.install_from_store(&id, &|_| Ok(package.clone())).unwrap();
        std::fs::write(root.join("registry.json"), r#"{"extensions": [{"id""#).unwrap();
        let mut reg = Registry::open(&root);
        reg.prepare();
        assert!(!reg.get(&id).unwrap().enabled);
        // turned on again: listed, also at the next start
        reg.set_enabled(&id, true).unwrap();
        assert!(json_file::damaged_copy(&root.join("registry.json")).is_file());
        Registry::open(&root).prepare();
        assert_eq!(enabled(&root), vec![root.join(&id).join("current")]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn what_the_store_does_not_have() {
        let root = temp("store");
        let id = "a".repeat(32);
        let why = |fetch: Fetch| stage(&root, &id, fetch).err().unwrap();
        assert!(stage(&root, "x", &|_| Ok(Vec::new())).err().unwrap().contains("not an extension id"));
        assert_eq!(why(&|_| Err("http status code 404".into())), NOT_IN_STORE);
        assert_eq!(why(&|_| Err("offline".into())), "offline");
        assert_eq!(why(&|_| Ok(Vec::new())), NOT_IN_STORE);
        let (good, id) = package("1.0");
        stage(&root, &id, &|_| Ok(good.clone())).unwrap().discard();
        assert!(!root.join(&id).exists());
        // too large: nothing of it stays
        let (large, id) = crx::tests::make_crx(&crx::tests::zip_of(&[("a", &"0".repeat(3 << 20))]), false);
        assert!(stage(&root, &id, &|_| Ok(large.clone())).err().unwrap().contains("2 MB"));
        assert!(!root.join(&id).join("new").exists());
        // no place for the list of extensions
        std::fs::write(root.join("file"), "").unwrap();
        assert!(Registry::open(&root.join("file")).set_enabled("x", true).is_err());
        std::fs::create_dir_all(root.join("registry.json/x")).unwrap();
        assert!(Registry::open(&root).set_enabled("x", true).is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn folders_that_are_none() {
        let root = temp("folders");
        let (src, id) = (root.join("src"), "a".repeat(32));
        std::fs::create_dir_all(src.join("js")).unwrap();
        std::fs::write(src.join("js/a.js"), "1").unwrap();
        let write = |text: String| std::fs::write(src.join("manifest.json"), text).unwrap();
        let mut reg = Registry::open(&root.join("reg"));
        write(r#"{"name":"x"}"#.into());
        assert!(reg.add_folder(&src).unwrap_err().contains("manifest_version"));
        write(r#"{"name":"x","manifest_version":3,"key":"?"}"#.into());
        assert!(reg.add_folder(&src).unwrap_err().starts_with("key"));
        // one with a key has the key's id
        write(r#"{"name":"x","manifest_version":3,"key":"AAAA"}"#.into());
        let key_id = crx::id_from_bytes(&[0; 3]);
        assert_eq!(reg.add_folder(&src).unwrap().id, key_id);
        // copies of another browser's: an id that is none, no version, no place
        assert!(stage_folder(&root, "x", &src).err().unwrap().contains("not an extension id"));
        assert!(stage_folder(&root, &id, &src).err().unwrap().contains("another extension"));
        let staged = stage_folder(&root, &key_id, &src).unwrap();
        assert!(staged.dir.join("js/a.js").is_file());
        staged.discard();
        write(r#"{"name":"x","key":"AAAA"}"#.into());
        assert!(stage_folder(&root, &key_id, &src).err().unwrap().contains("manifest_version"));
        std::fs::write(root.join("file"), "").unwrap();
        assert!(stage_folder(&root.join("file"), &key_id, &src).is_err());
        // a manifest with the words elsewhere stays as it is; one we may not write, too
        let text = r#"{"name":"use_dynamic_url"}"#;
        write(text.into());
        fix_manifest(&src);
        assert_eq!(std::fs::read_to_string(src.join("manifest.json")).unwrap(), text);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
