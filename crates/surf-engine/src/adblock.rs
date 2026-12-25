//! CEF glue for content blocking (the filtering itself is surf-adblock).
//!
//! * Network: `RequestHandler::resource_request_handler` runs on Chromium's
//!   network thread for every request. Allowed requests get `None` (no
//!   per-request object); others get a handler that cancels, rewrites, or
//!   answers with a stub body.
//! * Cosmetic + scriptlets: `RenderProcessHandler::on_context_created` runs
//!   when a frame's script context is created, before the page's first
//!   script. Renderers get the cosmetic engine through each browser's
//!   creation info (`extra_info`), because the sandbox blocks file access.
//! * Updated lists ([`set_blocker`]) take effect at once: requests use the
//!   new engine, renderers get the new cosmetic data in a message, and those
//!   that start later in the creation info (`update_page_info`); each keeps
//!   the newest version.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use cef::*;
use surf_adblock::{Cosmetic, Decision};

const KEY_COSMETIC: &str = "surf.adblock.cosmetic";
const KEY_RESOURCES: &str = "surf.adblock.resources";
const KEY_VERSION: &str = "surf.adblock.version";
const UPDATE: &str = "surf-adblock-update";

static ENABLED: AtomicBool = AtomicBool::new(true);

/// Turn content blocking on or off (the user's setting). Requests follow at
/// once; cosmetic filtering for browsers created after the change.
pub fn set_content_blocking(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

fn blocker() -> Option<Arc<surf_adblock::Blocker>> {
    if !ENABLED.load(Ordering::Relaxed) {
        return None;
    }
    crate::runtime::shared()?.adblock.read().ok()?.clone()
}

fn version() -> u64 {
    crate::runtime::shared().map_or(0, |s| s.adblock_version.load(Ordering::SeqCst))
}

/// New filters (updated lists), for every page from now on, open ones too.
/// Call on the main thread.
pub fn set_blocker(blocker: surf_adblock::Blocker) {
    let Some(shared) = crate::runtime::shared() else { return };
    log::info!("adblock: new filters: {}", blocker.summary());
    let blocker = Arc::new(blocker);
    if let Ok(mut b) = shared.adblock.write() {
        *b = Some(blocker.clone());
    }
    let version = shared.adblock_version.fetch_add(1, Ordering::SeqCst) + 1;
    crate::extension_tabs::update_page_info(
        serde_json::json!({KEY_VERSION: version as i32}),
        &[(KEY_COSMETIC, blocker.cosmetic_blob()), (KEY_RESOURCES, blocker.resources_json())],
    );
    for browser in crate::webview::all_browsers() {
        let (Some(frame), Some(mut message)) = (browser.main_frame(), process_message_create(Some(&UPDATE.into())))
        else {
            continue;
        };
        if let Some(args) = message.argument_list() {
            args.set_int(0, version as i32);
            args.set_binary(1, binary_value_create(Some(blocker.cosmetic_blob())).as_mut());
            args.set_binary(2, binary_value_create(Some(blocker.resources_json())).as_mut());
        }
        frame.send_process_message(ProcessId::RENDERER, Some(&mut message));
    }
}

/// Creation info for a new browser: the renderer half of the blocker.
pub(crate) fn browser_extra_info() -> Option<DictionaryValue> {
    let blocker = blocker()?;
    let dict = dictionary_value_create()?;
    let mut cosmetic = binary_value_create(Some(blocker.cosmetic_blob()));
    let mut resources = binary_value_create(Some(blocker.resources_json()));
    dict.set_binary(Some(&KEY_COSMETIC.into()), cosmetic.as_mut());
    dict.set_binary(Some(&KEY_RESOURCES.into()), resources.as_mut());
    dict.set_int(Some(&KEY_VERSION.into()), version() as i32);
    Some(dict)
}

/// Chromium resource type -> adblock request type. `None` = not filtered.
fn request_type(rt: sys::cef_resource_type_t) -> Option<&'static str> {
    use sys::cef_resource_type_t as R;
    Some(match rt {
        // Top-level navigations are the user's choice.
        R::RT_MAIN_FRAME => return None,
        R::RT_SUB_FRAME => "sub_frame",
        R::RT_STYLESHEET => "stylesheet",
        R::RT_SCRIPT | R::RT_WORKER | R::RT_SHARED_WORKER | R::RT_SERVICE_WORKER => "script",
        R::RT_IMAGE | R::RT_FAVICON => "image",
        R::RT_FONT_RESOURCE => "font",
        R::RT_OBJECT | R::RT_PLUGIN_RESOURCE => "object",
        R::RT_MEDIA => "media",
        R::RT_XHR => "xmlhttprequest",
        R::RT_PING => "ping",
        R::RT_CSP_REPORT => "csp_report",
        _ => "other",
    })
}

