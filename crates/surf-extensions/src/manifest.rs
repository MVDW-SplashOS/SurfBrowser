//! What the browser needs from an extension's manifest.json: its name (in
//! the user's language), version, icon, toolbar popup, options page and the
//! permissions to show before installing.

use std::path::{Path, PathBuf};

use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub description: String,
    pub manifest_version: u64,
    /// The largest icon, relative to the extension's folder.
    pub icon: Option<String>,
    /// The toolbar button (`action`, or MV2's `browser_action`/`page_action`).
    pub action: Option<Action>,
    /// The options page, relative to the extension's folder.
    pub options_page: Option<String>,
    /// API permissions and host patterns.
    pub permissions: Vec<String>,
    /// Host patterns it may ask for while it runs.
    pub optional_hosts: Vec<String>,
    /// The page it puts in place of the new tab page.
    pub new_tab: Option<String>,
    /// The word that hands the address bar to it.
    pub keyword: Option<String>,
    /// The page that adds panels to the developer tools.
    pub devtools: Option<String>,
    /// Private windows run it on its own ("incognito": "split"): only then
    /// its pages can open there.
    pub split: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Action {
    pub title: String,
    pub popup: Option<String>,
    pub icon: Option<String>,
}

/// JSON as Chromium reads manifests: `//` and `/* */` comments allowed.
pub fn parse_json(text: &str) -> Result<Value, serde_json::Error> {
    let text = text.trim_start_matches('\u{feff}');
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            match c {
                '\\' => {
                    if let Some(n) = chars.next() {
                        out.push(n);
                    }
                }
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                in_string = true;
                out.push(c);
            }
            ('/', Some('/')) => {
                for n in chars.by_ref() {
                    if n == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            ('/', Some('*')) => {
                chars.next();
                let mut last = ' ';
                for n in chars.by_ref() {
                    if last == '*' && n == '/' {
                        break;
                    }
                    last = n;
                }
            }
            _ => out.push(c),
        }
    }
    serde_json::from_str(&out)
}

/// The best icon path in an `icons`-style value: a dict of size → path
/// (largest wins) or one path.
fn best_icon(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Object(map) => map
            .iter()
            .filter_map(|(size, path)| Some((size.parse::<u32>().ok()?, path.as_str()?)))
            .max_by_key(|(size, _)| *size)
            .map(|(_, p)| p.to_string()),
        _ => None,
    }
}

/// The user's languages in Chromium's `_locales` spelling, best first.
fn languages() -> Vec<String> {
    let mut out = Vec::new();
    for var in ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(v) = std::env::var(var) {
            for lang in v.split(':') {
                let lang = lang.split(['.', '@']).next().unwrap_or("");
                if lang.is_empty() || lang == "C" || lang == "POSIX" {
                    continue;
                }
                out.push(lang.to_string());
                if let Some((base, _)) = lang.split_once('_') {
                    out.push(base.to_string());
                }
            }
        }
    }
    out
}

struct Messages(Vec<serde_json::Map<String, Value>>);

impl Messages {
    fn load(dir: &Path, default_locale: Option<&str>) -> Self {
        let mut tables = Vec::new();
        let mut locales = languages();
        locales.extend(default_locale.map(String::from));
        for locale in locales {
            let path = dir.join("_locales").join(&locale).join("messages.json");
            if let Some(Value::Object(map)) = std::fs::read_to_string(path).ok().and_then(|t| parse_json(&t).ok()) {
                // keys are case-insensitive
                tables.push(map.into_iter().map(|(k, v)| (k.to_lowercase(), v)).collect());
            }
        }
        Self(tables)
    }

    /// `__MSG_name__` → the message; other text as it is.
    fn resolve(&self, text: &str) -> String {
        let Some(key) = text.strip_prefix("__MSG_").and_then(|k| k.strip_suffix("__")) else {
            return text.to_string();
        };
        let key = key.to_lowercase();
        self.0
            .iter()
            .find_map(|t| t.get(&key)?.get("message")?.as_str().map(String::from))
            .unwrap_or_else(|| text.to_string())
    }
}

