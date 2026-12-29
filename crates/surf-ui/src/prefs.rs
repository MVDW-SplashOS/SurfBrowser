//! The browser's settings. SplashOS Settings shows them (Apps → Browser)
//! from the declaration in `data/settings/com.splashos.Surf.json`, which
//! is installed as `/usr/share/splashos/settings/com.splashos.Surf.json`.
//! It writes the user's choices to
//! `$XDG_CONFIG_HOME/splashos/settings/com.splashos.Surf.json`; the
//! browser reads that file and follows it while it runs.
//!
//! The defaults come from the same declaration (compiled in), so they
//! cannot drift apart. The format: SplashOS developer manual, settings.md.

use gtk::{gio, glib, prelude::*};
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use surf_extensions::json_file;

pub const DECLARATION: &str = include_str!("../../../data/settings/com.splashos.Surf.json");

/// Settings only the browser's own Settings dialog shows (not on SplashOS,
/// where Downloads' rules say where files go).
pub const LOCAL_DECLARATION: &str = r#"{
  "groups": [
    {
      "title": "Downloads",
      "settings": [
        {
          "key": "download-folder",
          "type": "folder",
          "title": "Save Files To",
          "default": ""
        },
        {
          "key": "download-ask",
          "type": "switch",
          "title": "Ask Where to Save Each File",
          "default": false
        }
      ]
    },
    {
      "title": "Updates",
      "only": "appimage",
      "settings": [
        {
          "key": "appimage-updates",
          "type": "choice",
          "title": "New Versions of Surf",
          "default": "ask",
          "choices": [
            { "value": "ask", "title": "Ask to Update" },
            { "value": "install", "title": "Update Automatically" },
            { "value": "never", "title": "Do Not Check" }
          ]
        }
      ]
    }
  ]
}"#;

const DEFAULT_SEARCH: &str = "https://duckduckgo.com/?q=%s";

/// The search engines of the "search-engine" choice.
const ENGINES: &[(&str, &str)] = &[
    ("duckduckgo", DEFAULT_SEARCH),
    ("startpage", "https://www.startpage.com/sp/search?query=%s"),
    ("brave", "https://search.brave.com/search?q=%s"),
    ("ecosia", "https://www.ecosia.org/search?q=%s"),
];

/// A setting of the declaration: its default and, for a choice, what is
/// allowed.
struct Declared {
    default: Value,
    choices: Option<Vec<String>>,
}

fn declared() -> Vec<(String, Declared)> {
    let parse = |d: &str| serde_json::from_str::<Value>(d).expect("the declaration is valid JSON");
    let (d, local) = (parse(DECLARATION), parse(LOCAL_DECLARATION));
    let mut out = Vec::new();
    for g in d["groups"].as_array().into_iter().flatten().chain(local["groups"].as_array().into_iter().flatten()) {
        for s in g["settings"].as_array().into_iter().flatten() {
            let Some(key) = s["key"].as_str() else { continue };
            let choices = s["choices"]
                .as_array()
                .map(|cs| cs.iter().filter_map(|c| c["value"].as_str().map(String::from)).collect());
            out.push((key.to_string(), Declared { default: s["default"].clone(), choices }));
        }
    }
    out
}

type Handler = Rc<dyn Fn(&Prefs)>;

thread_local! {
    static CURRENT: RefCell<Option<Prefs>> = const { RefCell::new(None) };
}

struct Inner {
    path: PathBuf,
    declared: Vec<(String, Declared)>,
    values: RefCell<Map<String, Value>>,
    handlers: RefCell<Vec<Handler>>,
    monitor: RefCell<Option<gio::FileMonitor>>,
}

/// The settings, kept up to date with the file.
#[derive(Clone)]
pub struct Prefs(Rc<Inner>);