/// Called on the network thread: content blocking and the paywall bypass
/// (paywall.rs) for one request; `None` when neither has anything to do.
pub(crate) fn request_handler(
    browser: Option<&Browser>,
    frame: Option<&Frame>,
    request: &Request,
    initiator: Option<&CefString>,
) -> Option<ResourceRequestHandler> {
    // the shields of the page this request belongs to
    let top = crate::shields::top_url(browser, request, initiator);
    let shields = crate::shields::site_shields(&top);
    let paywall = if shields.paywalls { crate::paywall::request(frame, request, initiator) } else { None };
    // a request the bypass cancels needs no filter check
    let action = match &paywall {
        Some(p) if p.change.cancel => None,
        _ if crate::shields::blocks_consent_request(request, &top) => Some(Action::Block),
        _ if shields.ads => decide(frame, request, initiator),
        _ => None,
    };
    if action.is_none() && paywall.is_none() {
        return None;
    }
    Some(BlockedRequest::new(action.map(Arc::new), paywall.map(Arc::new)))
}

fn decide(frame: Option<&Frame>, request: &Request, initiator: Option<&CefString>) -> Option<Action> {
    let blocker = blocker()?;
    let rtype = request_type(*request.resource_type().as_ref())?;
    let url = CefString::from(&request.url()).to_string();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    // First/third party is decided by the document that made the request.
    let mut source = initiator.map(|s| s.to_string()).unwrap_or_default();
    if source.is_empty() || source == "null" {
        source = frame.map(|f| CefString::from(&f.url()).to_string()).unwrap_or_default();
    }
    let method = CefString::from(&request.method()).to_string().to_ascii_lowercase();
    let action = match blocker.check(&url, &source, rtype, &method) {
        Decision::Allow => return None,
        Decision::Block => Action::Block,
        Decision::Rewrite(to) => Action::Rewrite(to),
        Decision::Respond { mime, body } => {
            Action::Respond(mime, Arc::new(body), allowed_origin(initiator.map(|s| s.to_string())))
        }
    };
    log::debug!("adblock {rtype} {url}: {action:?}");
    Some(action)
}

enum Action {
    Block,
    Rewrite(String),
    /// type, body, the origin that may read it
    Respond(String, Arc<Vec<u8>>, String),
}

impl std::fmt::Debug for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Action::Block => write!(f, "block"),
            Action::Rewrite(to) => write!(f, "rewrite to {to}"),
            Action::Respond(mime, body, _) => write!(f, "stub {mime} ({} bytes)", body.len()),
        }
    }
}

wrap_resource_request_handler! {
    struct BlockedRequest {
        action: Option<Arc<Action>>,
        paywall: Option<Arc<crate::paywall::Paywall>>,
    }

    impl ResourceRequestHandler {
        fn on_before_resource_load(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _callback: Option<&mut Callback>,
        ) -> ReturnValue {
            use sys::cef_return_value_t as RV;
            let Some(request) = request else { return ReturnValue::from(RV::RV_CONTINUE) };
            if let Some(p) = &self.paywall
                && crate::paywall::before_load(p, request)
            {
                return ReturnValue::from(RV::RV_CANCEL);
            }
            match self.action.as_deref() {
                Some(Action::Block) => return ReturnValue::from(RV::RV_CANCEL),
                Some(Action::Rewrite(to)) => request.set_url(Some(&to.as_str().into())),
                _ => {}
            }
            ReturnValue::from(RV::RV_CONTINUE)
        }

        fn resource_handler(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
        ) -> Option<ResourceHandler> {
            match self.action.as_deref() {
                Some(Action::Respond(mime, body, origin)) => {
                    Some(StubResponse::new(mime.clone(), body.clone(), origin.clone(), Arc::new(Mutex::new(0))))
                }
                _ => None,
            }
        }

        fn cookie_access_filter(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
        ) -> Option<CookieAccessFilter> {
            self.paywall.as_ref().filter(|p| p.change.no_cookies).map(|_| crate::paywall::NoCookies::new())
        }

        fn resource_response_filter(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            response: Option<&mut Response>,
        ) -> Option<ResponseFilter> {
            if self.paywall.as_ref().is_some_and(|p| p.no_inline_scripts) {
                crate::paywall::csp_filter(response)
            } else {
                None
            }
        }
    }
}