impl Manifest {
    /// Reads `<dir>/manifest.json`.
    pub fn read(dir: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(dir.join("manifest.json")).map_err(|e| format!("manifest.json: {e}"))?;
        let v = parse_json(&text).map_err(|e| format!("manifest.json: {e}"))?;
        Ok(Self::from_value(&v, Some(dir)))
    }

    /// From a manifest's JSON (`dir`, when known, for translated names).
    pub fn from_value(v: &Value, dir: Option<&Path>) -> Self {
        let messages = match dir {
            Some(dir) => Messages::load(dir, v["default_locale"].as_str()),
            None => Messages(Vec::new()),
        };
        let text = |v: &Value| messages.resolve(v.as_str().unwrap_or_default());
        let action = ["action", "browser_action", "page_action"].iter().map(|k| &v[*k]).find(|a| a.is_object());
        let action = action.map(|a| Action {
            title: text(&a["default_title"]),
            popup: a["default_popup"].as_str().filter(|p| !p.is_empty()).map(String::from),
            icon: best_icon(&a["default_icon"]),
        });
        let list = |keys: [&str; 2]| -> Vec<String> {
            let values = keys.iter().flat_map(|k| v[*k].as_array().into_iter().flatten());
            values.filter_map(|p| p.as_str().map(String::from)).collect()
        };
        let mut permissions = list(["permissions", "host_permissions"]);
        // (MV2 has them among the others)
        let mut optional_hosts = list(["optional_permissions", "optional_host_permissions"]);
        optional_hosts.retain(|p| p == "<all_urls>" || p.contains("://"));
        // content scripts read and change the pages they match
        for cs in v["content_scripts"].as_array().into_iter().flatten() {
            for m in cs["matches"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                permissions.push(m.to_string());
            }
        }
        permissions.sort();
        permissions.dedup();
        Self {
            name: text(&v["name"]),
            version: v["version"].as_str().unwrap_or_default().to_string(),
            description: text(&v["description"]),
            manifest_version: v["manifest_version"].as_u64().unwrap_or(0),
            icon: best_icon(&v["icons"]).or_else(|| action.as_ref().and_then(|a| a.icon.clone())),
            options_page: v["options_ui"]["page"].as_str().or_else(|| v["options_page"].as_str()).map(String::from),
            action,
            permissions,
            optional_hosts,
            new_tab: v["chrome_url_overrides"]["newtab"].as_str().filter(|p| !p.is_empty()).map(String::from),
            keyword: Some(text(&v["omnibox"]["keyword"]).trim().to_lowercase()).filter(|k| !k.is_empty()),
            devtools: v["devtools_page"].as_str().filter(|p| !p.is_empty()).map(String::from),
            split: v["incognito"] == "split",
        }
    }

    pub fn icon_path(&self, dir: &Path) -> Option<PathBuf> {
        let icon = self.icon.as_deref()?.trim_start_matches('/');
        Some(dir.join(icon)).filter(|p| p.is_file())
    }