impl Prefs {
    /// The user's settings file.
    pub fn path() -> PathBuf {
        // (another profile's: in its folder)
        crate::profiles::settings_file().unwrap_or_else(|| {
            glib::user_config_dir().join("splashos/settings").join(format!("{}.json", crate::APP_ID))
        })
    }

    /// The user's settings: one for the whole browser.
    pub fn load() -> Prefs {
        CURRENT.with_borrow_mut(|c| c.get_or_insert_with(|| Prefs::at(&Prefs::path())).clone())
    }

    pub fn at(path: &Path) -> Prefs {
        let p = Prefs(Rc::new(Inner {
            path: path.to_path_buf(),
            declared: declared(),
            values: RefCell::default(),
            handlers: RefCell::default(),
            monitor: RefCell::default(),
        }));
        p.reload();
        // the folder must exist to be watched (Settings writes the file by
        // renaming a new one over it)
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match gio::File::for_path(path).monitor_file(gio::FileMonitorFlags::WATCH_MOVES, None::<&gio::Cancellable>) {
            Ok(m) => {
                let weak = Rc::downgrade(&p.0);
                m.connect_changed(move |_, _, _, event| {
                    use gio::FileMonitorEvent as E;
                    let Some(inner) = weak.upgrade() else { return };
                    if matches!(event, E::ChangesDoneHint | E::Deleted | E::Renamed | E::MovedIn | E::Created) {
                        let p = Prefs(inner);
                        if p.reload() {
                            p.emit();
                        }
                    }
                });
                *p.0.monitor.borrow_mut() = Some(m);
            }
            Err(e) => log::warn!("settings: cannot watch {}: {e}", path.display()),
        }
        p
    }

    /// Change a setting: written to the file (as SplashOS Settings does),
    /// and the browser follows it at once.
    pub fn set(&self, key: &str, value: Value) {
        if self.0.values.borrow().get(key) == Some(&value) {
            return;
        }
        self.0.values.borrow_mut().insert(key.to_string(), value);
        if let Err(e) = json_file::write(&self.0.path, &*self.0.values.borrow()) {
            log::warn!("settings: cannot write: {e}");
        }
        self.emit();
    }

    /// Read the file again; true when something changed. A damaged one
    /// changes nothing.
    fn reload(&self) -> bool {
        let values = match json_file::read::<Map<String, Value>>(&self.0.path) {
            Ok(values) => values.unwrap_or_default(),
            Err(e) => {
                log::warn!("settings: {e}");
                return false;
            }
        };
        let changed = *self.0.values.borrow() != values;
        *self.0.values.borrow_mut() = values;
        changed
    }

    fn emit(&self) {
        let handlers: Vec<_> = self.0.handlers.borrow().clone();
        for h in handlers {
            h(self);
        }
    }

    /// Called after the file changed.
    pub fn connect_changed(&self, f: impl Fn(&Prefs) + 'static) {
        self.0.handlers.borrow_mut().push(Rc::new(f));
    }

    /// The value of `key`: the user's if it fits the declaration, else the
    /// default.
    pub fn get(&self, key: &str) -> Value {
        let Some((_, d)) = self.0.declared.iter().find(|(k, _)| k == key) else { return Value::Null };
        let fits = |v: &&Value| match (&d.default, v) {
            (Value::Bool(_), Value::Bool(_)) | (Value::Number(_), Value::Number(_)) => true,
            (Value::String(_), Value::String(s)) => d.choices.as_ref().is_none_or(|cs| cs.contains(s)),
            _ => false,
        };
        self.0.values.borrow().get(key).filter(fits).cloned().unwrap_or_else(|| d.default.clone())
    }

    fn string(&self, key: &str) -> String {
        self.get(key).as_str().unwrap_or_default().trim().to_string()
    }

    /// Where a search goes, with `%s` for the words.
    pub fn search_template(&self) -> String {
        let engine = self.string("search-engine");
        if let Some((_, url)) = ENGINES.iter().find(|(e, _)| *e == engine) {
            return url.to_string();
        }
        let custom = self.string("search-url");
        if custom.starts_with("https://") || custom.starts_with("http://") {
            custom
        } else {
            DEFAULT_SEARCH.to_string()
        }
    }

