//! Content blocking for SurfBrowser, built on Brave's adblock-rust.
//!
//! Two halves, because Chromium splits the work across processes:
//!
//! * [`Blocker`] lives in the browser process and answers every network
//!   request (it is `Send + Sync`; Chromium asks from its network thread).
//! * [`Cosmetic`] lives in each renderer process and supplies element hiding
//!   and scriptlets for a page at document start. Renderers are sandboxed and
//!   cannot read files, so the browser serializes it ([`Blocker::cosmetic_blob`],
//!   [`Blocker::resources_json`]) and the engine hands the bytes over.
//!
//! On disk (see [`Blocker::load_dirs`]):
//!
//! ```text
//! <dir>/lists/*.txt      filter lists; `ubo-*` lists may use trusted scriptlets
//! <dir>/resources.json   scriptlets + redirect resources (tools/ubo_resources.py,
//!                        then `surf-adblock-resources`)
//! ```
//!
//! Several such directories stack: the package's copy under /usr/share and
//! the user's, where [`update`] keeps fresh lists. A file in an earlier
//! directory wins over one with the same name in a later one.
//!
//! Building the engines from ~150k rules takes 0.1 s (release) to 1 s
//! (debug); [`Blocker::load_dir_cached`] keeps them, serialized, in a cache
//! file keyed by a hash of every input, so a start with unchanged lists only
//! deserializes.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use adblock::Engine;
use adblock::lists::{FilterSet, ParseOptions, RuleTypes};
use adblock::resources::{PermissionMask, Resource};

mod conditions;
pub mod update;

/// uBO's own lists may use trusted scriptlets (`requiresTrust`); that is how
/// its YouTube rules rewrite player responses. Other lists may not.
pub const TRUSTED: PermissionMask = PermissionMask::from_bits(1);

/// Runs in every frame at script-context creation; see `cosmetic.js`.
/// Evaluates to `function (query, selectors, generic)`.
pub const BOOTSTRAP_JS: &str = include_str!("cosmetic.js");

pub struct List {
    pub name: String,
    pub text: String,
    pub trusted: bool,
}

impl List {
    /// Lists whose file name starts with `ubo-` are trusted.
    pub fn from_file(path: &Path) -> std::io::Result<Self> {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        Ok(Self { trusted: name.starts_with("ubo-"), text: std::fs::read_to_string(path)?, name })
    }
}

/// What to do with a network request.
#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Block,
    /// Serve this body instead (a redirect resource such as `noop.js`).
    /// Chromium refuses to redirect subresources to `data:` URLs, so the
    /// engine answers the request itself.
    Respond {
        mime: String,
        body: Vec<u8>,
    },
    /// Load this URL instead (`$removeparam`).
    Rewrite(String),
}

pub struct Blocker {
    network: Engine,
    cosmetic_blob: Vec<u8>,
    resources_json: Vec<u8>,
    summary: String,
}

impl Blocker {
    pub fn new(lists: &[List], resources: Vec<Resource>) -> Self {
        let t = Instant::now();
        let mut network = Engine::new_with_filter_set(filter_set(lists, RuleTypes::All));
        network.use_resources(resources.clone());
        let cosmetic = Engine::new_with_filter_set(filter_set(lists, RuleTypes::CosmeticOnly));
        let cosmetic_blob = cosmetic.serialize();
        let resources_json = serde_json::to_vec(&resources).expect("resources serialize");
        let summary = format!(
            "{} lists, {} resources, built in {} ms; renderer data {:.1} MB",
            lists.len(),
            resources.len(),
            t.elapsed().as_millis(),
            (cosmetic_blob.len() + resources_json.len()) as f64 / 1e6
        );
        Self { network, cosmetic_blob, resources_json, summary }
    }

    /// Loads `<dir>/lists/*.txt` and `<dir>/resources.json` of stacked
    /// directories, the first winning. `Ok(None)` when there are no lists.
    pub fn load_dirs(dirs: &[&Path]) -> Result<Option<Self>, String> {
        Ok(Self::read_dirs(dirs)?.map(|(lists, resources)| Self::new(&lists, resources)))
    }

