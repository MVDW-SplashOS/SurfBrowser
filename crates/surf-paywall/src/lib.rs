//! Paywall bypass for SurfBrowser: Bypass Paywalls Clean (BPC, MIT,
//! magnolia1234) without the extension.
//!
//! BPC is a Firefox extension: a background script with site rules that
//! changes requests (blocks paywall scripts, sends Googlebot's user agent or
//! a search engine's referer, holds back cookies), and page scripts with a
//! fix per site. Here the background script is Rust ([`Rules`], used by
//! the engine on the network thread and in the renderer), as content blocking
//! is Brave's Rust engine; BPC's page scripts are kept as they are (they edit
//! each site's page, as uBlock Origin's scriptlets do for content blocking)
//! and get what they ask the extension for from [`page_script`]'s bridge.
//!
//! `bpc/` holds the imported BPC (tools/import_bpc.py): its rules as JSON,
//! its page scripts and its licence. BPC's rule updates (sites_updated.json)
//! are fetched by the browser ([`UPDATES_URL`]).

mod rules;

pub use rules::{Change, CookieRule, Flex, Kind, Page, RULES_JSON, Rules, UPDATED_JSON, UPDATES_URL, host};

const SHIM: &str = include_str!("shim.js");
const CONTENT: &str = include_str!("../bpc/contentScript.js");
const ONCE: &str = include_str!("../bpc/contentScript_once.js");
const ONCE_VAR: &str = include_str!("../bpc/contentScript_once_var.js");
const PURIFY: &str = include_str!("../bpc/lib/purify.min.js");

fn local(name: &str) -> &'static str {
    match name {
        "de" => include_str!("../bpc/cs_local/contentScript_de.js"),
        "es.pt" => include_str!("../bpc/cs_local/contentScript_es.pt.js"),
        "fi.se" => include_str!("../bpc/cs_local/contentScript_fi.se.js"),
        "fr" => include_str!("../bpc/cs_local/contentScript_fr.js"),
        "it" => include_str!("../bpc/cs_local/contentScript_it.js"),
        "nl" => include_str!("../bpc/cs_local/contentScript_nl.js"),
        "pl" => include_str!("../bpc/cs_local/contentScript_pl.js"),
        _ => include_str!("../bpc/cs_local/contentScript_en.js"),
    }
}

/// `code` in a function of the bridge's two native functions,
/// `(fetch(url, method, headers_json, body, done(ok, text)), flex(domain,
/// group, nofix))`, that runs it once the page loaded (BPC runs when a tab
/// is "complete"), or at once. BPC's names stay inside that function: the
/// page sees none of them.
fn wrap(code: &str, data: &str, version: &str, at_load: bool) -> String {
    let when = if at_load {
        "if (document.readyState === 'complete') setTimeout(go);\n  else addEventListener('load', () => setTimeout(go), { once: true });"
    } else {
        "go();"
    };
    let version = serde_json::to_string(version).unwrap_or_default();
    format!(
        "(function (fetchNative, flexNative) {{\nconst go = function () {{\n\
         var surf = ({SHIM})(fetchNative, flexNative, {data}, {version});\n\
         var chrome = surf.api, browser = surf.api;\n\
         {code}\n;\nsurf.start();\n}};\n  {when}\n}})"
    )
}

/// The page scripts of [`Page`]: the one to run when the page loaded, and
/// the one to run before the page's own scripts. Each is a function of the
/// bridge (see `wrap`).
pub fn page_scripts(page: &Page, version: &str) -> (Option<String>, Option<String>) {
    let at_load = if let Some(data) = &page.data {
        let mut code = String::new();
        if page.dompurify {
            // as a module of its own: not on the page's window, and no AMD
            // loader of the page sees it
            code.push_str(
                "var DOMPurify = (function () { var exports, module, define, globalThis = {}, self = globalThis;\n",
            );
            code.push_str(PURIFY);
            code.push_str("\n; return globalThis.DOMPurify; }).call({});\n");
        }
        code.push_str(CONTENT);
        code.push_str("\n;\n");
        code.push_str(local(page.local));
        Some(wrap(&code, &data.to_string(), version, true))
    } else if page.once {
        Some(wrap(ONCE, "null", version, true))
    } else {
        None
    };
    let early = page.once_var.then(|| wrap(ONCE_VAR, "null", version, false));
    (at_load, early)
}

