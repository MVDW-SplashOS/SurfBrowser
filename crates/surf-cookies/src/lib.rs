//! Cookie banner blocking for SurfBrowser: I Still Don't Care About
//! Cookies (ISDCAC, GPL-3.0, OhMyGuus; a fork of Daniel Kladnik's I don't
//! care about cookies) without the extension.
//!
//! ISDCAC's background script is Rust here ([`Rules`]): which consent
//! scripts are never loaded (by address, for the page's site), and what a
//! page gets: ISDCAC's common CSS that hides banners, the site's own CSS,
//! and a handler that clicks the banner away (the site's, or the default one
//! that looks for "accept"/"close" buttons). So are its page scripts
//! ([`Run`]). The CSS and the tables of what to click are ISDCAC's, as
//! imported into `isdcac/` (tools/import_isdcac.py).

mod run;

pub use run::{Dom, Handler, Run, Value as PageValue};

use std::collections::HashMap;

use serde_json::Value;

/// The rules as imported.
pub const RULES_JSON: &str = include_str!("../isdcac/rules.json");
const COMMON_CSS: &str = include_str!("../isdcac/common.css");

struct Block {
    /// Part of the address.
    r: String,
    /// With the query string (else without it).
    q: bool,
    /// Sites where it is not blocked.
    e: Vec<String>,
}

#[derive(Default)]
struct Site {
    css: Option<String>,
    common: Option<String>,
    handler: Option<String>,
}

pub struct Rules {
    version: String,
    sites: HashMap<String, Site>,
    commons: HashMap<String, String>,
    handlers: HashMap<String, Handler>,
    common: Vec<Block>,
    groups: Vec<(String, Vec<Block>)>,
    specific: HashMap<String, Vec<String>>,
}

/// What a page (or a frame of it) gets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    /// Stylesheet that hides banners.
    pub css: String,
    /// What clicks them away, once the document is there. None: its CSS is
    /// all the site needs (but for players in its frames).
    pub handler: Option<Handler>,
}

/// A key that is a number or a string, as text.
fn key(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn blocks(v: &Value) -> Vec<Block> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| {
            Some(Block {
                r: b["r"].as_str()?.to_string(),
                q: b["q"].as_bool().unwrap_or(false),
                e: b["e"].as_array().into_iter().flatten().filter_map(|e| e.as_str().map(str::to_string)).collect(),
            })
        })
        .collect()
}

/// The host of an http(s) address without "www.", "ww2." and the like
/// (ISDCAC's `getHostname(url, true)`), lower case.
pub fn site_host(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?.rsplit('@').next()?;
    let host = authority.split(':').next()?.trim_end_matches('.').to_ascii_lowercase();
    Some(without_www(&host).to_string())
}

/// `^w{2,3}\d*\.` off a host.
fn without_www(host: &str) -> &str {
    let ws = host.bytes().take_while(|&b| b == b'w').count();
    if (2..=3).contains(&ws) {
        let digits = host[ws..].bytes().take_while(u8::is_ascii_digit).count();
        if host.as_bytes().get(ws + digits) == Some(&b'.') {
            return &host[ws + digits + 1..];
        }
    }
    host
}

/// The host and the domains above it, down to two labels (`host_levels`).
fn levels(host: &str) -> Vec<&str> {
    let mut out = vec![host];
    let mut h = host;
    while let Some((_, rest)) = h.split_once('.') {
        if !rest.contains('.') {
            break;
        }
        out.push(rest);
        h = rest;
    }
    out
}

impl Default for Rules {
    fn default() -> Self {
        Self::new()
    }
}