    /// [`Blocker::load_dirs`], through a cache file in `cache_dir`: built
    /// engines are reused while the lists, the resources and this crate's
    /// version stay the same. A missing, stale or broken cache only costs
    /// a build (and is written again). `extra` lists (the user's own rules)
    /// come after the directories'.
    pub fn load_dirs_cached(dirs: &[&Path], cache_dir: &Path, extra: Vec<List>) -> Result<Option<Self>, String> {
        let extra: Vec<List> = extra.into_iter().filter(|l| !l.text.trim().is_empty()).collect();
        let (mut lists, resources) = match Self::read_dirs(dirs)? {
            Some(found) => found,
            None if extra.is_empty() => return Ok(None),
            None => (Vec::new(), Vec::new()),
        };
        lists.extend(extra);
        let key = cache_key(&lists, &resources);
        let path = cache_dir.join(CACHE_FILE);
        let t = Instant::now();
        match std::fs::read(&path).ok().and_then(|bytes| Self::from_cache(&bytes, key, &lists, resources.clone())) {
            Some(mut blocker) => {
                blocker.summary = format!("{} (cached, loaded in {} ms)", blocker.summary, t.elapsed().as_millis());
                Ok(Some(blocker))
            }
            None => {
                let blocker = Self::new(&lists, resources);
                match blocker.write_cache(&path, key) {
                    Ok(()) => log::debug!("adblock: cache written to {}", path.display()),
                    Err(e) => log::warn!("adblock: cannot write the cache {}: {e}", path.display()),
                }
                Ok(Some(blocker))
            }
        }
    }

    fn from_cache(bytes: &[u8], key: u64, lists: &[List], resources: Vec<Resource>) -> Option<Self> {
        let mut r = Reader(bytes.strip_prefix(CACHE_MAGIC)?);
        if r.u64()? != key {
            return None;
        }
        let network_blob = r.chunk()?;
        let cosmetic_blob = r.chunk()?.to_vec();
        let mut network = Engine::default();
        network.deserialize(network_blob).ok()?;
        network.use_resources(resources.clone());
        let resources_json = serde_json::to_vec(&resources).ok()?;
        let summary = format!(
            "{} lists, {} resources; renderer data {:.1} MB",
            lists.len(),
            resources.len(),
            (cosmetic_blob.len() + resources_json.len()) as f64 / 1e6
        );
        Some(Self { network, cosmetic_blob, resources_json, summary })
    }