const ANY_ORIGIN: &str = "*";

/// Who may read a stub. The page that asked, by name: a request with cookies
/// (YouTube's to doubleclick.net) fails on `*`, and a stub that fails is what
/// pages look for to find a content blocker.
fn allowed_origin(initiator: Option<String>) -> String {
    initiator.filter(|o| !o.is_empty()).unwrap_or_else(|| ANY_ORIGIN.to_string())
}

/// An answer of our own.
pub(crate) fn respond(mime: &str, body: Arc<Vec<u8>>) -> ResourceHandler {
    StubResponse::new(mime.to_string(), body, ANY_ORIGIN.to_string(), Arc::new(Mutex::new(0)))
}

wrap_resource_handler! {
    struct StubResponse {
        mime: String,
        body: Arc<Vec<u8>>,
        origin: String,
        offset: Arc<Mutex<usize>>,
    }

    impl ResourceHandler {
        fn open(
            &self,
            _request: Option<&mut Request>,
            handle_request: Option<&mut ::std::os::raw::c_int>,
            _callback: Option<&mut Callback>,
        ) -> ::std::os::raw::c_int {
            if let Some(h) = handle_request {
                *h = 1;
            }
            1
        }

        fn response_headers(
            &self,
            response: Option<&mut Response>,
            response_length: Option<&mut i64>,
            _redirect_url: Option<&mut CefString>,
        ) {
            if let Some(response) = response {
                response.set_status(200);
                response.set_status_text(Some(&"OK".into()));
                response.set_mime_type(Some(&self.mime.as_str().into()));
                response.set_header_by_name(Some(&"Access-Control-Allow-Origin".into()), Some(&self.origin.as_str().into()), 1);
                if self.origin != ANY_ORIGIN {
                    response.set_header_by_name(Some(&"Access-Control-Allow-Credentials".into()), Some(&"true".into()), 1);
                }
            }
            if let Some(len) = response_length {
                *len = self.body.len() as i64;
            }
        }

        fn read(
            &self,
            data_out: *mut u8,
            bytes_to_read: ::std::os::raw::c_int,
            bytes_read: Option<&mut ::std::os::raw::c_int>,
            _callback: Option<&mut ResourceReadCallback>,
        ) -> ::std::os::raw::c_int {
            let mut offset = self.offset.lock().unwrap();
            let n = (self.body.len() - *offset).min(bytes_to_read.max(0) as usize);
            if n > 0 {
                // SAFETY: CEF provides `bytes_to_read` writable bytes at data_out.
                unsafe { std::ptr::copy_nonoverlapping(self.body[*offset..].as_ptr(), data_out, n) };
                *offset += n;
            }
            if let Some(read) = bytes_read {
                *read = n as _;
            }
            (n > 0) as _
        }
    }
}

// ---- renderer process ------------------------------------------------------

/// The newest cosmetic data this renderer got, and its version.
static COSMETIC: Mutex<Option<(i32, Arc<Cosmetic>)>> = Mutex::new(None);

fn cosmetic() -> Option<Arc<Cosmetic>> {
    COSMETIC.lock().ok()?.as_ref().map(|(_, c)| c.clone())
}

/// Takes `blob`/`resources` unless this renderer has these or newer.
fn take_cosmetic(version: i32, blob: impl FnOnce() -> Option<(Vec<u8>, Vec<u8>)>) {
    let Ok(mut current) = COSMETIC.lock() else { return };
    if current.as_ref().is_some_and(|(v, _)| *v >= version) {
        return;
    }
    let Some((blob, resources)) = blob() else { return };
    match Cosmetic::from_blobs(&blob, &resources) {
        Ok(c) => {
            log::debug!("renderer adblock: filters version {version}");
            *current = Some((version, Arc::new(c)))
        }
        Err(e) => log::error!("renderer adblock: {e}"),
    }
}

