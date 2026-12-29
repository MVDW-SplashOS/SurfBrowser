//! Which sites an extension can see, as the sections of the extensions menu:
//! by the host patterns it was given, as Chrome sorts its own menu.

use crate::Manifest;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SiteAccess {
    /// It reads and changes the site's pages.
    Granted,
    /// It asks for the page in front when it is used (`activeTab`).
    Requested,
    None,
}

/// The scheme and host of an address extensions can be let into; None for
/// the browser's own pages and the Web Store, which are closed to them all.
fn open_site(url: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let (scheme, host) = (scheme, host(authority));
    match scheme {
        "file" => Some((scheme, "")),
        "http" | "https" if host.is_empty() || host == "chromewebstore.google.com" => None,
        "http" | "https" => {
            let store = host == "chrome.google.com" && rest[authority.len()..].starts_with("/webstore");
            (!store).then_some((scheme, host))
        }
        _ => None,
    }
}

/// The host in `user@host:port` (an IPv6 one with its brackets).
fn host(authority: &str) -> &str {
    let host = authority.rsplit('@').next().unwrap_or_default();
    match host.rfind(':') {
        Some(colon) if !host[colon..].contains(']') => &host[..colon],
        _ => host,
    }
}

/// Whether extensions can see the page at `url` at all.
pub fn is_open(url: &str) -> bool {
    open_site(url).is_some()
}

/// Whether a match pattern (`*://*.example.com/*`) takes in the site of
/// `url`. Its path does not count: the question is the site.
fn covers(pattern: &str, url: &str) -> bool {
    let Some((scheme, site)) = open_site(url) else { return false };
    if pattern == "<all_urls>" {
        return true;
    }
    let Some((wanted, rest)) = pattern.split_once("://") else { return false };
    if wanted != scheme && !(wanted == "*" && scheme != "file") {
        return false;
    }
    if scheme == "file" {
        return true;
    }
    let (wanted, site) =
        (host(rest.split('/').next().unwrap_or_default()).to_ascii_lowercase(), site.to_ascii_lowercase());
    match wanted.strip_prefix("*.") {
        Some(domain) => site == domain || site.strip_suffix(domain).is_some_and(|sub| sub.ends_with('.')),
        None => wanted == "*" || wanted == site,
    }
}

impl Manifest {
    /// What it may do with the page at `url`. `later`: the patterns it was
    /// given while it ran (`permissions.request`), only asked for when they
    /// make a difference.
    pub fn site_access(&self, url: &str, later: impl FnOnce() -> Vec<String>) -> SiteAccess {
        let any = |patterns: &[String]| patterns.iter().any(|p| covers(p, url));
        if any(&self.permissions) || (any(&self.optional_hosts) && any(&later())) {
            SiteAccess::Granted
        } else if is_open(url) && self.permissions.iter().any(|p| p == "activeTab") {
            SiteAccess::Requested
        } else {
            SiteAccess::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns() {
        for (pattern, url, wanted) in [
            ("<all_urls>", "https://a.example/x", true),
            ("<all_urls>", "file:///home/a.html", true),
            ("<all_urls>", "chrome://settings/", false),
            ("<all_urls>", "about:blank", false),
            ("<all_urls>", "https://chromewebstore.google.com/", false),
            ("<all_urls>", "https://chrome.google.com/webstore/category", false),
            ("<all_urls>", "https://chrome.google.com/", true),
            ("*://*/*", "http://a.example:8080/", true),
            ("*://*/*", "file:///home/a.html", false),
            ("file:///*", "file:///home/a.html", true),
            ("https://*/*", "http://a.example/", false),
            ("*://*.example.com/*", "https://example.com", true),
            ("*://*.example.com/*", "https://a.b.Example.com?q", true),
            ("*://*.example.com/*", "https://notexample.com/", false),
            ("*://*.example.com/*", "https://example.com@evil.test/", false),
            ("https://example.com/docs/*", "https://example.com/", true),
            ("https://example.com/*", "https://www.example.com/", false),
            ("http://localhost:3000/*", "http://localhost:3000/", true),
            ("http://[::1]/*", "http://[::1]:80/", true),
            ("tabs", "https://example.com/", false),
        ] {
            assert_eq!(covers(pattern, url), wanted, "{pattern} {url}");
        }
    }

    #[test]
    fn sections() {
        let m = |v| Manifest::from_value(&v, None);
        let none = Vec::new;
        let (site, other) = ("https://a.example/", "https://b.example/");
        let e = m(serde_json::json!({"permissions": ["activeTab"], "host_permissions": ["https://a.example/*"]}));
        assert_eq!(e.site_access(site, none), SiteAccess::Granted);
        assert_eq!(e.site_access(other, none), SiteAccess::Requested);
        assert_eq!(e.site_access("chrome://version/", none), SiteAccess::None);
        let e = m(serde_json::json!({"content_scripts": [{"matches": ["https://a.example/*"]}]}));
        assert_eq!(e.site_access(site, none), SiteAccess::Granted);
        assert_eq!(e.site_access(other, || unreachable!()), SiteAccess::None);
        // given later: both ways a manifest names them
        for key in ["optional_host_permissions", "optional_permissions"] {
            let e = m(serde_json::json!({key: ["*://*/*", "history"]}));
            assert_eq!(e.site_access(site, none), SiteAccess::None);
            assert_eq!(e.site_access(site, || vec!["https://a.example/*".into()]), SiteAccess::Granted);
        }
    }
}