    fn write_cache(&self, path: &Path, key: u64) -> std::io::Result<()> {
        let network = self.network.serialize();
        let mut out = Vec::with_capacity(CACHE_MAGIC.len() + 24 + network.len() + self.cosmetic_blob.len());
        out.extend_from_slice(CACHE_MAGIC);
        out.extend_from_slice(&key.to_le_bytes());
        for chunk in [&network[..], &self.cosmetic_blob[..]] {
            out.extend_from_slice(&(chunk.len() as u64).to_le_bytes());
            out.extend_from_slice(chunk);
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // a new file renamed over the old one: never half a cache
        let tmp: PathBuf = path.with_extension(format!("tmp{}", std::process::id()));
        std::fs::write(&tmp, &out)?;
        std::fs::rename(&tmp, path)
    }

    fn read_dirs(dirs: &[&Path]) -> Result<Option<ListsAndResources>, String> {
        // file name -> path, the first directory holding a name wins
        let mut paths = std::collections::BTreeMap::new();
        for dir in dirs {
            let Ok(entries) = std::fs::read_dir(dir.join("lists")) else { continue };
            for path in entries.filter_map(|e| e.ok().map(|e| e.path())) {
                if path.extension().is_some_and(|x| x == "txt")
                    && let Some(name) = path.file_name()
                {
                    paths.entry(name.to_owned()).or_insert(path);
                }
            }
        }
        if paths.is_empty() {
            return Ok(None);
        }
        let lists = paths
            .values()
            .map(|p| List::from_file(p).map_err(|e| format!("{}: {e}", p.display())))
            .collect::<Result<Vec<_>, _>>()?;
        let resources = match dirs.iter().map(|d| d.join("resources.json")).find(|p| p.is_file()) {
            Some(path) => {
                let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?
            }
            None => {
                log::warn!("no resources.json: scriptlets and redirects disabled");
                Vec::new()
            }
        };
        Ok(Some((lists, resources)))
    }

    pub fn summary(&self) -> &str {
        &self.summary
    }

    /// `url` is the request, `source` the document that made it (initiator
    /// origin or frame URL), `request_type` an adblock type such as
    /// `script`, `image`, `sub_frame` or `xmlhttprequest`.
    pub fn check(&self, url: &str, source: &str, request_type: &str, method: &str) -> Decision {
        let Ok(req) = adblock::request::Request::new(url, source, request_type, method) else {
            return Decision::Allow;
        };
        let result = self.network.check_network_request(&req);
        if result.should_block() {
            if let Some((mime, body)) = result.redirect.as_deref().and_then(parse_data_url) {
                return Decision::Respond { mime, body };
            }
            return Decision::Block;
        }
        match result.rewritten_url {
            Some(url) => Decision::Rewrite(url),
            None => Decision::Allow,
        }
    }

    pub fn cosmetic_blob(&self) -> &[u8] {
        &self.cosmetic_blob
    }

    pub fn resources_json(&self) -> &[u8] {
        &self.resources_json
    }
}

/// What a list directory holds: the filter lists, and the scriptlets.
type ListsAndResources = (Vec<List>, Vec<Resource>);

const CACHE_FILE: &str = "engine.bin";
/// Bump when the cache layout or the way engines are built changes.
const CACHE_MAGIC: &[u8] = b"surf-adblock-cache 2\n";

/// FNV-1a over everything an engine is built from (stable across builds,
/// unlike std's hasher).
fn cache_key(lists: &[List], resources: &[Resource]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |bytes: &[u8]| {
        for b in bytes.iter().chain(&(bytes.len() as u64).to_le_bytes()) {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    eat(CACHE_MAGIC);
    eat(env!("CARGO_PKG_VERSION").as_bytes());
    // the adblock crate's version is pinned (=x.y.z) in the workspace
    eat(ADBLOCK_PIN.as_bytes());
    // and its features: with css-validation, procedural filters (`:has-text`,
    // `:upward`…) are parsed as such, so engines built without it are stale
    eat(b"css-validation");
    for l in lists {
        eat(l.name.as_bytes());
        eat(&[u8::from(l.trusted)]);
        eat(l.text.as_bytes());
    }
    eat(&serde_json::to_vec(resources).unwrap_or_default());
    h
}

/// Changes with the `adblock` pin in the workspace Cargo.toml.
const ADBLOCK_PIN: &str = "adblock 0.13.7";

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn u64(&mut self) -> Option<u64> {
        let (head, rest) = self.0.split_first_chunk::<8>()?;
        self.0 = rest;
        Some(u64::from_le_bytes(*head))
    }

    fn chunk(&mut self) -> Option<&'a [u8]> {
        let len = usize::try_from(self.u64()?).ok()?;
        if len > self.0.len() {
            return None;
        }
        let (chunk, rest) = self.0.split_at(len);
        self.0 = rest;
        Some(chunk)
    }
}

fn filter_set(lists: &[List], rule_types: RuleTypes) -> FilterSet {
    let mut set = FilterSet::new(false);
    for list in lists {
        let opts = ParseOptions {
            rule_types,
            permissions: if list.trusted { TRUSTED } else { PermissionMask::default() },
            ..Default::default()
        };
        set.add_filter_list(conditions::apply(&list.text), opts);
    }
    set
}

fn parse_data_url(url: &str) -> Option<(String, Vec<u8>)> {
    use base64::Engine as _;
    let (meta, data) = url.strip_prefix("data:")?.split_once(',')?;
    let (mime, body) = match meta.strip_suffix(";base64") {
        Some(mime) => (mime, base64::engine::general_purpose::STANDARD.decode(data).ok()?),
        None => (meta, data.as_bytes().to_vec()),
    };
    Some((mime.to_string(), body))
}

/// Per-page cosmetic data, ready to inject.
pub struct PageResources {
    /// Scriptlets wrapped for injection, or empty.
    pub script: String,
    /// JSON array of hide selectors (the bootstrap's `selectors` argument).
    pub selectors_json: String,
    pub selector_count: usize,
    /// JSON array of procedural filters and filters with an action (the
    /// bootstrap's `procedural` argument).
    pub procedural_json: String,
    /// Pass to [`Cosmetic::generic`] for this page.
    pub exceptions: HashSet<String>,
    /// False when `$generichide` applies: skip generic class/id lookups.
    pub generic: bool,
}

/// Renderer-side engine: cosmetic rules and scriptlets only.
pub struct Cosmetic {
    engine: Engine,
}

impl Cosmetic {
    pub fn from_blobs(blob: &[u8], resources_json: &[u8]) -> Result<Self, String> {
        let mut engine = Engine::default();
        engine.deserialize(blob).map_err(|e| format!("cosmetic engine: {e:?}"))?;
        let resources: Vec<Resource> = serde_json::from_slice(resources_json).map_err(|e| format!("resources: {e}"))?;
        engine.use_resources(resources);
        Ok(Self { engine })
    }

