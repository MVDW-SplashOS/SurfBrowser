//! Dangerous sites: a page about to open a site on a list of malware or
//! phishing sites shows a warning instead ([`DANGEROUS_MALWARE`],
//! [`DANGEROUS_PHISHING`]); the user may go on to that site until the
//! browser closes.
//!
//! The lists are checked on this computer: no address leaves it (Google's
//! Safe Browsing needs a Google key and sends address hashes to Google).
//! They are malware-filter's (URLhaus for malware; OpenPhish, PhishTank and
//! PhishStats for phishing), which leave out popular sites; surf-browser
//! fetches them and hands them over with [`set_safe_browsing_lists`].

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

/// The load error of a page on the malware list; outside Chromium's range.
pub const DANGEROUS_MALWARE: i32 = -10_101;
/// The load error of a page on the phishing list.
pub const DANGEROUS_PHISHING: i32 = -10_102;

static ENABLED: AtomicBool = AtomicBool::new(true);
static LISTS: RwLock<Option<Arc<Lists>>> = RwLock::new(None);
/// Sites the user chose to open anyway: (session, host).
static ALLOWED: Mutex<Vec<(u8, String)>> = Mutex::new(Vec::new());

#[derive(Default)]
struct Lists {
    malware: HashSet<String>,
    phishing: HashSet<String>,
}

/// Warnings on or off (the user's setting).
pub fn set_safe_browsing(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

/// One host per line; `#` comments.
fn parse(text: &str) -> HashSet<String> {
    text.lines()
        .filter_map(|l| l.split('#').next()?.split_whitespace().next())
        .map(|h| h.trim_end_matches('.').to_ascii_lowercase())
        .filter(|h| h.contains('.'))
        .collect()
}

/// The lists to use from now on. Returns how many sites they have.
pub fn set_safe_browsing_lists(malware: &str, phishing: &str) -> usize {
    let lists = Lists { malware: parse(malware), phishing: parse(phishing) };
    let count = lists.malware.len() + lists.phishing.len();
    *LISTS.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(lists));
    count
}

/// `url`'s host, for http:// and https:// addresses.
fn host(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?.rsplit('@').next()?;
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next()?,
        None => authority.rsplit_once(':').map_or(authority, |(h, _)| h),
    };
    Some(host.trim_end_matches('.').to_ascii_lowercase())
}

/// The host and the domains above it, down to two labels: a listed domain
/// takes its subdomains along (the lists leave out popular sites, so no
/// hosting service is listed whole).
fn candidates(host: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(host);
    std::iter::from_fn(move || {
        let current = rest?;
        rest = current.split_once('.').map(|(_, r)| r).filter(|r| r.contains('.'));
        Some(current)
    })
}

/// The warning `url` needs, if any.
pub(crate) fn check(url: &str, session: u8) -> Option<i32> {
    if !ENABLED.load(Ordering::Relaxed) {
        return None;
    }
    let host = host(url)?;
    let lists = LISTS.read().unwrap_or_else(|e| e.into_inner()).clone()?;
    let code = candidates(&host).find_map(|h| {
        if lists.phishing.contains(h) {
            Some(DANGEROUS_PHISHING)
        } else if lists.malware.contains(h) {
            Some(DANGEROUS_MALWARE)
        } else {
            None
        }
    })?;
    let allowed = ALLOWED.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|(s, h)| *s == session && *h == host);
    (!allowed).then_some(code)
}

/// The user goes on to `url`'s site anyway (in this kind of window).
pub(crate) fn allow(url: &str, session: u8) {
    if let Some(host) = host(url) {
        ALLOWED.lock().unwrap_or_else(|e| e.into_inner()).push((session, host));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        assert_eq!(host("https://User@Evil.Example.com.:8443/a?b").as_deref(), Some("evil.example.com"));
        assert_eq!(host("http://[2001:db8::1]:80/").as_deref(), Some("2001:db8::1"));
        assert_eq!(host("file:///etc/passwd"), None);
        let c: Vec<_> = candidates("a.b.evil.com").collect();
        assert_eq!(c, ["a.b.evil.com", "b.evil.com", "evil.com"]);
        assert_eq!(candidates("1.2.3.4").count(), 3);
    }

    #[test]
    fn warns() {
        set_safe_browsing_lists(
            "# Title: Malicious Domains\nmalware.example\n0utpusetup.tos-cn-shanghai.volces.com\n",
            "login-bank.example # phishing\n\n",
        );
        assert_eq!(check("https://malware.example/x.exe", 0), Some(DANGEROUS_MALWARE));
        assert_eq!(check("http://cdn.malware.example/", 0), Some(DANGEROUS_MALWARE));
        assert_eq!(check("https://LOGIN-BANK.example./", 1), Some(DANGEROUS_PHISHING));
        assert_eq!(check("https://volces.com/", 0), None);
        assert_eq!(check("https://example/", 0), None);
        assert_eq!(check("https://bank.example/", 0), None);
        allow("https://login-bank.example/form", 1);
        assert_eq!(check("https://login-bank.example/", 1), None);
        // a private window is asked again
        assert_eq!(check("https://login-bank.example/", 0), Some(DANGEROUS_PHISHING));
        set_safe_browsing(false);
        assert_eq!(check("https://malware.example/", 0), None);
        set_safe_browsing(true);
    }
}
