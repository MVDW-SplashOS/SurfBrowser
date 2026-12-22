//! Clearing what sites left behind: cookies and other stored data, and the
//! cache, of all sites or one, since some time or all of it. With SplashOS's
//! CEF ("clear_data", engine/patches/splash/extension-host); a stock one
//! cannot.

use std::cell::{Cell, RefCell};

use cef::*;
use serde_json::{Value, json};

use crate::WebView;
use crate::extension_tabs::{post_host_message, query_host};

#[derive(Clone, Debug, Default)]
pub struct ClearData {
    /// Only what is newer (Unix time); 0: all.
    pub since: i64,
    /// Cookies, storage, databases, licenses for protected video.
    pub cookies: bool,
    pub cache: bool,
    /// Only this site's: its registrable domain (`example.co.uk`), or the
    /// host of one that has none (`localhost`).
    pub site: Option<String>,
}

type Done = Box<dyn FnOnce(bool)>;

thread_local! {
    static WAITING: RefCell<Vec<(i64, Done)>> = const { RefCell::new(Vec::new()) };
    static NEXT: Cell<i64> = const { Cell::new(1) };
}

pub fn can_clear_data() -> bool {
    query_host(&json!({"type": "extension_runtime"})).is_some_and(|v| v["features"].as_i64() >= Some(3))
}

/// Clears `what` in the session of `view`, or the normal one. `done` gets
/// whether all of it went.
pub fn clear_data(view: Option<&WebView>, what: &ClearData, done: impl FnOnce(bool) + 'static) {
    let id = NEXT.replace(NEXT.get() + 1);
    let mut message = json!({
        "type": "clear_data", "id": id, "since": what.since as f64, "cookies": what.cookies, "cache": what.cache,
    });
    if let Some(site) = &what.site {
        message["site"] = json!(site);
    }
    if let Some(view) = view {
        match view.browser_id() {
            Some(id) => message["browser"] = json!(id),
            // never another session's
            None => return done(false),
        }
    }
    if what.cookies {
        // sign-ins of HTTP authentication; kept in memory, without a time
        let context = match view {
            Some(v) => v.cef_host().and_then(|h| h.request_context()),
            None => request_context_get_global_context(),
        };
        if let Some(context) = context {
            // (CEF calls back without looking whether there is anything)
            context.clear_http_auth_credentials(Some(&mut Cleared::new()));
        }
    }
    WAITING.with_borrow_mut(|w| w.push((id, Box::new(done))));
    if !post_host_message(&message) {
        finished(id, false);
    }
}

/// Forgets the certificate errors Chromium was told to ignore, and closes
/// the connections it made despite them.
pub(crate) fn forget_certificates(context: &cef::RequestContext) {
    context.clear_certificate_exceptions(None);
    // (this one CEF calls back without looking)
    context.close_all_connections(Some(&mut Cleared::new()));
}

wrap_completion_callback! {
    struct Cleared {}

    impl CompletionCallback {
        fn on_complete(&self) {}
    }
}

fn finished(id: i64, complete: bool) {
    let done = WAITING.with_borrow_mut(|w| w.iter().position(|(i, _)| *i == id).map(|i| w.remove(i).1));
    if let Some(done) = done {
        done(complete);
    }
}

/// "data_cleared"
pub(crate) fn on_cleared(message: &Value) {
    let (id, complete) = (message["id"].as_i64().unwrap_or(0), message["complete"] == true);
    log::info!("cleared data{}", if complete { "" } else { " (not all of it)" });
    // not inside CEF's callback
    gtk::glib::idle_add_local_once(move || finished(id, complete));
}
