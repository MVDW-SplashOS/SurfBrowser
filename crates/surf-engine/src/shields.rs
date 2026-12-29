//! Shields, per site (the address bar's shield menu): content blocking,
//! cookie banner blocking and the paywall bypass can each be off for a
//! site. A page's site decides for everything on it (its frames and
//! requests), as in Brave.
//!
//! Also cookie banner blocking itself (surf-cookies: I Still Don't Care
//! About Cookies' rules): consent scripts are left out (network thread), and
//! pages get ISDCAC's CSS and click scripts (renderer).
//!
//! Renderers get the switches in each browser's creation info and in a
//! message when they change.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{OnceLock, RwLock};

use cef::*;

const KEY: &str = "surf.shields";
const UPDATE: &str = "surf-shields-update";

/// What is on for a site.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SiteShields {
    pub ads: bool,
    pub cookie_banners: bool,
    pub paywalls: bool,
}

impl Default for SiteShields {
    fn default() -> Self {
        SiteShields { ads: true, cookie_banners: true, paywalls: true }
    }
}

static COOKIE_BANNERS: AtomicBool = AtomicBool::new(true);
static VERSION: AtomicI32 = AtomicI32::new(1);
/// Sites with something off: host (without "www.") -> shields.
static SITES: RwLock<Option<HashMap<String, SiteShields>>> = RwLock::new(None);

/// The site key of an address: its host without "www.".
pub fn site_of(url: &str) -> Option<String> {
    let host = surf_paywall::host(url)?;
    Some(host.strip_prefix("www.").map(str::to_string).unwrap_or(host))
}

fn lookup(sites: &HashMap<String, SiteShields>, url: &str) -> SiteShields {
    let Some(site) = site_of(url) else { return SiteShields::default() };
    let mut h = site.as_str();
    loop {
        if let Some(s) = sites.get(h) {
            return *s;
        }
        match h.split_once('.') {
            Some((_, rest)) if rest.contains('.') => h = rest,
            _ => return SiteShields::default(),
        }
    }
}

/// Browser process: the shields for a page at `url`.
pub fn site_shields(url: &str) -> SiteShields {
    SITES.read().ok().and_then(|s| s.as_ref().map(|s| lookup(s, url))).unwrap_or_default()
}

/// The sites with something off (the UI keeps them). Pages loaded after
/// this follow them; requests at once.
pub fn set_site_shields(sites: Vec<(String, SiteShields)>) {
    if let Ok(mut s) = SITES.write() {
        *s = Some(sites.into_iter().filter(|(_, v)| *v != SiteShields::default()).collect());
    }
    broadcast();
}

/// Cookie banner blocking on or off (the user's setting).
pub fn set_cookie_banner_blocking(on: bool) {
    if COOKIE_BANNERS.swap(on, Ordering::Relaxed) != on {
        broadcast();
    }
}

fn state_json() -> String {
    let sites = SITES.read().ok().and_then(|s| s.clone()).unwrap_or_default();
    let sites: serde_json::Map<String, serde_json::Value> =
        sites.into_iter().map(|(k, v)| (k, serde_json::json!([v.ads, v.cookie_banners, v.paywalls]))).collect();
    serde_json::json!({"cookie_banners": COOKIE_BANNERS.load(Ordering::Relaxed), "sites": sites}).to_string()
}

fn broadcast() {
    let version = VERSION.fetch_add(1, Ordering::SeqCst) + 1;
    let state = state_json();
    crate::extension_tabs::update_page_info(serde_json::json!({KEY: state, format!("{KEY}.version"): version}), &[]);
    for browser in crate::webview::all_browsers() {
        let (Some(frame), Some(mut message)) = (browser.main_frame(), process_message_create(Some(&UPDATE.into())))
        else {
            continue;
        };
        if let Some(args) = message.argument_list() {
            args.set_int(0, version);
            args.set_string(1, Some(&state.as_str().into()));
        }
        frame.send_process_message(ProcessId::RENDERER, Some(&mut message));
    }
}

pub(crate) fn add_extra_info(info: &mut Option<DictionaryValue>) {
    if info.is_none() {
        *info = dictionary_value_create();
    }
    let Some(dict) = info else { return };
    dict.set_string(Some(&KEY.into()), Some(&state_json().as_str().into()));
    dict.set_int(Some(&format!("{KEY}.version").as_str().into()), VERSION.load(Ordering::SeqCst));
}

fn cookie_rules() -> &'static surf_cookies::Rules {
    static RULES: OnceLock<surf_cookies::Rules> = OnceLock::new();
    RULES.get_or_init(surf_cookies::Rules::new)
}

/// The address of the page a request belongs to: the main frame's, or
/// while the first page loads (CEF has no address for it yet) the document
/// that made the request.
pub(crate) fn top_url(browser: Option<&Browser>, request: &Request, initiator: Option<&CefString>) -> String {
    if *request.resource_type().as_ref() == sys::cef_resource_type_t::RT_MAIN_FRAME {
        return CefString::from(&request.url()).to_string();
    }
    let web = |u: &String| u.starts_with("http://") || u.starts_with("https://");
    browser
        .and_then(|b| b.main_frame())
        .map(|f| CefString::from(&f.url()).to_string())
        .filter(web)
        .or_else(|| initiator.map(|i| i.to_string()).filter(web))
        .or_else(|| Some(CefString::from(&request.referrer_url()).to_string()).filter(web))
        .unwrap_or_default()
}