impl Rules {
    pub fn new() -> Rules {
        let v: Value = serde_json::from_str(RULES_JSON).expect("isdcac/rules.json is valid");
        let map = |v: &Value| -> HashMap<String, String> {
            v.as_object()
                .into_iter()
                .flatten()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                .collect()
        };
        let sites = v["rules"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(host, r)| {
                let site =
                    Site { css: r["s"].as_str().map(str::to_string), common: key(&r["c"]), handler: key(&r["j"]) };
                (host.clone(), site)
            })
            .collect();
        let b = &v["block_urls"];
        Rules {
            version: v["version"].as_str().unwrap_or("0").to_string(),
            sites,
            commons: map(&v["commons"]),
            handlers: map(&v["handlers"])
                .into_iter()
                .filter_map(|(k, name)| Some((k, Handler::named(&name)?)))
                .collect(),
            common: blocks(&b["common"]),
            groups: b["common_groups"].as_object().into_iter().flatten().map(|(k, v)| (k.clone(), blocks(v))).collect(),
            specific: b["specific"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, v)| {
                    let list = v.as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_string));
                    (k.clone(), list.collect())
                })
                .collect(),
        }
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

    /// Whether a script, stylesheet or XHR at `url`, on a page at `page_url`,
    /// is a consent tool to leave out (ISDCAC's `blockUrlCallback`).
    pub fn blocks(&self, url: &str, page_url: &str) -> bool {
        let Some(page) = site_host(page_url) else { return false };
        let levels = levels(&page);
        let clean = url.split('?').next().unwrap_or(url);
        // a matching rule decides, an exception for this site too
        let check = |list: &[Block]| -> Option<bool> {
            let b = list.iter().find(|b| if b.q { url.contains(&b.r) } else { clean.contains(&b.r) })?;
            Some(!b.e.iter().any(|e| levels.contains(&e.as_str())))
        };
        for (word, list) in &self.groups {
            if url.contains(word.as_str())
                && let Some(decision) = check(list)
            {
                return decision;
            }
        }
        if let Some(decision) = check(&self.common) {
            return decision;
        }
        levels.iter().filter_map(|l| self.specific.get(*l)).any(|rules| rules.iter().any(|r| url.contains(r.as_str())))
    }

    /// What a page of the site at `page_url` gets (ISDCAC's `doTheMagic`).
    pub fn page(&self, page_url: &str) -> Option<Page> {
        let host = site_host(page_url)?;
        let mut css = String::from(COMMON_CSS);
        let site = levels(&host)
            .into_iter()
            .filter_map(|l| self.sites.get(l))
            .find(|s| s.css.is_some() || s.common.is_some() || s.handler.is_some());
        let handler = match site {
            Some(site) => {
                let common = site.common.as_ref().and_then(|c| self.commons.get(c)).map(String::as_str);
                for extra in [site.css.as_deref(), common].into_iter().flatten() {
                    css.push('\n');
                    css.push_str(extra);
                }
                site.handler.as_ref().and_then(|j| self.handlers.get(j)).copied()
            }
            None => Some(Handler::Default),
        };
        Some(Page { css, handler })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        assert_eq!(site_host("https://www.example.co.uk/a").as_deref(), Some("example.co.uk"));
        assert_eq!(site_host("https://ww2.example.com/").as_deref(), Some("example.com"));
        assert_eq!(site_host("https://w.example.com/").as_deref(), Some("w.example.com"));
        assert_eq!(levels("a.b.example.com"), ["a.b.example.com", "b.example.com", "example.com"]);
    }

    #[test]
    fn pages() {
        let rules = Rules::new();
        assert!(rules.len() > 10_000);
        let yt = rules.page("https://www.youtube.com/watch?v=x").unwrap();
        assert!(yt.css.contains("ytd-consent-bump-v2-lightbox"));
        assert!(yt.handler.is_some());
        // an unknown site: the common CSS and the default click handler
        let other = rules.page("https://unknown.example/").unwrap();
        assert_eq!(other.handler, Some(Handler::Default));
        assert!(rules.page("file:///x").is_none());
    }

    #[test]
    fn blocking() {
        let rules = Rules::new();
        assert!(rules.blocks("https://cdn.iubenda.com/iubenda_cs.js", "https://shop.example/"));
        assert!(rules.blocks("http://cdn.iubenda.com/iubenda_cs.js", "http://www.cookietest.org/"));
        // with an exception for that site
        assert!(!rules.blocks("https://cdn.iubenda.com/iubenda_cs.js", "https://www.mediaset.it/"));
        assert!(rules.blocks("https://www.bt.com/consumer/cookie/client.js", "https://www.bt.com/"));
        assert!(!rules.blocks("https://www.bt.com/consumer/cookie/client.js", "https://shop.example/"));
        assert!(!rules.blocks("https://example.org/app.js", "https://example.org/"));
    }

    #[test]
    fn blocking_by_group() {
        let rules = Rules::default();
        assert!(!rules.is_empty() && !rules.version().is_empty());
        // (a group is a word in the address, with rules of its own)
        let (word, list) = rules.groups.iter().find(|(_, l)| l.iter().any(|b| !b.q)).unwrap();
        let rule = &list.iter().find(|b| !b.q).unwrap().r;
        assert!(rules.blocks(&format!("https://{word}.example/{rule}?{word}"), "https://shop.example/"));
    }
}
