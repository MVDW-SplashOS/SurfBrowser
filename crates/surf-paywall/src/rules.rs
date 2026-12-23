//! Bypass Paywalls Clean's rules, as its background script applies them
//! (background.js `set_rules`, `addRules`, `onBeforeSendHeaders`, `runOnTab`).
//! All sites are on, as BPC's defaults have them; the sites a page shows to
//! belong to a known group (`custom_domain`, "flex") join while the browser
//! runs.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use serde_json::{Map, Value, json};

/// The rules as imported (tools/import_bpc.py).
pub const RULES_JSON: &str = include_str!("../bpc/rules.json");
/// BPC's updated rules as of the imported version (the browser fetches new
/// ones: [`UPDATES_URL`]).
pub const UPDATED_JSON: &str = include_str!("../bpc/sites_updated.json");
/// Where BPC publishes its updated rules.
pub const UPDATES_URL: &str = "https://gitflic.ru/project/magnolia1234/bpc_updates/blob/raw?file=sites_updated.json";

const UA_GOOGLEBOT: &str = "Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)";
const UA_GOOGLEBOT_MOBILE: &str =
    "Chrome/150.0.0.0 Mobile Safari/537.36 (compatible ; Googlebot/2.1 ; +http://www.google.com/bot.html)";
const UA_BINGBOT: &str = "Mozilla/5.0 (compatible; bingbot/2.0; +http://www.bing.com/bingbot.htm)";
const UA_BINGBOT_MOBILE: &str =
    "Chrome/150.0.0.0 Mobile Safari/537.36 (compatible; bingbot/2.0; +http://www.bing.com/bingbot.htm)";
const UA_FACEBOOK: &str = "facebookexternalhit/1.1 (+http://www.facebook.com/externalhit_uatext.php)";

/// A regular expression, compiled when first used (most never are).
struct Re {
    source: String,
    compiled: OnceLock<Option<fancy_regex::Regex>>,
}

impl Re {
    /// BPC's `prep_regex_str`.
    fn new(source: &str, domain: &str) -> Re {
        let mut s = source.replace("{domain}", &domain.replace('.', "\\."));
        if let Some(rest) = s.strip_prefix('/') {
            s = rest.to_string();
        }
        s = s.replace("//", "/");
        if s.ends_with('/') && !s.ends_with("\\/") {
            s.pop();
        }
        Re { source: s, compiled: OnceLock::new() }
    }

    fn of(value: &Value, domain: &str) -> Option<Re> {
        value.as_str().map(|s| Re::new(s, domain))
    }

    fn regex(&self) -> Option<&fancy_regex::Regex> {
        self.compiled
            .get_or_init(|| {
                fancy_regex::Regex::new(&self.source)
                    .map_err(|e| log::warn!("paywall: rule {:?}: {e}", self.source))
                    .ok()
            })
            .as_ref()
    }

    /// Searches `text` (as JavaScript's `match`).
    fn is_match(&self, text: &str) -> bool {
        self.regex().is_some_and(|r| r.is_match(text).unwrap_or(false))
    }
}

/// One domain's rule.
struct Site {
    rule: Map<String, Value>,
    block: Option<Re>,
    inline: Option<Re>,
    headers_filter: Option<Re>,
    allow_cookies: bool,
    remove_cookies: bool,
    clear_storage: bool,
}

struct General {
    re: Re,
    excluded: Vec<String>,
}

/// What a request becomes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Change {
    pub cancel: bool,
    /// Headers to set (name, value).
    pub headers: Vec<(String, String)>,
    pub referer: Option<String>,
    /// Send no cookies.
    pub no_cookies: bool,
}

impl Change {
    pub fn is_empty(&self) -> bool {
        *self == Change::default()
    }
}

/// What kind of request (Chromium's resource type, as webRequest names it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    MainFrame,
    SubFrame,
    Script,
    Xhr,
    Stylesheet,
    Image,
    Font,
    Other,
}

/// The cookies to remove after a page of a site loaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CookieRule {
    /// Cookies of this domain and its subdomains.
    pub domain: String,
    drop: Option<Vec<String>>,
    hold: Option<Vec<String>>,
}

impl CookieRule {
    /// Whether the cookie `name` of `cookie_domain` goes (BPC's
    /// `remove_cookies_fn` with exclusions).
    pub fn removes(&self, cookie_domain: &str, name: &str) -> bool {
        let d = cookie_domain.trim_start_matches('.');
        if !(d == self.domain || d.ends_with(&format!(".{}", self.domain))) {
            return false;
        }
        let lower = name.to_ascii_lowercase();
        if lower.contains("consent") || lower.starts_with("optanon") {
            return false;
        }
        if self.hold.as_ref().is_some_and(|h| h.iter().any(|n| n == name)) {
            return false;
        }
        if self.drop.as_ref().is_some_and(|d| !d.iter().any(|n| n == name)) {
            return false;
        }
        true
    }
}

/// The page scripts a page gets.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    /// BPC's message to its content script (`bg2csData`), when the site has
    /// a rule.
    pub data: Option<Value>,
    /// The language script (cs_local/contentScript_<name>.js).
    pub local: &'static str,
    /// DOMPurify goes first (the scripts take text from elsewhere).
    pub dompurify: bool,
    /// Into every frame, not just the top one.
    pub all_frames: bool,
    /// contentScript_once.js: is this a site of a known group?
    pub once: bool,
    /// contentScript_once_var.js, at once (before the page's scripts).
    pub once_var: bool,
}