    /// Where the search engine's suggestions for `%s` come from (OpenSearch
    /// JSON), when the user wants them and the engine has them.
    pub fn suggest_template(&self) -> Option<String> {
        if self.get("search-suggestions").as_bool() == Some(false) {
            return None;
        }
        let url = match self.string("search-engine").as_str() {
            "duckduckgo" => "https://duckduckgo.com/ac/?q=%s&type=list",
            "startpage" => "https://www.startpage.com/osuggestions?q=%s",
            "brave" => "https://search.brave.com/api/suggest?q=%s",
            "ecosia" => "https://ac.ecosia.org/autocomplete?q=%s&type=list",
            _ => return None,
        };
        Some(url.into())
    }

    /// The search engine's name, as the settings show it ("" for another).
    pub fn search_engine_name(&self) -> String {
        match self.string("search-engine").as_str() {
            "duckduckgo" => "DuckDuckGo",
            "startpage" => "Startpage",
            "brave" => "Brave",
            "ecosia" => "Ecosia",
            _ => "",
        }
        .into()
    }

    /// The languages to check the spelling of; none: it is off.
    pub fn spelling(&self) -> Vec<String> {
        if self.get("spell-check").as_bool() == Some(false) {
            return Vec::new();
        }
        let own = self.string("spell-languages");
        let own = surf_engine::spelling_languages(own.split([',', ' ', ';']).filter(|l| !l.is_empty()));
        if !own.is_empty() {
            return own;
        }
        let system = glib::language_names();
        surf_engine::spelling_languages(system.iter().map(|l| l.as_str()))
    }

    /// The default zoom (percent) and text size (pixels) of pages.
    pub fn page_look(&self) -> (u32, i32) {
        (self.string("page-zoom").parse().unwrap_or(100), self.string("font-size").parse().unwrap_or(16))
    }

    /// What to do about a newer AppImage.
    pub fn updates(&self) -> crate::update::Wanted {
        match self.string("appimage-updates").as_str() {
            "install" => crate::update::Wanted::Install,
            "never" => crate::update::Wanted::Never,
            _ => crate::update::Wanted::Ask,
        }
    }

    /// What new windows and tabs open.
    pub fn start_page(&self) -> String {
        let page = self.string("start-page");
        crate::address::to_uri(&page, DEFAULT_SEARCH).unwrap_or_else(|| "about:blank".into())
    }

    /// Where downloads go when the browser decides (not on SplashOS).
    pub fn download_folder(&self) -> PathBuf {
        let folder = self.string("download-folder");
        if folder.starts_with('/') {
            return PathBuf::from(folder);
        }
        glib::user_special_dir(glib::UserDirectory::Downloads).unwrap_or_else(|| glib::home_dir().join("Downloads"))
    }

    /// Ask where each download goes (not on SplashOS).
    pub fn download_ask(&self) -> bool {
        self.get("download-ask").as_bool().unwrap_or(false)
    }

    pub fn block_ads(&self) -> bool {
        self.get("block-ads").as_bool().unwrap_or(true)
    }

    /// Hide cookie consent banners (I don't care about cookies).
    pub fn block_cookie_banners(&self) -> bool {
        self.get("block-cookie-banners").as_bool().unwrap_or(true)
    }

    /// Bypass paywalls (Bypass Paywalls Clean).
    pub fn bypass_paywalls(&self) -> bool {
        self.get("bypass-paywalls").as_bool().unwrap_or(true)
    }

    /// Try https:// first for http:// addresses.
    /// Memory saver: how long a tab stays hidden before it sleeps (None: never).
    pub fn memory_saver(&self) -> Option<std::time::Duration> {
        let minutes: u64 = self.get("memory-saver").as_str().unwrap_or("60").parse().ok()?;
        (minutes > 0).then(|| std::time::Duration::from_secs(minutes * 60))
    }