    /// The permissions in words, as Chrome lists them before installing.
    pub fn warnings(&self) -> Vec<String> {
        let mut out = Vec::new();
        let all_sites = self
            .permissions
            .iter()
            .any(|p| matches!(p.as_str(), "<all_urls>" | "*://*/*" | "http://*/*" | "https://*/*" | "file:///*"));
        let sites: Vec<&str> = self
            .permissions
            .iter()
            .filter(|p| {
                p.contains("://")
                    && !p.starts_with("*://*/")
                    && !p.starts_with("http://*/")
                    && !p.starts_with("https://*/")
            })
            .map(|p| p.split("://").nth(1).unwrap_or(p).split('/').next().unwrap_or(p))
            .collect();
        if all_sites {
            out.push("Read and change all your data on all websites".to_string());
        } else if !sites.is_empty() {
            let mut sites = sites;
            sites.sort();
            sites.dedup();
            out.push(format!("Read and change your data on {}", sites.join(", ")));
        }
        if self.new_tab.is_some() {
            out.push("Replace the page you see when opening a new tab".to_string());
        }
        for (perm, words) in [
            ("tabs", "Read your browsing history"),
            ("history", "Read and change your browsing history"),
            ("bookmarks", "Read and change your bookmarks"),
            ("downloads", "Manage your downloads"),
            ("cookies", "Read and change cookies"),
            ("clipboardRead", "Read data you copy and paste"),
            ("clipboardWrite", "Change data you copy and paste"),
            ("nativeMessaging", "Talk to programs on your computer"),
            ("management", "Manage your apps and extensions"),
            ("privacy", "Change your privacy settings"),
            ("proxy", "Read and change your network settings"),
            ("geolocation", "Detect your location"),
            ("notifications", "Show notifications"),
            ("declarativeNetRequest", "Block content on any page"),
            ("webRequest", "Watch the requests pages make"),
            ("desktopCapture", "Capture your screen, when you allow it"),
            ("debugger", "Read and change everything in any page"),
        ] {
            if self.permissions.iter().any(|p| p == perm) {
                out.push(words.to_string());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_comments_and_messages() {
        let dir = std::env::temp_dir().join(format!("surf-manifest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("_locales/en")).unwrap();
        std::fs::write(
            dir.join("manifest.json"),
            r#"{ // a comment
              "name": "__MSG_extName__", "version": "1.2", "manifest_version": 3,
              /* block */ "default_locale": "en",
              "description": "Has // inside a string",
              "icons": {"16": "i16.png", "128": "i128.png", "48": "i48.png"},
              "action": {"default_popup": "popup.html", "default_title": "Pop"},
              "options_ui": {"page": "options.html"},
              "permissions": ["storage", "tabs"], "host_permissions": ["<all_urls>"]
            }"#,
        )
        .unwrap();
        std::fs::write(dir.join("_locales/en/messages.json"), r#"{"EXTNAME": {"message": "Test Ext"}}"#).unwrap();
        let m = Manifest::read(&dir).unwrap();
        assert_eq!(m.name, "Test Ext");
        assert_eq!(m.description, "Has // inside a string");
        assert_eq!(m.icon.as_deref(), Some("i128.png"));
        assert_eq!(m.action.as_ref().unwrap().popup.as_deref(), Some("popup.html"));
        assert_eq!(m.options_page.as_deref(), Some("options.html"));
        assert_eq!(m.warnings(), vec!["Read and change all your data on all websites", "Read your browsing history"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mv2_and_sites() {
        let v: Value = serde_json::from_str(
            r#"{"name":"Old","version":"2","manifest_version":2,"browser_action":{"default_icon":"b.png"},
                "content_scripts":[{"matches":["https://mail.example.com/*"]}]}"#,
        )
        .unwrap();
        let m = Manifest::from_value(&v, None);
        assert_eq!(m.icon.as_deref(), Some("b.png"));
        assert!(m.action.as_ref().unwrap().popup.is_none());
        assert_eq!(m.warnings(), vec!["Read and change your data on mail.example.com"]);
    }

    #[test]
    fn on_its_own_in_private_windows() {
        let split = |v: &str| Manifest::from_value(&serde_json::json!({ "name": "x", "incognito": v }), None).split;
        assert!(split("split") && !split("spanning"));
    }

    #[test]
    fn odd_manifests() {
        assert!(parse_json(r#"{"a": "\\\"x\\"}"#).unwrap()["a"].is_string());
        let v: Value = serde_json::from_str(
            r#"{"name":"__MSG_missing__","version":"1","manifest_version":3,"icons":{"16":"/i.png"},
                "chrome_url_overrides":{"newtab":"tab.html"}}"#,
        )
        .unwrap();
        let m = Manifest::from_value(&v, None);
        assert_eq!(m.name, "__MSG_missing__");
        assert_eq!(m.warnings(), vec!["Replace the page you see when opening a new tab"]);
        let dir = std::env::temp_dir().join(format!("surf-manifest-icon-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(m.icon_path(&dir), None);
        std::fs::write(dir.join("i.png"), "").unwrap();
        assert_eq!(m.icon_path(&dir), Some(dir.join("i.png")));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