/// A site that showed it belongs to a group (BPC's `custom_domain`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flex {
    pub domain: String,
    pub group: String,
    pub nofix: bool,
}

pub struct Rules {
    version: String,
    sites: HashMap<String, Site>,
    general: Vec<General>,
    restrictions: HashMap<String, Re>,
    /// Domains BPC knows: no contentScript_once.js there.
    known: HashSet<String>,
    set_var: HashSet<String>,
    /// Rules by their `domain` (groups are `###_...`): for flex sites.
    by_key: HashMap<String, Value>,
    groups: HashMap<String, Vec<String>>,
    nofix_groups: HashSet<String>,
}

/// JavaScript's string comparison (BPC compares versions as strings).
fn version_le(a: &str, b: &str) -> bool {
    a <= b
}

/// Takes the publishers' logins out of a rule: BPC has some, Surf does not
/// use them (tools/import_bpc.py takes them out of what is shipped).
fn without_logins(value: &mut Value) {
    const LOGINS: [&str; 5] = ["authorization", "request_body", "resource_key", "x-access-token", "x-api-key"];
    match value {
        Value::Object(map) => {
            map.retain(|k, _| !LOGINS.contains(&k.to_ascii_lowercase().as_str()));
            map.values_mut().for_each(without_logins);
        }
        Value::Array(list) => list.iter_mut().for_each(without_logins),
        _ => {}
    }
}

/// BPC's `compareKey`: titles without a parenthesized note, any case.
fn title_key(title: &str) -> String {
    let lower = title.to_lowercase();
    match lower.find(" (") {
        Some(i) => lower[..i].to_string(),
        None => lower,
    }
}

fn strings(v: &Value) -> Vec<String> {
    match v {
        Value::String(s) => s.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
        Value::Array(a) => a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
        _ => Vec::new(),
    }
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Null) | None => false,
        Some(_) => true,
    }
}

/// The host of an http(s) address, lower case.
pub fn host(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    let host = if authority.starts_with('[') { authority } else { authority.split(':').next()? };
    Some(host.trim_end_matches('.').to_ascii_lowercase())
}

/// The longest key of `map` that is `host` or a domain above it.
fn find<'a, T>(map: &'a HashMap<String, T>, host: &str) -> Option<(&'a str, &'a T)> {
    let mut h = host;
    loop {
        if let Some((k, v)) = map.get_key_value(h) {
            return Some((k.as_str(), v));
        }
        h = h.split_once('.')?.1;
    }
}

fn in_set(set: &HashSet<String>, host: &str) -> bool {
    let mut h = host;
    loop {
        if set.contains(h) {
            return true;
        }
        match h.split_once('.') {
            Some((_, rest)) => h = rest,
            None => return false,
        }
    }
}

/// BPC's `expandSiteRules`: `group_rule` copies another rule's keys; for
/// updated rules `group_rule_domains` copies its keys into the default
/// rules of those domains.
fn expand(sites: &mut Map<String, Value>, defaults: Option<&mut Map<String, Value>>) {
    let titles: Vec<String> = sites.keys().cloned().collect();
    for title in &titles {
        let Some(from) = sites[title].get("group_rule").and_then(Value::as_str).map(str::to_string) else { continue };
        if let Some(Value::Object(rules)) = sites.get(&from).cloned()
            && let Some(Value::Object(rule)) = sites.get_mut(title)
        {
            for (k, v) in rules {
                if k != "group_rule_domains" {
                    rule.insert(k, v);
                }
            }
        }
    }
    if let Some(defaults) = defaults {
        for title in &titles {
            let rule = sites[title].clone();
            for domain in strings(rule.get("group_rule_domains").unwrap_or(&Value::Null)) {
                let target =
                    defaults.iter_mut().find(|(_, r)| r.get("domain").and_then(Value::as_str) == Some(&domain));
                if let Some((_, Value::Object(r))) = target {
                    for (k, v) in rule.as_object().into_iter().flatten() {
                        if k != "group_rule_domains" {
                            r.insert(k.clone(), v.clone());
                        }
                    }
                }
            }
        }
    }
}

