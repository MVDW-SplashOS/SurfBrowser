//! The normal windows' cookie store (not private or Tor windows: they keep
//! their own): cookies brought over from another browser, and a site's
//! cookies for the sign-in window.

use std::cell::RefCell;
use std::rc::Rc;

use cef::*;

/// A cookie as another browser had it.
#[derive(Clone, Debug)]
pub struct ImportedCookie {
    /// `.example.com` for the site and its subdomains, `example.com` for
    /// that host only.
    pub domain: String,
    pub name: String,
    pub value: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    /// -1 unspecified, 0 none, 1 lax, 2 strict.
    pub same_site: i8,
    /// Unix time, microseconds.
    pub expires: i64,
    pub created: i64,
    pub last_access: i64,
}

/// Microseconds from 1601 (CEF's base time) to 1970.
const BASE_OFFSET: i64 = 11_644_473_600 * 1_000_000;

fn base(unix_us: i64) -> Basetime {
    Basetime { val: unix_us + BASE_OFFSET }
}

/// Adds `cookies` to the store (UI thread, CEF running). Returns how many
/// it took; ones it refuses (malformed, or rules newer Chromium enforces)
/// are left out.
pub fn import_cookies(cookies: &[ImportedCookie]) -> usize {
    let Some(manager) = cookie_manager_get_global_manager(None) else {
        log::warn!("import: no cookie store");
        return 0;
    };
    let mut taken = 0;
    for c in cookies {
        let host = c.domain.trim_start_matches('.');
        if host.is_empty() || c.name.is_empty() && c.value.is_empty() {
            continue;
        }
        let scheme = if c.secure { "https" } else { "http" };
        let path = if c.path.starts_with('/') { c.path.as_str() } else { "/" };
        let url = CefString::from(format!("{scheme}://{host}{path}").as_str());
        let cookie = Cookie {
            size: std::mem::size_of::<sys::_cef_cookie_t>(),
            name: CefString::from(c.name.as_str()),
            value: CefString::from(c.value.as_str()),
            // empty: for the URL's host only
            domain: CefString::from(if c.domain.starts_with('.') { c.domain.as_str() } else { "" }),
            path: CefString::from(path),
            secure: c.secure.into(),
            httponly: c.http_only.into(),
            creation: base(c.created),
            last_access: base(c.last_access),
            has_expires: 1,
            expires: base(c.expires),
            same_site: match c.same_site {
                0 => CookieSameSite::NO_RESTRICTION,
                1 => CookieSameSite::LAX_MODE,
                2 => CookieSameSite::STRICT_MODE,
                _ => CookieSameSite::UNSPECIFIED,
            },
            ..Default::default()
        };
        if manager.set_cookie(Some(&url), Some(&cookie), None) == 1 {
            taken += 1;
        }
    }
    manager.flush_store(None);
    taken
}

/// A cookie a site set.
#[derive(Clone, Debug)]
pub struct SiteCookie {
    /// `.example.com` for the site and its subdomains, `example.com` for
    /// that host only.
    pub domain: String,
    pub name: String,
    pub value: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    /// Unix time, seconds; none: until the browser closes.
    pub expires: Option<i64>,
}

/// The cookies a request to `url` would carry, also those pages cannot read
/// (UI thread, CEF running). `done` is not called when there are none.
pub fn site_cookies(url: &str, done: impl FnOnce(Vec<SiteCookie>) + 'static) {
    let Some(manager) = cookie_manager_get_global_manager(None) else { return };
    let mut visitor = ReadCookies::new(Rc::default(), Rc::new(RefCell::new(Some(Box::new(done)))));
    manager.visit_url_cookies(Some(&url.into()), 1, Some(&mut visitor));
}

type Done = Box<dyn FnOnce(Vec<SiteCookie>)>;

wrap_cookie_visitor! {
    struct ReadCookies {
        found: Rc<RefCell<Vec<SiteCookie>>>,
        done: Rc<RefCell<Option<Done>>>,
    }

    impl CookieVisitor {
        fn visit(
            &self,
            cookie: Option<&Cookie>,
            count: ::std::os::raw::c_int,
            total: ::std::os::raw::c_int,
            _delete_cookie: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            if let Some(c) = cookie {
                self.found.borrow_mut().push(SiteCookie {
                    domain: c.domain.to_string(),
                    name: c.name.to_string(),
                    value: c.value.to_string(),
                    path: c.path.to_string(),
                    secure: c.secure != 0,
                    http_only: c.httponly != 0,
                    expires: (c.has_expires != 0).then_some((c.expires.val - BASE_OFFSET) / 1_000_000),
                });
            }
            if count + 1 >= total
                && let Some(done) = self.done.take()
            {
                done(self.found.take());
            }
            1
        }
    }
}