    /// The page's procedural filters and filters with an action (`:style`,
    /// `:remove-attr`, `:has-text`…), as the engine's JSON.
    pub fn procedural(&self, url: &str) -> Vec<String> {
        let mut out: Vec<String> = self.engine.url_cosmetic_resources(url).procedural_actions.into_iter().collect();
        out.sort();
        out
    }

    pub fn page(&self, url: &str) -> PageResources {
        let res = self.engine.url_cosmetic_resources(url);
        let script = if res.injected_script.is_empty() {
            String::new()
        } else {
            // uBO's helpers read `scriptletGlobals`, which uBO's own injection
            // wrapper defines; without it most scriptlets throw silently.
            format!("(function() {{ const scriptletGlobals = {{}};\n{}\n}})();", res.injected_script)
        };
        let selectors: Vec<&String> = res.hide_selectors.iter().collect();
        // each is JSON already: an array of them
        let procedural_json =
            format!("[{}]", res.procedural_actions.iter().map(String::as_str).collect::<Vec<_>>().join(","));
        PageResources {
            script,
            selectors_json: serde_json::to_string(&selectors).expect("selectors json"),
            selector_count: selectors.len(),
            procedural_json,
            generic: !res.generichide,
            exceptions: res.exceptions,
        }
    }

    /// Generic hide selectors for classes and ids seen on a page.
    pub fn generic(&self, classes: &[String], ids: &[String], exceptions: &HashSet<String>) -> Vec<String> {
        self.engine.hidden_class_id_selectors(classes, ids, exceptions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILTERS: &str = "\
||ads.test^
@@||ads.test/allowed.js$script
||cdn.test/analytics.js$script,redirect=noop.js
||site.test^$removeparam=utm_source
site.test##.ad-banner
##.generic-ad
site.test##+js(set-constant, pageFlag, true)
site.test##+js(trusted-set-constant, trustedFlag, 42)
";

    fn resources() -> Vec<Resource> {
        use base64::Engine as _;
        let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
        serde_json::from_value(serde_json::json!([
            { "name": "noop.js", "aliases": [], "kind": { "mime": "application/javascript" },
              "content": b64("(function() {})();") },
            { "name": "set-constant.js", "aliases": [], "kind": { "mime": "application/javascript" },
              "content": b64("function setConstant(a, b) { self[a] = b === 'true'; }") },
            { "name": "trusted-set-constant.js", "aliases": [], "kind": { "mime": "application/javascript" },
              "content": b64("function trustedSetConstant(a, b) { self[a] = b; }"), "permission": 1 },
        ]))
        .unwrap()
    }

    fn blocker(trusted: bool) -> Blocker {
        let list = List { name: "test".into(), text: FILTERS.into(), trusted };
        Blocker::new(&[list], resources())
    }

    #[test]
    fn network_decisions() {
        let b = blocker(false);
        let page = "http://site.test/";
        assert_eq!(b.check("http://ads.test/ad.js", page, "script", "get"), Decision::Block);
        assert_eq!(b.check("http://ads.test/allowed.js", page, "script", "get"), Decision::Allow);
        assert_eq!(b.check("http://other.test/app.js", page, "script", "get"), Decision::Allow);
        match b.check("http://cdn.test/analytics.js", page, "script", "get") {
            Decision::Respond { mime, body } => {
                assert_eq!(mime, "application/javascript");
                assert_eq!(body, b"(function() {})();");
            }
            other => panic!("expected stub response, got {other:?}"),
        }
        assert_eq!(
            b.check("http://site.test/echo?utm_source=x&keep=1", page, "xmlhttprequest", "get"),
            Decision::Rewrite("http://site.test/echo?keep=1".into())
        );
    }

    #[test]
    fn cosmetic_roundtrip_through_blobs() {
        let b = blocker(false);
        let c = Cosmetic::from_blobs(b.cosmetic_blob(), b.resources_json()).unwrap();
        let page = c.page("http://site.test/index.html");
        assert!(page.selectors_json.contains(".ad-banner"));
        assert!(page.script.starts_with("(function() { const scriptletGlobals = {};"));
        assert!(page.script.contains(r#"setConstant("pageFlag", "true")"#));
        assert!(page.generic);
        let generic = c.generic(&["generic-ad".into(), "content".into()], &[], &page.exceptions);
        assert_eq!(generic, vec![".generic-ad".to_string()]);

        let other = c.page("http://other.test/");
        assert!(!other.selectors_json.contains(".ad-banner"));
        assert!(other.script.is_empty());
    }

    #[test]
    fn trusted_scriptlets_need_a_trusted_list() {
        let page = |trusted| {
            let b = blocker(trusted);
            let c = Cosmetic::from_blobs(b.cosmetic_blob(), b.resources_json()).unwrap();
            c.page("http://site.test/").script
        };
        assert!(!page(false).contains("trustedSetConstant"));
        assert!(page(true).contains(r#"trustedSetConstant("trustedFlag", "42")"#));
    }

    /// As uBO has it: one of its YouTube rules is for Firefox alone.
    #[test]
    fn rules_for_other_browsers_are_left_out() {
        let text = "\
!#if !env_mv3
!#if env_firefox
site.test##+js(set-constant, forFirefox, true)
||firefox.test^
!#else
site.test##+js(set-constant, forOthers, true)
||others.test^
!#endif
!#endif
";
        let b = Blocker::new(&[List { name: "test".into(), text: text.into(), trusted: true }], resources());
        let script =
            Cosmetic::from_blobs(b.cosmetic_blob(), b.resources_json()).unwrap().page("http://site.test/").script;
        assert!(script.contains("forOthers") && !script.contains("forFirefox"));
        let check = |url| b.check(url, "http://site.test/", "script", "get");
        assert_eq!(check("http://firefox.test/a.js"), Decision::Allow);
        assert_eq!(check("http://others.test/a.js"), Decision::Block);
    }

    #[test]
    fn cache_roundtrip() {
        let root = std::env::temp_dir().join(format!("surf-adblock-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (dir, cache) = (root.join("data"), root.join("cache"));
        std::fs::create_dir_all(dir.join("lists")).unwrap();
        std::fs::write(dir.join("lists/test.txt"), FILTERS).unwrap();
        std::fs::write(dir.join("resources.json"), serde_json::to_vec(&resources()).unwrap()).unwrap();

        let built = Blocker::load_dirs_cached(&[&dir], &cache, Vec::new()).unwrap().unwrap();
        assert!(!built.summary().contains("cached"));
        assert!(cache.join(CACHE_FILE).is_file());
        let cached = Blocker::load_dirs_cached(&[&dir], &cache, Vec::new()).unwrap().unwrap();
        assert!(cached.summary().contains("cached"), "{}", cached.summary());
        // the cached engine decides the same, redirects included
        let page = "http://site.test/";
        for url in ["http://ads.test/ad.js", "http://ads.test/allowed.js", "http://cdn.test/analytics.js"] {
            assert_eq!(cached.check(url, page, "script", "get"), built.check(url, page, "script", "get"), "{url}");
        }
        assert_eq!(cached.cosmetic_blob(), built.cosmetic_blob());
        assert_eq!(cached.resources_json(), built.resources_json());

        // a changed list makes the cache stale
        std::fs::write(dir.join("lists/test.txt"), format!("{FILTERS}||new.test^\n")).unwrap();
        let rebuilt = Blocker::load_dirs_cached(&[&dir], &cache, Vec::new()).unwrap().unwrap();
        assert!(!rebuilt.summary().contains("cached"));
        assert_eq!(rebuilt.check("http://new.test/x.js", page, "script", "get"), Decision::Block);
        // a broken cache is only a rebuild
        std::fs::write(cache.join(CACHE_FILE), b"surf-adblock-cache 2\ngarbage").unwrap();
        assert!(!Blocker::load_dirs_cached(&[&dir], &cache, Vec::new()).unwrap().unwrap().summary().contains("cached"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn cache_key_knows_the_adblock_pin() {
        let manifest = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml")).unwrap();
        let version = ADBLOCK_PIN.strip_prefix("adblock ").unwrap();
        assert!(
            manifest.contains(&format!("adblock = {{ version = \"={version}\"")),
            "update ADBLOCK_PIN together with the adblock version in Cargo.toml"
        );
    }

    #[test]
    fn data_urls() {
        assert_eq!(parse_data_url("data:text/plain,hi"), Some(("text/plain".into(), b"hi".to_vec())));
        assert_eq!(parse_data_url("data:image/gif;base64,R0lG"), Some(("image/gif".into(), b"GIF".to_vec())));
        assert_eq!(parse_data_url("https://x/"), None);
    }

    #[test]
    fn folders_of_lists() {
        let dir = std::env::temp_dir().join(format!("surf-adblock-dirs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(Blocker::load_dirs(&[&dir]).unwrap().is_none());
        // the user's own rules are enough
        let own = || vec![List { name: "own".into(), text: "||own.test^".into(), trusted: true }];
        let page = "http://site.test/";
        let b = Blocker::load_dirs_cached(&[&dir], &dir.join("cache"), own()).unwrap().unwrap();
        assert_eq!(b.check("http://own.test/x.js", page, "script", "get"), Decision::Block);
        // what is no address is not blocked
        assert_eq!(b.check("nothing", page, "script", "get"), Decision::Allow);
        // no place for the cache: only slower
        std::fs::write(dir.join("file"), "").unwrap();
        assert!(Blocker::load_dirs_cached(&[&dir], &dir.join("file"), own()).unwrap().is_some());
        // a cache that ends too early is made again
        let cache = dir.join("cache").join(CACHE_FILE);
        let bytes = std::fs::read(&cache).unwrap();
        std::fs::write(&cache, &bytes[..bytes.len() / 2]).unwrap();
        assert!(Blocker::load_dirs_cached(&[&dir], &dir.join("cache"), own()).unwrap().is_some());
        assert_eq!(std::fs::read(&cache).unwrap().len(), bytes.len());
        // a list that is no text, and resources that are none
        std::fs::create_dir_all(dir.join("lists")).unwrap();
        std::fs::write(dir.join("lists/a.txt"), [0xff, 0xfe, 0x00]).unwrap();
        assert!(Blocker::load_dirs(&[&dir]).err().unwrap().contains("a.txt"));
        std::fs::write(dir.join("lists/a.txt"), FILTERS).unwrap();
        assert!(Blocker::load_dirs(&[&dir]).unwrap().is_some());
        std::fs::write(dir.join("resources.json"), "{").unwrap();
        assert!(Blocker::load_dirs(&[&dir]).err().unwrap().contains("resources.json"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