    /// Who looks up sites' addresses.
    pub fn secure_dns(&self) -> surf_engine::SecureDns {
        use surf_engine::SecureDns;
        let server = match self.string("secure-dns").as_str() {
            "off" => return SecureDns::Off,
            "quad9" => "https://dns.quad9.net/dns-query".into(),
            "mullvad" => "https://dns.mullvad.net/dns-query".into(),
            "cloudflare" => "https://chrome.cloudflare-dns.com/dns-query".into(),
            // (not one yet, or not an address: as if not chosen)
            "custom" => self.string("secure-dns-server"),
            _ => return SecureDns::Automatic,
        };
        match SecureDns::parse(&server) {
            Some(dns @ SecureDns::Server(_)) => dns,
            _ => SecureDns::Automatic,
        }
    }

    pub fn safe_browsing(&self) -> bool {
        self.get("safe-browsing").as_bool().unwrap_or(true)
    }

    pub fn https_first(&self) -> bool {
        self.get("https-first").as_bool().unwrap_or(true)
    }

    /// The user's own filter rules (uBO / Adblock Plus syntax), one a line.
    pub fn custom_filters(&self) -> String {
        self.get("custom-filters").as_str().unwrap_or_default().to_string()
    }
}

/// Show the browser's page in SplashOS Settings (over D-Bus: Settings
/// starts if it is not running).
pub fn open_in_settings() {
    let panel = format!("app/{}", crate::APP_ID);
    gio::bus_get(gio::BusType::Session, None::<&gio::Cancellable>, move |conn| {
        let conn = match conn {
            Ok(c) => c,
            Err(e) => return log::warn!("settings: no session bus: {e}"),
        };
        let platform: std::collections::HashMap<String, glib::Variant> = Default::default();
        let args = ("show-panel", vec![panel.to_variant()], platform).to_variant();
        conn.call(
            Some("com.splashos.Settings"),
            "/com/splashos/Settings",
            "org.freedesktop.Application",
            "ActivateAction",
            Some(&args),
            None,
            gio::DBusCallFlags::NONE,
            25_000,
            None::<&gio::Cancellable>,
            |r| {
                if let Err(e) = r {
                    log::warn!("settings: cannot open SplashOS Settings: {e}");
                }
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("surf-prefs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("com.splashos.Surf.json")
    }

    #[test]
    fn defaults_come_from_the_declaration() {
        let p = Prefs::at(&temp("defaults"));
        assert_eq!(p.search_template(), DEFAULT_SEARCH);
        assert_eq!(p.start_page(), "about:blank");
        assert!(p.block_ads());
        assert_eq!(p.secure_dns(), surf_engine::SecureDns::Automatic);
        // every engine of the declaration is known (or is "custom")
        let engines = declared().into_iter().find(|(k, _)| k == "search-engine").unwrap().1.choices.unwrap();
        for e in engines {
            assert!(e == "custom" || ENGINES.iter().any(|(x, _)| *x == e), "{e} has no address");
        }
    }

    #[test]
    fn set_writes_the_file() {
        let path = temp("set");
        let p = Prefs::at(&path);
        let seen = Rc::new(std::cell::Cell::new(0));
        let s = seen.clone();
        p.connect_changed(move |_| s.set(s.get() + 1));
        p.set("download-ask", Value::Bool(true));
        p.set("download-ask", Value::Bool(true));
        assert_eq!(seen.get(), 1);
        assert!(p.download_ask());
        assert!(Prefs::at(&path).download_ask());
        p.set("download-folder", Value::String("/srv/files".into()));
        assert_eq!(p.download_folder(), PathBuf::from("/srv/files"));
    }

    /// Every choice a setting declares leads somewhere of its own.
    #[test]
    fn every_choice() {
        use crate::update::Wanted;
        use surf_engine::SecureDns;
        let path = temp("choices");
        let p = Prefs::at(&path);
        let set = |key: &str, value: &str| p.set(key, Value::String(value.into()));
        let mut names = std::collections::HashSet::new();
        for engine in ["duckduckgo", "startpage", "brave", "ecosia"] {
            set("search-engine", engine);
            assert_eq!(p.search_engine_name().to_lowercase(), engine);
            assert!(p.suggest_template().unwrap().contains("%s"));
            names.insert(p.suggest_template());
        }
        assert_eq!(names.len(), 4);
        set("search-engine", "custom");
        assert_eq!((p.search_engine_name().as_str(), p.suggest_template()), ("", None));
        set("search-engine", "brave");
        p.set("search-suggestions", Value::Bool(false));
        assert_eq!(p.suggest_template(), None);

        for (value, wanted) in [("install", Wanted::Install), ("never", Wanted::Never), ("ask", Wanted::Ask)] {
            set("appimage-updates", value);
            assert!(p.updates() == wanted);
        }
        for server in ["quad9", "mullvad", "cloudflare"] {
            set("secure-dns", server);
            assert!(matches!(p.secure_dns(), SecureDns::Server(s) if s.contains(server)));
        }
        set("secure-dns", "off");
        assert_eq!(p.secure_dns(), SecureDns::Off);
        set("secure-dns", "custom");
        assert_eq!(p.secure_dns(), SecureDns::Automatic);
        set("secure-dns-server", "https://dns.example/dns-query");
        assert!(matches!(p.secure_dns(), SecureDns::Server(s) if s.contains("dns.example")));

        set("memory-saver", "0");
        assert_eq!(p.memory_saver(), None);
        set("spell-languages", "nl, de;fr");
        assert_eq!(p.spelling().len(), 3);
        p.set("spell-check", Value::Bool(false));
        assert!(p.spelling().is_empty());
        set("page-zoom", "125");
        assert_eq!(p.page_look().0, 125);
        set("download-folder", "not a path");
        assert!(p.download_folder().is_absolute());
        assert_eq!(p.get("no-such-setting"), Value::Null);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn user_values() {
        let path = temp("values");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"search-engine": "brave", "start-page": "example.com", "block-ads": false}"#)
            .unwrap();
        let p = Prefs::at(&path);
        assert_eq!(p.search_template(), "https://search.brave.com/search?q=%s");
        assert_eq!(p.start_page(), "https://example.com");
        assert!(!p.block_ads());
        // wrong types and unknown choices are ignored
        std::fs::write(&path, r#"{"search-engine": "bing", "block-ads": "no"}"#).unwrap();
        assert!(p.reload());
        assert_eq!((p.search_template().as_str(), p.block_ads()), (DEFAULT_SEARCH, true));
        // a custom engine must be a web address
        std::fs::write(&path, r#"{"search-engine": "custom", "search-url": "https://s.example/?q=%s"}"#).unwrap();
        p.reload();
        assert_eq!(p.search_template(), "https://s.example/?q=%s");
        std::fs::write(&path, r#"{"search-engine": "custom", "search-url": "javascript:alert(%s)"}"#).unwrap();
        p.reload();
        assert_eq!(p.search_template(), DEFAULT_SEARCH);
        // a damaged file changes nothing, and is kept when a setting changes
        std::fs::write(&path, r#"{"block-ads": false}"#).unwrap();
        p.reload();
        std::fs::write(&path, r#"{"block-ads": fal"#).unwrap();
        assert!(!p.reload() && !p.block_ads());
        p.set("spell-check", Value::Bool(false));
        assert_eq!(std::fs::read_to_string(json_file::damaged_copy(&path)).unwrap(), r#"{"block-ads": fal"#);
        assert!(!Prefs::at(&path).block_ads());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