/// Network thread: a consent tool's script, stylesheet or XHR to leave out.
pub(crate) fn blocks_consent_request(request: &Request, top: &str) -> bool {
    use sys::cef_resource_type_t as R;
    if !COOKIE_BANNERS.load(Ordering::Relaxed) || !site_shields(top).cookie_banners {
        return false;
    }
    if !matches!(*request.resource_type().as_ref(), R::RT_SCRIPT | R::RT_STYLESHEET | R::RT_XHR) {
        return false;
    }
    let url = CefString::from(&request.url()).to_string();
    let blocked = cookie_rules().blocks(&url, top);
    log::trace!("cookie banners: {url} on {top:?}: {blocked}");
    if blocked {
        log::debug!("cookie banners: {url} left out on {top}");
    }
    blocked
}

// ---- renderer process ------------------------------------------------------

thread_local! {
    static R_STATE: RefCell<(i32, bool, HashMap<String, SiteShields>)> =
        RefCell::new((0, false, HashMap::new()));
}

fn take(version: i32, json: &str) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return };
    let sites = v["sites"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, s)| {
            let b = |i: usize| s[i].as_bool().unwrap_or(true);
            (k.clone(), SiteShields { ads: b(0), cookie_banners: b(1), paywalls: b(2) })
        })
        .collect();
    R_STATE.with_borrow_mut(|s| {
        if s.0 < version {
            *s = (version, v["cookie_banners"].as_bool().unwrap_or(false), sites);
        }
    });
}

/// Renderer: the shields for a page at `url`.
pub(crate) fn renderer_shields(url: &str) -> SiteShields {
    R_STATE.with_borrow(|s| lookup(&s.2, url))
}

pub(crate) fn on_browser_created(info: &DictionaryValue) {
    let state = CefString::from(&info.string(Some(&KEY.into()))).to_string();
    if !state.is_empty() {
        take(info.int(Some(&format!("{KEY}.version").as_str().into())), &state);
    }
}

pub(crate) fn on_renderer_message(message: &ProcessMessage) -> bool {
    if CefString::from(&message.name()).to_string() != UPDATE {
        return false;
    }
    if let Some(args) = message.argument_list() {
        take(args.int(0), &CefString::from(&args.string(1)).to_string());
    }
    true
}

/// The page a frame belongs to: the main frame's address, or the frame's
/// own when this process does not have the main frame.
pub(crate) fn renderer_top_url(browser: Option<&Browser>, frame: &Frame) -> String {
    let own = CefString::from(&frame.url()).to_string();
    if frame.is_main() == 1 {
        return own;
    }
    browser
        .and_then(|b| b.main_frame())
        .map(|f| CefString::from(&f.url()).to_string())
        .filter(|u| u.starts_with("http"))
        .unwrap_or(own)
}

/// Cloudflare's captcha (Turnstile, and its "Just a moment..." pages) runs in
/// a frame of this site, and takes what looks at its document for a robot:
/// the search for banners made it ask for a click, or not let the user in.
fn is_captcha(url: &str) -> bool {
    surf_paywall::host(url).is_some_and(|h| h == "challenges.cloudflare.com")
}

/// Renderer: a frame's script context: the cookie banner CSS and scripts.
pub(crate) fn on_context_created(browser: Option<&Browser>, frame: &Frame, context: &mut V8Context) {
    let url = CefString::from(&frame.url()).to_string();
    if !(url.starts_with("http://") || url.starts_with("https://")) || is_captcha(&url) {
        return;
    }
    let top = renderer_top_url(browser, frame);
    let on = R_STATE.with_borrow(|s| s.1);
    if !on || !renderer_shields(&top).cookie_banners {
        return;
    }
    let Some(page) = cookie_rules().page(&top) else { return };
    crate::cookie_banners::attach(context, page);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites() {
        let mut m = HashMap::new();
        m.insert("example.com".to_string(), SiteShields { ads: false, ..Default::default() });
        assert!(!lookup(&m, "https://www.example.com/a").ads);
        assert!(!lookup(&m, "https://news.example.com/").ads);
        assert!(lookup(&m, "https://example.org/").ads);
        assert_eq!(site_of("https://www.Example.com/x").as_deref(), Some("example.com"));
    }

    #[test]
    fn captchas() {
        assert!(is_captcha("https://challenges.cloudflare.com/cdn-cgi/challenge-platform/h/g/turnstile"));
        assert!(!is_captcha("https://www.cloudflare.com/"));
        assert!(!is_captcha("https://challenges.cloudflare.com.example/"));
        assert!(!is_captcha("https://example.com/?u=https://challenges.cloudflare.com/"));
    }
}