impl Rules {
    /// The imported rules, BPC's updated rules (`updated`: a
    /// sites_updated.json; `None`: the imported one) and the flex sites.
    pub fn new(updated: Option<&str>, flex: &[Flex]) -> Rules {
        let base: Value = serde_json::from_str(RULES_JSON).expect("bpc/rules.json is valid");
        let version = base["version"].as_str().unwrap_or("0").to_string();
        let mut defaults = base["sites"].as_object().cloned().unwrap_or_default();
        expand(&mut defaults, None);

        let updated: Map<String, Value> = serde_json::from_str::<Value>(updated.unwrap_or(UPDATED_JSON))
            .ok()
            .or_else(|| serde_json::from_str(UPDATED_JSON).ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        // as check_sites_updated: only rules for this version
        let mut updated: Map<String, Value> = updated
            .into_iter()
            .filter(|(_, v)| {
                v.get("domain").and_then(Value::as_str).is_some()
                    && !v.get("upd_version").and_then(Value::as_str).is_some_and(|u| version_le(u, &version))
                    && !v.get("upd_version_min").and_then(Value::as_str).is_some_and(|u| !version_le(u, &version))
            })
            .collect();
        updated.values_mut().for_each(without_logins);
        expand(&mut updated, Some(&mut defaults));

        let mut rules = Rules {
            version,
            sites: HashMap::new(),
            general: Vec::new(),
            restrictions: HashMap::new(),
            known: HashSet::new(),
            set_var: HashSet::new(),
            by_key: HashMap::new(),
            groups: HashMap::new(),
            nofix_groups: HashSet::new(),
        };

        // every domain BPC knows (no contentScript_once.js there)
        for rule in defaults.values().chain(updated.values()) {
            if let Some(d) = rule.get("domain").and_then(Value::as_str) {
                rules.known.insert(d.to_string());
                rules.by_key.insert(d.to_string(), rule.clone());
            }
            let group = strings(rule.get("group").unwrap_or(&Value::Null));
            if let (Some(d), false) = (rule.get("domain").and_then(Value::as_str), group.is_empty()) {
                rules.groups.insert(d.to_string(), group.clone());
            }
            rules.known.extend(group);
        }
        for list in base["custom_flex_not"].as_object().into_iter().flat_map(|m| m.values()) {
            rules.known.extend(strings(list));
        }
        rules.known.extend(strings(&base["nofix_sites"]));

        let updated_keys: HashMap<String, String> = updated.keys().map(|k| (title_key(k), k.clone())).collect();
        let default_keys: HashSet<String> = defaults.keys().map(|k| title_key(k)).collect();
        let mut sites: Vec<Value> = Vec::new();
        for (title, rule) in &defaults {
            match updated_keys.get(&title_key(title)) {
                Some(u) => sites.push(updated[u].clone()),
                None => sites.push(rule.clone()),
            }
        }
        // new sites of the updated rules (on: "enable new sites" is a default)
        for (title, rule) in &updated {
            if !default_keys.contains(&title_key(title)) {
                sites.push(rule.clone());
            }
        }

        for rule in sites {
            let Some(key) = rule.get("domain").and_then(Value::as_str).map(str::to_string) else { continue };
            if key == "###" || key.starts_with("#options_") {
                continue;
            }
            let group = rule.get("group").map(strings);
            if group.is_some() && truthy(rule.get("nofix")) {
                continue;
            }
            let domains = group.clone().unwrap_or_else(|| vec![key.clone()]);
            for domain in domains {
                let mut r = rule.clone();
                if let Some(exceptions) = rule.get("exception").and_then(Value::as_array)
                    && let Some(e) = exceptions.iter().find(|x| strings(&x["domain"]).contains(&domain))
                {
                    r = e.clone();
                }
                if truthy(r.get("nofix")) {
                    continue;
                }
                // an updated rule for one domain of a group
                if group.is_some()
                    && let Some(u) =
                        updated.values().find(|u| u.get("domain").and_then(Value::as_str) == Some(domain.as_str()))
                {
                    r = u.clone();
                }
                rules.add(&domain, r);
            }
        }

        for (domain, source) in base["restrictions"].as_object().into_iter().flatten() {
            if let Some(s) = source.as_str() {
                rules.restrictions.insert(domain.clone(), Re::new(s, ""));
            }
        }
        // background.js builds these in code (import_bpc.py checks it is unchanged)
        let esc = |d: &str| d.replace('.', "\\.");
        for d in rules.groups.get("###_au_news_corp").cloned().unwrap_or_default() {
            rules.restrictions.insert(d.clone(), Re::new(&format!("^((?!todayspaper\\.{}\\/).)*$", esc(&d)), ""));
        }
        for d in rules.groups.get("###_fr_be_groupe_rossel").cloned().unwrap_or_default() {
            rules.restrictions.insert(d.clone(), Re::new(&format!("^((?!journal\\.{}\\/).)*$", esc(&d)), ""));
        }
        for d in rules.groups.get("###_il_haaretz_group").cloned().unwrap_or_default() {
            rules.restrictions.insert(d, Re::new("\\/(ty-article(-\\w+)?\\/|hblocked)", ""));
        }

        rules.set_var.extend(strings(&base["set_var_sites"]));
        if let Some(g) = base["set_var_group"].as_str() {
            rules.set_var.extend(rules.groups.get(g).cloned().unwrap_or_default());
        }

        for f in flex {
            rules.add_flex(f);
        }
        rules
    }

    /// BPC's `addRules` for one domain.
    fn add(&mut self, domain: &str, rule: Value) {
        let Value::Object(mut rule) = rule else { return };
        let has = |k: &str| rule.contains_key(k);
        let clear_storage = truthy(rule.get("remove_cookies"))
            || has("remove_cookies_select_hold")
            || !(has("allow_cookies") || has("remove_cookies_select_drop"))
            || truthy(rule.get("cs_clear_lclstrg"));
        if has("remove_cookies_select_drop") || has("remove_cookies_select_hold") {
            rule.insert("allow_cookies".into(), json!(1));
            rule.insert("remove_cookies".into(), json!(1));
        }
        if let Some(g) = rule.get("block_regex_general").and_then(|v| Re::of(v, domain)) {
            let excluded = strings(rule.get("excluded_domains").unwrap_or(&Value::Null));
            self.general.push(General { re: g, excluded });
        }
        let site = Site {
            block: rule.get("block_regex").and_then(|v| Re::of(v, domain)),
            inline: rule.get("block_js_inline").and_then(|v| Re::of(v, domain)),
            headers_filter: rule.get("headers_filter").and_then(|v| Re::of(v, domain)),
            allow_cookies: truthy(rule.get("allow_cookies")),
            remove_cookies: truthy(rule.get("remove_cookies")),
            clear_storage,
            rule,
        };
        self.sites.insert(domain.to_string(), site);
    }

    /// A site showed it belongs to `group` (contentScript_once.js). True
    /// when it got the group's rules (BPC then reloads the page).
    pub fn add_flex(&mut self, f: &Flex) -> bool {
        self.known.insert(f.domain.clone());
        if f.group.is_empty() || self.sites.contains_key(&f.domain) {
            return false;
        }
        if f.nofix {
            self.nofix_groups.insert(f.group.clone());
        }
        if self.nofix_groups.contains(&f.group) {
            return false;
        }
        let Some(mut rule) = self.by_key.get(&f.group).cloned() else { return false };
        if let Some(exceptions) = rule.get("exception").and_then(Value::as_array)
            && let Some(e) = exceptions.iter().find(|x| strings(&x["domain"]).contains(&f.domain))
        {
            rule = e.clone();
        }
        self.add(&f.domain, rule);
        true
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn len(&self) -> usize {
        self.sites.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sites.is_empty()
    }

    /// The site of `url` when BPC works there (`isSiteEnabled`).
    fn site(&self, url: &str) -> Option<(&str, &Site)> {
        let host = host(url)?;
        let (domain, site) = find(&self.sites, &host)?;
        if let Some(r) = self.restrictions.get(domain)
            && !r.is_match(url)
        {
            return None;
        }
        Some((domain, site))
    }

    /// Whether BPC works on `url`'s site.
    pub fn enabled(&self, url: &str) -> bool {
        self.site(url).is_some()
    }

    /// A request for `url`, made by the document at `referer` (BPC's
    /// `onBeforeSendHeaders`).
    pub fn request(&self, url: &str, referer: &str, kind: Kind) -> Change {
        let mut change = Change::default();
        let referer_host = host(referer).unwrap_or_default();
        // the site's own paywall scripts
        let mut block_kinds = vec![Kind::Script, Kind::Xhr];
        if in_set(&HashSet::from(["bloomberg.com".to_string()]), &referer_host)
            && host(url).is_some_and(|h| in_set(&HashSet::from(["bwbx.io".to_string()]), &h))
        {
            block_kinds.push(Kind::Stylesheet);
        }
        if block_kinds.contains(&kind)
            && let Some((_, site)) = find(&self.sites, &referer_host)
            && site.block.as_ref().is_some_and(|b| b.is_match(url))
            && self.enabled(referer)
        {
            change.cancel = true;
            return change;
        }
        // paywall services, wherever they are used
        if matches!(kind, Kind::Script | Kind::Xhr) {
            for g in &self.general {
                let excluded =
                    g.excluded.iter().any(|d| referer_host == *d || referer_host.ends_with(&format!(".{d}")));
                if !excluded && g.re.is_match(url) {
                    change.cancel = true;
                    return change;
                }
            }
        }
        let Some((_, site)) = self.site(url) else { return change };
        let r = &site.rule;
        if !matches!(kind, Kind::Font | Kind::Image | Kind::Stylesheet) {
            let mobile = false;
            let filtered = site.headers_filter.as_ref().is_some_and(|f| !f.is_match(url));
            let googlebot = r.get("useragent").and_then(Value::as_str) == Some("googlebot")
                && !(host(url).is_some_and(|h| h == "nytimes.com" || h.ends_with(".nytimes.com"))
                    && url.contains(".nytimes.com/live/"))
                && !filtered;
            let agent = match r.get("useragent").and_then(Value::as_str) {
                Some("googlebot") if googlebot => {
                    Some(if mobile { UA_GOOGLEBOT_MOBILE } else { UA_GOOGLEBOT }.to_string())
                }
                Some("googlebot") => None,
                Some("bingbot") => Some(if mobile { UA_BINGBOT_MOBILE } else { UA_BINGBOT }.to_string()),
                Some("facebookbot") => Some(UA_FACEBOOK.to_string()),
                _ => r.get("useragent_custom").and_then(Value::as_str).map(str::to_string),
            };
            if let Some(agent) = agent {
                change.headers.push(("User-Agent".into(), agent));
            }
            change.referer = match r.get("referer").and_then(Value::as_str) {
                _ if googlebot => Some("https://www.google.com/".into()),
                Some("google") => Some("https://www.google.com/".into()),
                Some("facebook") => Some("https://www.facebook.com/".into()),
                Some("twitter") => Some("https://t.co/".into()),
                _ => r.get("referer_custom").and_then(Value::as_str).map(str::to_string),
            };
            if googlebot {
                change.headers.push(("X-Forwarded-For".into(), "66.249.66.1".into()));
            } else if r.get("useragent").is_none()
                && let Some(Value::Object(custom)) = r.get("headers_custom")
            {
                for (k, v) in custom {
                    if let Some(v) = v.as_str() {
                        change.headers.push((k.clone(), v.to_string()));
                    }
                }
            }
            if !googlebot && let Some(kind) = r.get("random_ip").and_then(Value::as_str) {
                change.headers.push(("X-Forwarded-For".into(), random_ip(kind)));
            }
        }
        change.no_cookies = !site.allow_cookies;
        change
    }

    /// Whether the page at `url` runs without its inline scripts (BPC adds
    /// `Content-Security-Policy: script-src *`).
    pub fn blocks_inline_scripts(&self, url: &str) -> bool {
        let Some(host) = host(url) else { return false };
        let Some((_, site)) = find(&self.sites, &host) else { return false };
        site.inline.as_ref().is_some_and(|r| r.is_match(url)) && self.enabled(url)
    }

    /// The cookies to remove once a page at `url` loaded.
    pub fn cookies_to_remove(&self, url: &str) -> Option<CookieRule> {
        let (domain, site) = self.site(url)?;
        if !site.remove_cookies || ["enotes.com", "investors.com"].contains(&domain) {
            return None;
        }
        let domain = if domain == "asia.nikkei.com" { "nikkei.com" } else { domain };
        Some(CookieRule {
            domain: domain.to_string(),
            drop: site.rule.get("remove_cookies_select_drop").map(strings),
            hold: site.rule.get("remove_cookies_select_hold").map(strings),
        })
    }

    /// The page scripts for a page at `url` (`runOnTab`, `runOnTab_once`,
    /// `runOnTab_once_var`).
    pub fn page(&self, url: &str) -> Page {
        let Some(host) = host(url) else { return Page::default() };
        let mut page = Page { local: local_script(&host, &self.groups), ..Page::default() };
        page.once = !in_set(&self.known, &host);
        page.once_var = in_set(&self.set_var, &host) && self.enabled(url);
        let Some((_, site)) = self.site(url) else { return page };
        let r = &site.rule;
        let mut data = Map::new();
        if truthy(r.get("amp_unhide")) {
            data.insert("amp_unhide".into(), json!(1));
        }
        if truthy(r.get("cs_block")) {
            data.insert("cs_block".into(), json!(1));
        }
        if site.clear_storage {
            data.insert("cs_clear_lclstrg".into(), json!(1));
        }
        for key in [
            "amp_redirect",
            "cs_param",
            "ld_json",
            "ld_json_next",
            "ld_json_source",
            "ld_json_url",
            "ld_archive_is",
            "ld_audio",
            "nofix_msg",
        ] {
            if let Some(v) = r.get(key).filter(|v| truthy(Some(v))) {
                data.insert(key.into(), v.clone());
            }
        }
        match r.get("cs_code") {
            Some(Value::String(s)) => {
                if let Ok(v @ (Value::Array(_) | Value::Object(_))) = serde_json::from_str::<Value>(s) {
                    data.insert("cs_code".into(), v);
                }
            }
            Some(v @ (Value::Array(_) | Value::Object(_))) => {
                data.insert("cs_code".into(), v.clone());
            }
            _ => {}
        }
        if let (Some(css), Some(kind)) = (r.get("add_ext_link"), r.get("add_ext_link_type")) {
            data.insert("add_ext_link".into(), json!({"css": css, "type": kind}));
        }
        page.dompurify = ["ld_json", "ld_json_next", "ld_json_source", "ld_json_url", "ld_archive_is", "cs_dompurify"]
            .iter()
            .any(|k| truthy(r.get(*k)));
        page.all_frames = truthy(r.get("cs_all_frames"));
        page.data = Some(Value::Object(data));
        page
    }

    /// Domains whose rule has `key` set to `value` (tests).
    #[cfg(test)]
    pub(crate) fn sites_with(&self, key: &str, value: &str) -> Vec<String> {
        let mut v: Vec<String> = self
            .sites
            .iter()
            .filter(|(_, s)| s.rule.get(key).and_then(Value::as_str) == Some(value))
            .map(|(d, _)| d.clone())
            .collect();
        v.sort();
        v
    }

    /// Domains whose rule has `key` (tests).
    #[cfg(test)]
    pub(crate) fn sites_with_key(&self, key: &str) -> Vec<String> {
        let mut v: Vec<String> =
            self.sites.iter().filter(|(_, s)| s.rule.contains_key(key)).map(|(d, _)| d.clone()).collect();
        v.sort();
        v
    }

    /// Every regular expression, compiled (tests).
    pub fn check_all(&self) -> Vec<String> {
        let all = self
            .sites
            .values()
            .flat_map(|s| [&s.block, &s.inline, &s.headers_filter])
            .flatten()
            .chain(self.general.iter().map(|g| &g.re))
            .chain(self.restrictions.values());
        all.filter(|r| r.regex().is_none()).map(|r| r.source.clone()).collect()
    }
}

/// A random address for X-Forwarded-For (BPC's `randomIP`).
fn random_ip(kind: &str) -> String {
    let (low, high) = match kind {
        "eu" => (185, 185),
        "private_lan" => (10, 10),
        _ => (0, 223),
    };
    let mut seed =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) | 1;
    let mut next = |n: u64| {
        // xorshift: not for secrets, only to vary the address
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let first = low + next(high - low + 1);
    format!("{first}.{}.{}.{}", next(255) + 1, next(255) + 1, next(255) + 1)
}

/// The language script for a site (background.js `runOnTab`, the
/// `cs_local` choice; import_bpc.py checks the original is unchanged).
fn local_script(host: &str, groups: &HashMap<String, Vec<String>>) -> &'static str {
    let h = host.strip_prefix("www.").unwrap_or(host);
    let tld = |list: &[&str]| list.iter().any(|t| h.ends_with(&format!(".{t}")));
    let under = |list: &[&str]| list.iter().any(|d| h == *d || h.ends_with(&format!(".{d}")));
    let group = |g: &str| groups.get(g).cloned().unwrap_or_default();
    let under_all = |list: &[String]| list.iter().any(|d| h == d || h.ends_with(&format!(".{d}")));
    let thelocal = h
        .strip_prefix("thelocal.")
        .is_some_and(|rest| rest.chars().take(2).filter(|c| c.is_alphanumeric() || *c == '_').count() == 2);
    if thelocal {
        return "en";
    }
    if tld(&["ar", "br", "cl", "mx", "pe", "uy"])
        || under(&[
            "abcmais.com",
            "clarin.com",
            "cronista.com",
            "elespectador.com",
            "elmercurio.com",
            "eltiempo.com",
            "eltribuno.com",
            "eluniverso.com",
            "exame.com",
            "globo.com",
            "lasegunda.com",
            "latercera.com",
            "milenio.com",
            "nacion.com",
            "revistaoeste.com",
            "semana.com",
        ])
    {
        return "es.pt";
    }
    let mut esh = group("###_ch_esh_medias");
    esh.push("letemps.ch".into());
    if (tld(&["de", "at", "ch"]) && !under_all(&esh))
        || under(&["diepresse.com", "faz.net", "handelsblatt.com", "ostdeutscheallgemeine.com", "topagrar.com"])
    {
        return "de";
    }
    if tld(&["dk", "fi", "se"]) {
        return "fi.se";
    }
    if tld(&["es", "pt", "cat"])
        || under(&[
            "diariocordoba.com",
            "diariovasco.com",
            "elconfidencial.com",
            "elcorreo.com",
            "elespanol.com",
            "elpais.com",
            "elperiodico.com",
            "elperiodicodearagon.com",
            "elperiodicoextremadura.com",
            "elperiodicomediterraneo.com",
            "emporda.info",
            "expansion.com",
            "larioja.com",
            "lavanguardia.com",
            "levante-emv.com",
            "marca.com",
            "mundodeportivo.com",
            "politicaexterior.com",
        ])
    {
        return "es.pt";
    }
    let mut fr: Vec<String> = [
        "aoc.media",
        "bienpublic.com",
        "connaissancedesarts.com",
        "courrierinternational.com",
        "journaldunet.com",
        "la-croix.com",
        "lecho.be",
        "ledauphine.com",
        "legrandcontinent.eu",
        "lejsl.com",
        "lerevenu.com",
        "lesinrocks.com",
        "lesoir.be",
        "letemps.ch",
        "loeildelaphotographie.com",
        "macg.co",
        "parismatch.com",
        "philomag.com",
        "philonomist.com",
        "pourleco.com",
        "reforme.net",
        "science-et-vie.com",
        "sudinfo.be",
        "valeursactuelles.com",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    fr.extend(group("###_be_groupe_ipm"));
    fr.extend(group("###_ch_esh_medias"));
    fr.extend(group("###_fr_groupe_nice_matin"));
    if h.ends_with(".fr") || under_all(&fr) {
        return "fr";
    }
    if h.ends_with(".it")
        || under(&["eastwest.eu", "ilsole24ore.com", "italian.tech", "quotidiano.net", "tuttosport.com"])
    {
        return "it";
    }
    if tld(&["nl", "be"]) || under(&["projectcargojournal.com", "railfreight.cn", "railfreight.com", "railtech.com"]) {
        return "nl";
    }
    if tld(&["bg", "cz", "hr", "pl", "ua"]) || under(&["oko.press", "parkiet.com", "wyborcza.biz"]) {
        return "pl";
    }
    "en"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishers_logins_are_left_out() {
        let mut rule = json!({"domain": "a.b", "cs_param": {"x-api-key": "k", "article_sel": "p"},
            "exception": [{"headers_custom": {"X-Access-Token": "t", "device-type": "phone"}}]});
        without_logins(&mut rule);
        assert_eq!(
            rule,
            json!({"domain": "a.b", "cs_param": {"article_sel": "p"},
                "exception": [{"headers_custom": {"device-type": "phone"}}]})
        );
        let mut shipped: Value = serde_json::from_str(RULES_JSON).unwrap();
        let as_is = shipped.clone();
        without_logins(&mut shipped);
        assert_eq!(shipped, as_is);
    }

    #[test]
    fn random_addresses() {
        let first = |kind| random_ip(kind).split('.').next().unwrap().parse::<u32>().unwrap();
        assert_eq!((first("eu"), first("private_lan")), (185, 10));
        for _ in 0..50 {
            let ip: std::net::Ipv4Addr = random_ip("").parse().unwrap();
            assert!(ip.octets()[0] <= 223 && ip.octets()[3] > 0);
        }
    }

    #[test]
    fn copied_rules() {
        let map = |v: Value| v.as_object().cloned().unwrap();
        let mut sites = map(serde_json::json!({
            "A": {"domain": "a.example", "allow_cookies": 1, "group_rule_domains": ["d.example"]},
            "B": {"domain": "b.example", "group_rule": "A"},
            "C": {"domain": "c.example", "group_rule": "nowhere"},
        }));
        let mut defaults = map(serde_json::json!({"D": {"domain": "d.example"}, "E": {"domain": "e.example"}}));
        expand(&mut sites, Some(&mut defaults));
        assert_eq!(sites["B"]["allow_cookies"], 1);
        assert!(sites["B"].get("group_rule_domains").is_none() && sites["C"].get("allow_cookies").is_none());
        assert_eq!(defaults["D"]["allow_cookies"], 1);
        assert!(defaults["E"].get("allow_cookies").is_none());
    }

    /// Rules for made-up sites, next to the shipped ones.
    fn made_up(sites: Value) -> Rules {
        Rules::new(Some(&sites.to_string()), &[])
    }

    fn header<'a>(c: &'a Change, name: &str) -> Option<&'a str> {
        c.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    #[test]
    fn expressions() {
        assert!(Re::new("/\\.{domain}\\/a/", "x.example").is_match("www.x.example/a"));
        assert!(!Re::new("(", "").is_match("("));
        assert!(Re::of(&json!(1), "").is_none());
    }

    #[test]
    fn what_counts_as_set() {
        for (v, wanted) in [
            (json!(true), true),
            (json!(false), false),
            (json!(0), false),
            (json!("x"), true),
            (json!(""), false),
            (json!(null), false),
            (json!([]), true),
        ] {
            assert_eq!(truthy(Some(&v)), wanted, "{v}");
        }
        assert!(!truthy(None));
    }

    #[test]
    fn which_updated_rules_are_used() {
        let rules = made_up(json!({
            "New": {"domain": "new.example"},
            "Old": {"domain": "old.example", "upd_version": "0"},
            "Later": {"domain": "later.example", "upd_version_min": "9"},
            "Now": {"domain": "now.example", "upd_version_min": "1"},
            "None": {"domain": "none.example", "group": ["none.example"], "nofix": 1},
            "Options": {"domain": "#options_x"},
            "No domain": {"allow_cookies": 1},
            "Group": {"domain": "###_made_up", "group": ["a.example", "b.example", "c.example", "d.example"],
                "exception": [{"domain": "b.example", "allow_cookies": 1}, {"domain": ["c.example"], "nofix": 1}]},
            "One of it": {"domain": "d.example", "allow_cookies": 1},
        }));
        let on = |d: &str| rules.enabled(&format!("https://www.{d}/"));
        assert!(!rules.is_empty());
        assert!(on("new.example") && on("now.example") && on("a.example") && on("b.example") && on("d.example"));
        assert!(!on("old.example") && !on("later.example") && !on("none.example") && !on("c.example"));
        let no_cookies = |d: &str| rules.request(&format!("https://{d}/"), "", Kind::MainFrame).no_cookies;
        assert!(no_cookies("a.example") && !no_cookies("b.example") && !no_cookies("d.example"));
        // an updated rule takes the place of the shipped one with its title
        let shipped: Value = serde_json::from_str(RULES_JSON).unwrap();
        let is_site = |r: &Value| r["domain"].as_str().is_some_and(|d| !d.starts_with('#')) && r.get("group").is_none();
        let (title, _) = shipped["sites"].as_object().unwrap().iter().find(|(_, r)| is_site(r)).unwrap();
        let rules = made_up(json!({title: {"domain": "instead.example"}}));
        assert!(rules.enabled("https://instead.example/"));
        // what is no JSON is not used: the shipped ones are
        assert_eq!(Rules::new(Some("<html>"), &[]).len(), Rules::new(None, &[]).len());
    }

    #[test]
    fn what_requests_become() {
        let rules = made_up(json!({
            "A": {"domain": "a.example", "useragent": "bingbot", "referer": "facebook"},
            "B": {"domain": "b.example", "useragent": "facebookbot", "referer": "twitter"},
            "C": {"domain": "c.example", "useragent_custom": "Made up", "referer": "google", "random_ip": "eu",
                "headers_custom": {"X-Made-Up": "yes", "X-Number": 1}},
            "D": {"domain": "d.example", "referer_custom": "https://e.example/"},
            "F": {"domain": "f.example", "useragent": "googlebot", "headers_filter": "\\/news\\/"},
        }));
        let get = |url: &str| rules.request(url, "", Kind::MainFrame);
        let c = get("https://a.example/");
        assert!(header(&c, "User-Agent").unwrap().contains("bingbot"));
        assert_eq!(c.referer.as_deref(), Some("https://www.facebook.com/"));
        let c = get("https://b.example/");
        assert_eq!(header(&c, "User-Agent"), Some(UA_FACEBOOK));
        assert_eq!(c.referer.as_deref(), Some("https://t.co/"));
        let c = get("https://c.example/");
        assert_eq!((header(&c, "User-Agent"), header(&c, "X-Made-Up")), (Some("Made up"), Some("yes")));
        assert!(header(&c, "X-Forwarded-For").unwrap().starts_with("185.") && header(&c, "X-Number").is_none());
        assert_eq!(c.referer.as_deref(), Some("https://www.google.com/"));
        assert_eq!(get("https://d.example/").referer.as_deref(), Some("https://e.example/"));
        assert!(header(&get("https://f.example/news/1"), "User-Agent").is_some());
        assert!(header(&get("https://f.example/about"), "User-Agent").is_none());
        // pictures are asked for as always
        assert!(rules.request("https://a.example/a.png", "", Kind::Image).headers.is_empty());
        // one site has its scripts' sheets elsewhere
        let sheet = "https://assets.bwbx.io/a.css";
        assert!(!rules.request(sheet, "https://www.bloomberg.com/", Kind::Stylesheet).cancel);
    }

    #[test]
    fn inline_scripts() {
        let rules = made_up(json!({"A": {"domain": "a.example", "block_js_inline": "\\/news\\/"}}));
        assert!(rules.blocks_inline_scripts("https://a.example/news/1"));
        assert!(!rules.blocks_inline_scripts("https://a.example/about"));
        assert!(!rules.blocks_inline_scripts("https://z.example/news/1"));
        assert!(!rules.blocks_inline_scripts("about:blank"));
    }

    #[test]
    fn cookies_that_go() {
        let rules = made_up(json!({
            "A": {"domain": "a.example", "remove_cookies_select_hold": ["login"]},
            "B": {"domain": "b.example", "remove_cookies_select_drop": ["meter"]},
            "C": {"domain": "c.example", "allow_cookies": 1},
        }));
        let a = rules.cookies_to_remove("https://www.a.example/").unwrap();
        assert!(a.removes(".a.example", "meter") && !a.removes("a.example", "login"));
        let b = rules.cookies_to_remove("https://b.example/").unwrap();
        assert!(b.removes("www.b.example", "meter") && !b.removes("b.example", "other"));
        assert!(rules.cookies_to_remove("https://c.example/").is_none());
        assert!(rules.cookies_to_remove("https://z.example/").is_none());
    }

    #[test]
    fn what_page_scripts_get() {
        let rules = made_up(json!({
            "A": {"domain": "a.example", "allow_cookies": 1, "amp_unhide": 1, "cs_block": 1, "ld_json": "a|b",
                "cs_code": "[{\"rm_elem\": \"x\"}]", "add_ext_link": "a|b", "add_ext_link_type": "made up"},
            "B": {"domain": "b.example", "cs_code": [{"rm_elem": "y"}], "cs_all_frames": 1},
            "C": {"domain": "c.example", "cs_code": "text"},
        }));
        let a = rules.page("https://a.example/");
        assert!(a.dompurify && !a.all_frames);
        assert_eq!(
            a.data.clone().unwrap(),
            json!({"amp_unhide": 1, "cs_block": 1, "ld_json": "a|b", "cs_code": [{"rm_elem": "x"}],
                "add_ext_link": {"css": "a|b", "type": "made up"}})
        );
        let code = crate::page_scripts(&a, rules.version()).0.unwrap();
        assert!(code.contains("var DOMPurify = (function"));
        let b = rules.page("https://b.example/");
        assert!(b.all_frames && !b.dompurify);
        assert_eq!(b.data.unwrap()["cs_code"], json!([{"rm_elem": "y"}]));
        assert!(rules.page("https://c.example/").data.unwrap().get("cs_code").is_none());
        assert_eq!(rules.page("about:blank"), Page::default());
        // the one kind of script that goes before the page's own
        let early = Page { once_var: true, ..Page::default() };
        assert!(crate::page_scripts(&early, "1").1.unwrap().contains("go();"));
    }

    #[test]
    fn a_site_that_joins_a_group() {
        let mut rules = made_up(json!({"Group": {"domain": "###_made_up", "group": ["a.example"],
            "exception": [{"domain": "b.example", "allow_cookies": 1}]}}));
        let join = |domain: &str| Flex { domain: domain.into(), group: "###_made_up".into(), nofix: false };
        assert!(rules.add_flex(&join("b.example")) && rules.add_flex(&join("c.example")));
        assert!(!rules.add_flex(&join("c.example")), "it is one already");
        assert!(!rules.request("https://b.example/", "", Kind::MainFrame).no_cookies);
        assert!(rules.request("https://c.example/", "", Kind::MainFrame).no_cookies);
    }

    #[test]
    fn languages() {
        for (host, wanted) in [
            ("www.thelocal.de", "en"),
            ("a.com.br", "es.pt"),
            ("a.de", "de"),
            ("a.se", "fi.se"),
            ("a.es", "es.pt"),
            ("a.fr", "fr"),
            ("a.it", "it"),
            ("a.nl", "nl"),
            ("a.pl", "pl"),
            ("a.example", "en"),
        ] {
            assert_eq!(local_script(host, &HashMap::new()), wanted, "{host}");
            let page = Page { data: Some(json!({})), local: wanted, ..Page::default() };
            assert!(crate::page_scripts(&page, "1").0.is_some());
        }
    }
}