fn binary_arg(args: &ListValue, index: usize) -> Option<Vec<u8>> {
    let value = args.binary(index)?;
    let mut buf = vec![0u8; value.size()];
    value.data(Some(&mut buf), 0);
    Some(buf)
}

pub(crate) fn render_process_handler() -> RenderProcessHandler {
    SurfRenderProcessHandler::new()
}

fn binary(dict: &DictionaryValue, key: &str) -> Option<Vec<u8>> {
    let value = dict.binary(Some(&key.into()))?;
    let mut buf = vec![0u8; value.size()];
    value.data(Some(&mut buf), 0);
    Some(buf)
}

wrap_render_process_handler! {
    struct SurfRenderProcessHandler {}

    impl RenderProcessHandler {
        fn on_process_message_received(
            &self,
            browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _source_process: ProcessId,
            message: Option<&mut ProcessMessage>,
        ) -> ::std::os::raw::c_int {
            if let Some(message) = message.as_deref()
                && (crate::quiet::on_renderer_message(browser.as_deref(), message) || crate::paywall::on_renderer_message(message) || crate::shields::on_renderer_message(message) || crate::image_text::on_renderer_message(frame.as_deref(), message))
            {
                return 1;
            }
            if let Some(message) = message.as_deref().filter(|m| CefString::from(&m.name()).to_string() == UPDATE) {
                if let Some(args) = message.argument_list() {
                    take_cosmetic(args.int(0), || Some((binary_arg(&args, 1)?, binary_arg(&args, 2)?)));
                }
                return 1;
            }
            match (frame, message) {
                (Some(frame), Some(message)) => (crate::query::on_renderer_message(frame, message)
                    || crate::store::on_renderer_message(frame, message)) as _,
                _ => 0,
            }
        }

        fn on_browser_created(
            &self,
            browser: Option<&mut Browser>,
            extra_info: Option<&mut DictionaryValue>,
        ) {
            let Some(info) = extra_info else { return };
            crate::quiet::on_browser_created(browser.as_deref(), info);
            crate::notes::on_browser_created(browser.as_deref(), info);
            crate::paywall::on_browser_created(info);
            crate::shields::on_browser_created(info);
            let version = info.int(Some(&KEY_VERSION.into()));
            take_cosmetic(version, || Some((binary(info, KEY_COSMETIC)?, binary(info, KEY_RESOURCES)?)));
        }

        fn on_context_released(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            context: Option<&mut V8Context>,
        ) {
            crate::image_text::on_context_released(context);
            if let Some(frame) = frame {
                crate::media::on_context_released(frame);
                crate::pip::on_context_released(frame);
            }
        }

        fn on_context_created(
            &self,
            browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            context: Option<&mut V8Context>,
        ) {
            let (Some(frame), Some(context)) = (frame, context) else { return };
            crate::store::on_context_created(frame, context);
            crate::quiet::on_context_created(browser.as_deref(), context);
            crate::notes::on_context_created(browser.as_deref(), frame, context);
            crate::media::on_context_created(frame, context);
            crate::pip::on_context_created(frame, context);
            crate::print::on_context_created(frame, context);
            crate::logins::on_context_created(frame, context);
            crate::translate::on_context_created(frame, context);
            crate::image_text::on_context_created(frame, context);
            crate::video_area::on_context_created(frame, context);
            crate::shields::on_context_created(browser.as_deref(), frame, context);
            let top = crate::shields::renderer_top_url(browser.as_deref(), frame);
            let shields = crate::shields::renderer_shields(&top);
            if shields.paywalls {
                crate::paywall::on_context_created(browser.as_deref(), frame, context);
            }
            let Some(cosmetic) = cosmetic() else { return };
            let url = CefString::from(&frame.url()).to_string();
            if !(url.starts_with("http://") || url.starts_with("https://")) || !shields.ads {
                return;
            }
            let page = cosmetic.page(&url);
            if !page.script.is_empty() {
                eval(context, &page.script, "surf-scriptlets");
            }
            let Some(bootstrap) = eval(context, surf_adblock::BOOTSTRAP_JS, "surf-cosmetic") else {
                return;
            };
            let mut handler = GenericQuery::new(Arc::new(page.exceptions));
            let query = v8_value_create_function(Some(&"query".into()), Some(&mut handler));
            let selectors = eval(context, &page.selectors_json, "surf-selectors");
            let generic = v8_value_create_bool(page.generic as _);
            let procedural = eval(context, &page.procedural_json, "surf-procedural");
            bootstrap.execute_function(None, Some(&[query, selectors, generic, procedural]));
        }
    }
}

