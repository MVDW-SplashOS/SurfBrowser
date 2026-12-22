//! Links for other apps (`mailto:`, `steam:`, `roblox-player:`): CEF drops
//! them without a word, so the UI hears of them and asks what to do.

use std::cell::RefCell;

use cef::*;

use crate::WebView;

/// What Chromium shows itself.
const OWN: [&str; 22] = [
    "about",
    "blob",
    "chrome",
    "chrome-error",
    "chrome-extension",
    "chrome-native",
    "chrome-search",
    "chrome-untrusted",
    "cid",
    "content",
    "data",
    "devtools",
    "externalfile",
    "file",
    "filesystem",
    "http",
    "https",
    "isolated-app",
    "javascript",
    "view-source",
    "ws",
    "wss",
];

/// Never given to an app, as in Chrome (its external_protocol_handler.cc).
const REFUSED: [&str; 15] = [
    "afp",
    "disk",
    "disks",
    "hcp",
    "ie.http",
    "mk",
    "ms-help",
    "nntp",
    "res",
    "search",
    "search-ms",
    "shell",
    "trash",
    "vbscript",
    "vnd.ms.radio",
];

/// A page (or the user, in the address bar) opens a link for another app.
#[derive(Clone, Debug, PartialEq)]
pub struct AppLink {
    pub url: String,
    /// Lower case, without the colon.
    pub scheme: String,
    /// Where it comes from ("https://example.com/"); empty for the user's
    /// own address, or a page without one.
    pub origin: String,
    /// It comes from the page itself, or a frame of the same site.
    pub own_site: bool,
    /// The user clicked for it.
    pub clicked: bool,
}

type Handler = Box<dyn Fn(&WebView, AppLink)>;

thread_local! {
    static HANDLER: RefCell<Option<Handler>> = RefCell::default();
}

/// Who asks the user and starts the app.
pub fn set_app_link_handler(f: impl Fn(&WebView, AppLink) + 'static) {
    HANDLER.set(Some(Box::new(f)));
}

/// The scheme of `url`, when it is not the engine's.
fn scheme_for_apps(url: &str) -> Option<String> {
    let (scheme, _) = url.split_once(':')?;
    let scheme = scheme.to_ascii_lowercase();
    let mut letters = scheme.chars();
    let valid = letters.next().is_some_and(|c| c.is_ascii_alphabetic())
        && letters.all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
    (valid && !OWN.contains(&scheme.as_str())).then_some(scheme)
}

/// "https://example.com:8080/" of an address on the web.
fn origin(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://").filter(|(s, _)| matches!(*s, "http" | "https"))?;
    let host = rest.split(['/', '?', '#']).next()?.rsplit('@').next()?;
    (!host.is_empty()).then(|| format!("{scheme}://{host}/"))
}

/// The frame's own address, or for one without (`about:blank`) that of the
/// page around it.
fn asking(frame: Option<&Frame>) -> Option<String> {
    let mut frame = frame.cloned();
    while let Some(f) = frame {
        if let Some(o) = origin(&CefString::from(&f.url()).to_string()) {
            return Some(o);
        }
        frame = f.parent();
    }
    None
}

/// Is `url` for another app? Then the handler has it, and there is nothing
/// to load.
pub(crate) fn hand_over(view: Option<&WebView>, frame: Option<&Frame>, url: &str, clicked: bool) -> bool {
    let Some(scheme) = scheme_for_apps(url) else { return false };
    if REFUSED.contains(&scheme.as_str()) {
        log::warn!("a link with {scheme}: is not opened");
        return true;
    }
    // (SplashOS Downloads takes magnet: links)
    if crate::downloads::hand_over(url) {
        return true;
    }
    let Some(view) = view else { return true };
    let top = origin(&view.uri());
    let from = asking(frame).or_else(|| top.clone());
    let link =
        AppLink { url: url.to_string(), scheme, own_site: from == top, origin: from.unwrap_or_default(), clicked };
    // not inside CEF's callback
    let view = view.clone();
    gtk::glib::idle_add_local_once(move || {
        HANDLER.with_borrow(|h| {
            if let Some(f) = h {
                f(&view, link);
            }
        });
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_for_apps() {
        for (url, scheme) in [
            ("mailto:ann@example.com", "mailto"),
            ("roblox-player:1+launchmode:play+gameinfo:x", "roblox-player"),
            ("STEAM://run/440", "steam"),
            ("web+app:x", "web+app"),
        ] {
            assert_eq!(scheme_for_apps(url).as_deref(), Some(scheme), "{url}");
        }
        for url in
            ["https://a.com/", "HTTP://a.com", "about:blank", "blob:https://a.com/1", "", "/path", "1a:b", "a b:c"]
        {
            assert_eq!(scheme_for_apps(url), None, "{url}");
        }
    }

    #[test]
    fn where_it_comes_from() {
        assert_eq!(origin("https://www.roblox.com/games/1?a#b").as_deref(), Some("https://www.roblox.com/"));
        assert_eq!(origin("http://localhost:80?x").as_deref(), Some("http://localhost:80/"));
        assert_eq!(origin("https://bank.com@evil.com/").as_deref(), Some("https://evil.com/"));
        assert_eq!(origin("about:blank"), None);
        assert_eq!(origin("https:///"), None);
    }

    #[test]
    fn some_are_never_opened() {
        assert!(hand_over(None, None, "vbscript:x", true));
        assert!(hand_over(None, None, "mailto:x", true));
        assert!(!hand_over(None, None, "https://a.com", true));
    }
}