/// Google's AMP cache: the page itself instead (BPC redirects top-level
/// pages of `*.cdn.ampproject.org/*/s/*` and `*.google.com/amp/s/*`).
pub fn amp_redirect(url: &str) -> Option<String> {
    let h = host(url)?;
    let path = url.split('?').next()?;
    let rest = if h.ends_with(".cdn.ampproject.org") {
        let after = path.split_once(".cdn.ampproject.org/")?.1;
        let (kind, rest) = after.split_once("/s/")?;
        if kind.len() != 1 || !kind.chars().all(|c| c.is_ascii_lowercase()) {
            return None;
        }
        rest
    } else if h == "google.com" || h.ends_with(".google.com") {
        path.split_once(".google.com/amp/s/").or_else(|| path.split_once("//google.com/amp/s/"))?.1
    } else {
        return None;
    };
    Some(format!("https://{}", percent_decode(rest)))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(b) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_rule_compiles() {
        let rules = Rules::new(None, &[]);
        assert!(rules.len() > 500, "{} sites", rules.len());
        assert_eq!(rules.check_all(), Vec::<String>::new());
    }

    #[test]
    fn requests() {
        let rules = Rules::new(None, &[]);
        // a site's own paywall script, from its page
        let c = rules.request("https://cdn.poool.fr/v3/access.min.js", "https://www.actu.fr/article", Kind::Script);
        assert!(c.cancel);
        // poool.fr is a paywall service: blocked for every site
        let c = rules.request("https://cdn.poool.fr/v3/access.min.js", "https://example.org/", Kind::Script);
        assert!(c.cancel);
        // a site's own rule applies on its pages only
        let c = rules.request("https://www.actu.fr/x.js", "https://example.org/", Kind::Script);
        assert!(!c.cancel);
        // images are never blocked
        let c = rules.request("https://cdn.poool.fr/logo.png", "https://www.actu.fr/", Kind::Image);
        assert!(!c.cancel);
        // Googlebot for a googlebot site's page
        let page = rules.sites_with("useragent", "googlebot").into_iter().next().expect("a googlebot site");
        let c = rules.request(&format!("https://www.{page}/news/1"), "", Kind::MainFrame);
        assert!(c.headers.iter().any(|(k, v)| k == "User-Agent" && v.contains("Googlebot")), "{page}: {c:?}");
        assert_eq!(c.referer.as_deref(), Some("https://www.google.com/"));
        // nothing for other sites
        assert!(rules.request("https://example.org/", "", Kind::MainFrame).is_empty());
    }

    #[test]
    fn restrictions() {
        let rules = Rules::new(None, &[]);
        assert!(rules.enabled("https://www.ft.com/content/x"));
        assert!(!rules.enabled("https://cn.ft.com/story/x"));
        assert!(rules.enabled("https://www.nytimes.com/2026/01/01/world/x.html"));
        assert!(!rules.enabled("https://www.nytimes.com/games/wordle"));
    }

    #[test]
    fn pages() {
        let rules = Rules::new(None, &[]);
        let p = rules.page("https://www.lemonde.fr/article.html");
        assert!(p.data.is_some());
        assert_eq!(p.local, "fr");
        let p = rules.page("https://www.spiegel.de/x");
        assert_eq!(p.local, "de");
        // an unknown site: is it part of a known group?
        let p = rules.page("https://blog.example.org/post");
        assert!(p.data.is_none() && p.once);
        let (at_load, early) = page_scripts(&p, rules.version());
        assert!(at_load.unwrap().contains("custom_domain") && early.is_none());
        // a known site's scripts
        let p = rules.page("https://www.nytimes.com/2026/01/01/world/x.html");
        let (at_load, _) = page_scripts(&p, rules.version());
        assert!(at_load.unwrap().contains("cs_default"));
    }

    #[test]
    fn flex_sites_join_their_group() {
        let mut rules = Rules::new(None, &[]);
        assert!(!rules.enabled("https://news.example.org/"));
        let f = Flex { domain: "example.org".into(), group: "###_wp_leaky_paywall".into(), nofix: false };
        assert!(rules.add_flex(&f));
        assert!(rules.enabled("https://news.example.org/"));
        assert!(!rules.page("https://news.example.org/").once);
        // a group BPC has no fix for
        let f = Flex { domain: "other.example".into(), group: "###_ghost".into(), nofix: true };
        assert!(!rules.add_flex(&f));
        assert!(!rules.page("https://other.example/").once);
    }

    #[test]
    fn cookies() {
        let rules = Rules::new(None, &[]);
        let site = rules.sites_with_key("remove_cookies_select_drop").into_iter().next().expect("a site");
        let rule = rules.cookies_to_remove(&format!("https://www.{site}/")).expect("removes cookies");
        assert!(!rule.removes(&format!(".{site}"), "OptanonConsent"));
        assert!(!rule.removes("example.org", "x"));
    }

    #[test]
    fn amp() {
        assert_eq!(
            amp_redirect("https://www-example-com.cdn.ampproject.org/c/s/www.example.com/a.amp.html?x=1").as_deref(),
            Some("https://www.example.com/a.amp.html")
        );
        assert_eq!(
            amp_redirect("https://www.google.com/amp/s/www.example.com/a%20b").as_deref(),
            Some("https://www.example.com/a b")
        );
        assert_eq!(amp_redirect("https://www.google.com/search?q=amp"), None);
        assert_eq!(amp_redirect("https://a-example.cdn.ampproject.org/xx/s/a.example/"), None);
        assert_eq!(amp_redirect("https://a.example/amp/s/"), None);
    }
}