fn eval(context: &mut V8Context, code: &str, name: &str) -> Option<V8Value> {
    let (mut retval, mut exception) = (None, None);
    context.eval(Some(&code.into()), Some(&name.into()), 1, Some(&mut retval), Some(&mut exception));
    if let Some(e) = exception {
        log::warn!("{name}: {}", CefString::from(&e.message()));
    }
    retval
}

fn strings(value: Option<&V8Value>) -> Vec<String> {
    match value {
        Some(v) if v.is_array() == 1 => (0..v.array_length())
            .filter_map(|i| v.value_byindex(i))
            .map(|v| CefString::from(&v.string_value()).to_string())
            .collect(),
        _ => Vec::new(),
    }
}

// `query(classes, ids)` for cosmetic.js: generic hide selectors.
wrap_v8_handler! {
    struct GenericQuery {
        exceptions: Arc<HashSet<String>>,
    }

    impl V8Handler {
        fn execute(
            &self,
            _name: Option<&CefString>,
            _object: Option<&mut V8Value>,
            arguments: Option<&[Option<V8Value>]>,
            retval: Option<&mut Option<V8Value>>,
            _exception: Option<&mut CefString>,
        ) -> ::std::os::raw::c_int {
            let (Some(cosmetic), Some(args), Some(retval)) = (cosmetic(), arguments, retval) else {
                return 0;
            };
            let classes = strings(args.first().and_then(Option::as_ref));
            let ids = strings(args.get(1).and_then(Option::as_ref));
            let selectors = cosmetic.generic(&classes, &ids, &self.exceptions);
            let Some(array) = v8_value_create_array(selectors.len() as _) else { return 0 };
            for (i, sel) in selectors.iter().enumerate() {
                let mut s = v8_value_create_string(Some(&sel.as_str().into()));
                array.set_value_byindex(i as _, s.as_mut());
            }
            *retval = Some(array);
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_of_requests() {
        use sys::cef_resource_type_t as R;
        for (theirs, ours) in [
            (R::RT_MAIN_FRAME, None),
            (R::RT_SUB_FRAME, Some("sub_frame")),
            (R::RT_STYLESHEET, Some("stylesheet")),
            (R::RT_SCRIPT, Some("script")),
            (R::RT_SERVICE_WORKER, Some("script")),
            (R::RT_IMAGE, Some("image")),
            (R::RT_FAVICON, Some("image")),
            (R::RT_FONT_RESOURCE, Some("font")),
            (R::RT_OBJECT, Some("object")),
            (R::RT_MEDIA, Some("media")),
            (R::RT_XHR, Some("xmlhttprequest")),
            (R::RT_PING, Some("ping")),
            (R::RT_CSP_REPORT, Some("csp_report")),
            (R::RT_PREFETCH, Some("other")),
        ] {
            assert_eq!(request_type(theirs), ours);
        }
    }

    #[test]
    fn stubs_name_the_page_that_asked() {
        assert_eq!(allowed_origin(Some("https://www.youtube.com".into())), "https://www.youtube.com");
        // a sandboxed frame's origin is the word null, there as well
        assert_eq!(allowed_origin(Some("null".into())), "null");
        assert_eq!(allowed_origin(Some(String::new())), "*");
        assert_eq!(allowed_origin(None), "*");
    }

    #[test]
    fn actions_in_the_log() {
        assert_eq!(format!("{:?}", Action::Block), "block");
        assert_eq!(format!("{:?}", Action::Rewrite("https://a/".into())), "rewrite to https://a/");
        let stub = Action::Respond("text/javascript".into(), Arc::new(b"1;".to_vec()), "https://a".into());
        assert_eq!(format!("{stub:?}"), "stub text/javascript (2 bytes)");
    }
}
