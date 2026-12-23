//! CEF glue for the paywall bypass (the rules are surf-paywall: Bypass
//! Paywalls Clean's background script in Rust).
//!
//! * Requests (network thread, with content blocking in adblock.rs): paywall
//!   scripts are cancelled, headers set (Googlebot, a search engine's
//!   referer), cookies held back, Google AMP pages sent to the page itself,
//!   and pages whose inline scripts are the paywall get a
//!   `Content-Security-Policy` that stops them (a `<meta>` put in front of
//!   the page: CEF cannot change response headers).
//! * Cookies a site counts articles with are removed once its page loaded.
//! * BPC's page scripts (renderer, `on_context_created`): run when the page
//!   loaded, as BPC does, inside a function of their own. What they ask the
//!   extension for comes from here: a fetch the browser makes (no cookies, no
//!   CORS, only for pages BPC works on, never to local addresses), and a site
//!   joining a group of sites (then the page loads again with its rules).
//! * The state (on/off, BPC's updated rules, the sites that joined a group)
//!   goes to renderers in each browser's creation info and in a message when
//!   it changes; each renderer builds its own [`Rules`] from it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use cef::*;
use surf_paywall::{Change, Flex, Kind, Rules};

const KEY_STATE: &str = "surf.paywall.state";
const UPDATE: &str = "surf-paywall-update";
const FETCH: &str = "surf-paywall-fetch";
const FETCHED: &str = "surf-paywall-fetched";
const FLEX: &str = "surf-paywall-flex";
/// The most a fetch for a page script brings back.
const FETCH_LIMIT: usize = 16 << 20;

// ---- browser process -------------------------------------------------------

static ENABLED: AtomicBool = AtomicBool::new(true);
static VERSION: AtomicI32 = AtomicI32::new(1);
static RULES: RwLock<Option<Arc<Rules>>> = RwLock::new(None);

/// What renderers build their rules from.
#[derive(Default)]
struct State {
    /// BPC's sites_updated.json (`None`: the imported one).
    updated: Option<String>,
    flex: Vec<Flex>,
}

static STATE: Mutex<State> = Mutex::new(State { updated: None, flex: Vec::new() });

fn state_json(on: bool) -> String {
    let state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let flex: Vec<_> = state.flex.iter().map(|f| serde_json::json!([f.domain, f.group, f.nofix])).collect();
    serde_json::json!({"on": on, "updated": state.updated, "flex": flex}).to_string()
}

fn build() -> Arc<Rules> {
    let state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    Arc::new(Rules::new(state.updated.as_deref(), &state.flex))
}

/// The rules, when the bypass is on.
fn rules() -> Option<Arc<Rules>> {
    if !ENABLED.load(Ordering::Relaxed) {
        return None;
    }
    if let Some(r) = RULES.read().ok()?.clone() {
        return Some(r);
    }
    let built = build();
    let mut current = RULES.write().ok()?;
    Some(current.get_or_insert(built).clone())
}

/// The paywall bypass on or off (the user's setting). Requests follow at
/// once, page scripts from the next page on.
pub fn set_paywall_bypass(on: bool) {
    if ENABLED.swap(on, Ordering::Relaxed) != on {
        broadcast();
    }
}

/// BPC's updated rules (a sites_updated.json the browser fetched). Call on
/// the main thread.
pub fn set_paywall_updates(json: String) {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).updated = Some(json);
    rebuild();
}

/// Builds the rules again from [`STATE`] and tells every renderer.
fn rebuild() {
    let rules = build();
    log::info!("paywall: Bypass Paywalls Clean {} rules, {} sites", rules.version(), rules.len());
    if let Ok(mut r) = RULES.write() {
        *r = Some(rules);
    }
    broadcast();
}

fn broadcast() {
    let version = VERSION.fetch_add(1, Ordering::SeqCst) + 1;
    let state = state_json(ENABLED.load(Ordering::Relaxed));
    crate::extension_tabs::update_page_info(
        serde_json::json!({KEY_STATE: state, format!("{KEY_STATE}.version"): version}),
        &[],
    );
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

/// Adds the renderer's half to a new browser's creation info.
pub(crate) fn add_extra_info(info: &mut Option<DictionaryValue>) {
    if info.is_none() {
        *info = dictionary_value_create();
    }
    let Some(dict) = info else { return };
    let state = state_json(ENABLED.load(Ordering::Relaxed));
    dict.set_string(Some(&KEY_STATE.into()), Some(&state.as_str().into()));
    dict.set_int(Some(&format!("{KEY_STATE}.version").as_str().into()), VERSION.load(Ordering::SeqCst));
}

/// Chromium resource type -> BPC's request type.
fn kind(rt: sys::cef_resource_type_t) -> Kind {
    use sys::cef_resource_type_t as R;
    match rt {
        R::RT_MAIN_FRAME => Kind::MainFrame,
        R::RT_SUB_FRAME => Kind::SubFrame,
        R::RT_SCRIPT | R::RT_WORKER | R::RT_SHARED_WORKER | R::RT_SERVICE_WORKER => Kind::Script,
        R::RT_XHR => Kind::Xhr,
        R::RT_STYLESHEET => Kind::Stylesheet,
        R::RT_IMAGE | R::RT_FAVICON => Kind::Image,
        R::RT_FONT_RESOURCE => Kind::Font,
        _ => Kind::Other,
    }
}

/// What the bypass does to one request.
#[derive(Debug, Default)]
pub(crate) struct Paywall {
    pub change: Change,
    /// Load this address instead (AMP).
    pub redirect: Option<String>,
    /// Put a CSP in front of the page: no inline scripts.
    pub no_inline_scripts: bool,
}

/// Network thread: the bypass's part in a request, if it has one.
pub(crate) fn request(frame: Option<&Frame>, request: &Request, initiator: Option<&CefString>) -> Option<Paywall> {
    let rules = rules()?;
    let url = CefString::from(&request.url()).to_string();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    let kind = kind(*request.resource_type().as_ref());
    let mut referer = initiator.map(|s| s.to_string()).unwrap_or_default();
    if referer.is_empty() || referer == "null" {
        referer = CefString::from(&request.referrer_url()).to_string();
    }
    if (referer.is_empty() || referer == "null") && kind != Kind::MainFrame {
        referer = frame.map(|f| CefString::from(&f.url()).to_string()).unwrap_or_default();
    }
    let mut p = Paywall { change: rules.request(&url, &referer, kind), ..Default::default() };
    if kind == Kind::MainFrame {
        p.redirect = surf_paywall::amp_redirect(&url);
    }
    if matches!(kind, Kind::MainFrame | Kind::SubFrame) {
        p.no_inline_scripts = rules.blocks_inline_scripts(&url);
    }
    if p.change.is_empty() && p.redirect.is_none() && !p.no_inline_scripts {
        return None;
    }
    log::debug!("paywall {kind:?} {url}: {p:?}");
    Some(p)
}

/// Network thread: applies [`Paywall`] before the request goes out. True
/// when it is cancelled.
pub(crate) fn before_load(p: &Paywall, request: &mut Request) -> bool {
    if p.change.cancel {
        return true;
    }
    if let Some(to) = &p.redirect {
        request.set_url(Some(&to.as_str().into()));
    }
    for (name, value) in &p.change.headers {
        request.set_header_by_name(Some(&name.as_str().into()), Some(&value.as_str().into()), 1);
    }
    if let Some(referer) = &p.change.referer {
        request.set_referrer(Some(&referer.as_str().into()), ReferrerPolicy::NEVER_CLEAR_REFERRER);
    }
    false
}

wrap_cookie_access_filter! {
    pub(crate) struct NoCookies {}

    impl CookieAccessFilter {
        fn can_send_cookie(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            _cookie: Option<&Cookie>,
        ) -> ::std::os::raw::c_int {
            0
        }

        fn can_save_cookie(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            _response: Option<&mut Response>,
            _cookie: Option<&Cookie>,
        ) -> ::std::os::raw::c_int {
            1
        }
    }
}

/// The page's first bytes: a policy that allows scripts from anywhere but
/// not inline ones (BPC's `script-src *` header). A `<meta>` before
/// `<html>` goes into the page's head.
const CSP_META: &[u8] = b"<meta http-equiv=\"Content-Security-Policy\" content=\"script-src * blob: data:\">";

/// A response filter that puts [`CSP_META`] in front of an HTML page.
pub(crate) fn csp_filter(response: Option<&mut Response>) -> Option<ResponseFilter> {
    let mime = response.map(|r| CefString::from(&r.mime_type()).to_string()).unwrap_or_default();
    (mime == "text/html").then(|| CspFilter::new(Arc::new(Mutex::new(0))))
}

wrap_response_filter! {
    struct CspFilter {
        // how much of CSP_META went out
        sent: Arc<Mutex<usize>>,
    }

    impl ResponseFilter {
        fn init_filter(&self) -> ::std::os::raw::c_int {
            1
        }

        fn filter(
            &self,
            data_in: Option<&mut Vec<u8>>,
            data_in_read: Option<&mut usize>,
            data_out: Option<&mut Vec<u8>>,
            data_out_written: Option<&mut usize>,
        ) -> ResponseFilterStatus {
            use sys::cef_response_filter_status_t as S;
            let mut sent = self.sent.lock().unwrap_or_else(|e| e.into_inner());
            let (Some(out), Some(written)) = (data_out, data_out_written) else {
                return ResponseFilterStatus::from(S::RESPONSE_FILTER_ERROR);
            };
            let mut n = 0;
            // the policy first
            if *sent < CSP_META.len() {
                let k = (CSP_META.len() - *sent).min(out.len());
                out[..k].copy_from_slice(&CSP_META[*sent..*sent + k]);
                *sent += k;
                n = k;
            }
            let mut read = 0;
            if let Some(input) = data_in.as_deref()
                && *sent >= CSP_META.len()
            {
                read = input.len().min(out.len() - n);
                out[n..n + read].copy_from_slice(&input[..read]);
                n += read;
            }
            if let Some(r) = data_in_read {
                *r = read;
            }
            *written = n;
            // called with no input at the end: done once the policy is out
            if data_in.is_none() && *sent >= CSP_META.len() {
                ResponseFilterStatus::from(S::RESPONSE_FILTER_DONE)
            } else {
                ResponseFilterStatus::from(S::RESPONSE_FILTER_NEED_MORE_DATA)
            }
        }
    }
}

/// UI thread: a page finished loading in a main frame: the cookies the site
/// counts with go (BPC's `remove_cookies_fn`, consent cookies stay).
pub(crate) fn on_load_end(browser: &Browser, frame: &Frame) {
    let Some(rules) = rules() else { return };
    let url = CefString::from(&frame.url()).to_string();
    if !crate::shields::site_shields(&url).paywalls {
        return;
    }
    let Some(rule) = rules.cookies_to_remove(&url) else { return };
    let Some(context) = browser.host().and_then(|h| h.request_context()) else { return };
    let Some(manager) = context.cookie_manager(None) else { return };
    let mut visitor = RemoveCookies::new(Arc::new(rule));
    manager.visit_all_cookies(Some(&mut visitor));
}

wrap_cookie_visitor! {
    struct RemoveCookies {
        rule: Arc<surf_paywall::CookieRule>,
    }

    impl CookieVisitor {
        fn visit(
            &self,
            cookie: Option<&Cookie>,
            _count: ::std::os::raw::c_int,
            _total: ::std::os::raw::c_int,
            delete_cookie: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            if let (Some(cookie), Some(delete)) = (cookie, delete_cookie)
                && self.rule.removes(&cookie.domain.to_string(), &cookie.name.to_string())
            {
                *delete = 1;
            }
            1
        }
    }
}

/// An address a page script may have the browser fetch: http(s) on the
/// internet, not this machine or the local network.
fn fetchable(url: &str) -> bool {
    let Some(host) = surf_paywall::host(url) else { return false };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => {
                !(v4.is_private()
                    || v4.is_loopback()
                    || v4.is_link_local()
                    || v4.is_unspecified()
                    || v4.is_broadcast()
                    || v4.octets()[0] == 100 && (64..128).contains(&v4.octets()[1]))
            }
            std::net::IpAddr::V6(v6) => {
                !(v6.is_loopback()
                    || v6.is_unspecified()
                    || (v6.segments()[0] & 0xfe00) == 0xfc00
                    || (v6.segments()[0] & 0xffc0) == 0xfe80)
            }
        };
    }
    host.contains('.')
        && !["localhost", "local", "lan", "home", "internal", "home.arpa", "intranet", "corp"]
            .iter()
            .any(|t| host == *t || host.ends_with(&format!(".{t}")))
}

/// Browser process: a message from a page script. True when it was one.
pub(crate) fn on_browser_message(
    browser: Option<&Browser>,
    frame: Option<&mut Frame>,
    message: &ProcessMessage,
) -> bool {
    let name = CefString::from(&message.name()).to_string();
    if name != FETCH && name != FLEX {
        return false;
    }
    let (Some(args), Some(frame), Some(browser), Some(rules)) = (message.argument_list(), frame, browser, rules())
    else {
        return true;
    };
    let page = CefString::from(&frame.url()).to_string();
    let s = |i| CefString::from(&args.string(i)).to_string();
    if name == FETCH {
        let (id, url) = (args.int(0), s(1));
        if !rules.enabled(&page) && !rules.enabled(&main_url(browser)) || !fetchable(&url) {
            log::warn!("paywall: fetch of {url} from {page} refused");
            reply(frame, id, false, "");
            return true;
        }
        fetch(browser, frame.clone(), id, &url, &s(2), &s(3), &s(4));
    } else {
        let flex = Flex { domain: s(0).to_ascii_lowercase(), group: s(1), nofix: args.int(2) != 0 };
        let host = surf_paywall::host(&page).unwrap_or_default();
        // a page speaks for its own site only
        if frame.is_main() != 1 || !(host == flex.domain || host.ends_with(&format!(".{}", flex.domain))) {
            return true;
        }
        let joined = {
            let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
            if state.flex.iter().any(|f| f.domain == flex.domain) {
                return true;
            }
            state.flex.push(flex.clone());
            drop(state);
            let mut test = Rules::new(None, &[]);
            test.add_flex(&flex)
        };
        rebuild();
        if joined {
            log::info!("paywall: {} is a site of {}: reloading with its rules", flex.domain, flex.group);
            browser.reload_ignore_cache();
        }
    }
    true
}

fn main_url(browser: &Browser) -> String {
    browser.main_frame().map(|f| CefString::from(&f.url()).to_string()).unwrap_or_default()
}

fn reply(frame: &Frame, id: i32, ok: bool, text: &str) {
    let Some(mut message) = process_message_create(Some(&FETCHED.into())) else { return };
    if let Some(args) = message.argument_list() {
        args.set_int(0, id);
        args.set_bool(1, ok as _);
        args.set_string(2, Some(&text.into()));
    }
    frame.send_process_message(ProcessId::RENDERER, Some(&mut message));
}

/// A fetch for a page script, in the page's own session (Tor windows go
/// through Tor), without cookies.
fn fetch(browser: &Browser, frame: Frame, id: i32, url: &str, method: &str, headers: &str, body: &str) {
    let Some(mut request) = request_create() else { return reply(&frame, id, false, "") };
    request.set_url(Some(&url.into()));
    let method = if method.eq_ignore_ascii_case("POST") { "POST" } else { "GET" };
    request.set_method(Some(&method.into()));
    if let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(headers) {
        for (k, v) in map {
            if let Some(v) = v.as_str()
                && !k.eq_ignore_ascii_case("cookie")
            {
                request.set_header_by_name(Some(&k.as_str().into()), Some(&v.into()), 1);
            }
        }
    }
    if method == "POST"
        && !body.is_empty()
        && let (Some(mut data), Some(mut element)) = (post_data_create(), post_data_element_create())
    {
        element.set_to_bytes(body.len(), body.as_ptr());
        data.add_element(Some(&mut element));
        request.set_post_data(Some(&mut data));
    }
    let mut context = browser.host().and_then(|h| h.request_context());
    let mut client = FetchClient::new(frame, id, Arc::new(Mutex::new(Vec::new())));
    if urlrequest_create(Some(&mut request), Some(&mut client), context.as_mut()).is_none() {
        log::warn!("paywall: cannot fetch {url}");
    }
}

/// Text in the response's character set (UTF-8 unless it says Latin-1).
fn decode(bytes: &[u8], charset: &str) -> String {
    let charset = charset.to_ascii_lowercase();
    if ["iso-8859-1", "latin1", "windows-1252", "us-ascii"].contains(&charset.as_str()) {
        bytes.iter().map(|&b| b as char).collect()
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

wrap_urlrequest_client! {
    struct FetchClient {
        frame: Frame,
        id: i32,
        data: Arc<Mutex<Vec<u8>>>,
    }

    impl UrlrequestClient {
        fn on_download_data(&self, _request: Option<&mut Urlrequest>, data: *const u8, data_length: usize) {
            let mut buf = self.data.lock().unwrap_or_else(|e| e.into_inner());
            if !data.is_null() && buf.len() + data_length <= FETCH_LIMIT {
                // SAFETY: CEF passes data_length readable bytes at data.
                buf.extend_from_slice(unsafe { std::slice::from_raw_parts(data, data_length) });
            }
        }

        fn on_request_complete(&self, request: Option<&mut Urlrequest>) {
            let Some(request) = request else { return reply(&self.frame, self.id, false, "") };
            let response = request.response();
            let status = response.as_ref().map_or(0, |r| r.status());
            let ok = request.request_status() == UrlrequestStatus::SUCCESS && (200..300).contains(&status);
            let charset = response.map(|r| CefString::from(&r.charset()).to_string()).unwrap_or_default();
            let text = if ok { decode(&self.data.lock().unwrap_or_else(|e| e.into_inner()), &charset) } else { String::new() };
            reply(&self.frame, self.id, ok, &text);
        }
    }
}

// ---- renderer process ------------------------------------------------------

thread_local! {
    /// The newest state this renderer got: (version, state JSON).
    static R_STATE: RefCell<(i32, Option<String>)> = const { RefCell::new((0, None)) };
    /// Rules built from R_STATE (and its version).
    static R_RULES: RefCell<Option<(i32, Arc<Rules>)>> = const { RefCell::new(None) };
    static NEXT: Cell<i32> = const { Cell::new(1) };
    /// Fetches waiting for the browser: their context and callback.
    static PENDING: RefCell<HashMap<i32, (V8Context, V8Value)>> = RefCell::new(HashMap::new());
}

fn take_state(version: i32, state: String) {
    R_STATE.with_borrow_mut(|s| {
        if s.0 < version {
            *s = (version, Some(state));
        }
    });
}

/// The renderer's rules, when the bypass is on.
fn renderer_rules() -> Option<Arc<Rules>> {
    let (version, state) = R_STATE.with_borrow(|s| s.clone());
    let state: serde_json::Value = serde_json::from_str(state.as_deref()?).ok()?;
    if state["on"] != serde_json::Value::Bool(true) {
        return None;
    }
    if let Some((v, r)) = R_RULES.with_borrow(|r| r.clone())
        && v == version
    {
        return Some(r);
    }
    let flex: Vec<Flex> = state["flex"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|f| Flex {
            domain: f[0].as_str().unwrap_or_default().into(),
            group: f[1].as_str().unwrap_or_default().into(),
            nofix: f[2].as_bool().unwrap_or(false),
        })
        .collect();
    let rules = Arc::new(Rules::new(state["updated"].as_str(), &flex));
    R_RULES.with_borrow_mut(|r| *r = Some((version, rules.clone())));
    Some(rules)
}

/// Renderer: a new browser's creation info.
pub(crate) fn on_browser_created(info: &DictionaryValue) {
    let state = CefString::from(&info.string(Some(&KEY_STATE.into()))).to_string();
    if !state.is_empty() {
        take_state(info.int(Some(&format!("{KEY_STATE}.version").as_str().into())), state);
    }
}

/// Renderer: the browser's messages. True when it was one.
pub(crate) fn on_renderer_message(message: &ProcessMessage) -> bool {
    let name = CefString::from(&message.name()).to_string();
    let Some(args) = message.argument_list() else { return false };
    if name == UPDATE {
        take_state(args.int(0), CefString::from(&args.string(1)).to_string());
        return true;
    }
    if name != FETCHED {
        return false;
    }
    let id = args.int(0);
    let Some((context, callback)) = PENDING.with_borrow_mut(|p| p.remove(&id)) else { return true };
    if context.is_valid() == 1 && context.enter() == 1 {
        let ok = v8_value_create_bool(args.bool(1));
        let text = CefString::from(&args.string(2)).to_string();
        let text = v8_value_create_string(Some(&text.as_str().into()));
        callback.execute_function(None, Some(&[ok, text]));
        context.exit();
    }
    true
}

/// Renderer: a frame's script context, before the page's scripts: BPC's
/// page scripts for it.
pub(crate) fn on_context_created(browser: Option<&Browser>, frame: &mut Frame, context: &mut V8Context) {
    let url = CefString::from(&frame.url()).to_string();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return;
    }
    let Some(rules) = renderer_rules() else { return };
    let main = frame.is_main() == 1;
    let page = if main {
        rules.page(&url)
    } else {
        // other frames get the scripts only when the site says so
        let top = browser.map(main_url).unwrap_or_default();
        let page = rules.page(&top);
        if !page.all_frames {
            return;
        }
        page
    };
    let (at_load, early) = surf_paywall::page_scripts(&page, rules.version());
    for code in [early, at_load].into_iter().flatten() {
        run(frame, context, &code);
    }
}

fn run(frame: &Frame, context: &mut V8Context, code: &str) {
    let (mut function, mut exception) = (None, None);
    context.eval(Some(&code.into()), Some(&"surf-paywall".into()), 1, Some(&mut function), Some(&mut exception));
    if let Some(e) = exception {
        log::warn!("paywall: {}", CefString::from(&e.message()));
        return;
    }
    let mut fetch = NativeFetch::new(frame.clone());
    let mut flex = NativeFlex::new(frame.clone());
    let fetch = v8_value_create_function(Some(&"fetch".into()), Some(&mut fetch));
    let flex = v8_value_create_function(Some(&"flex".into()), Some(&mut flex));
    if let Some(f) = function {
        f.execute_function(None, Some(&[fetch, flex]));
    }
}

fn arg_string(args: &[Option<V8Value>], i: usize) -> String {
    args.get(i).and_then(Option::as_ref).map(|v| CefString::from(&v.string_value()).to_string()).unwrap_or_default()
}

// fetch(url, method, headers_json, body, done(ok, text))
wrap_v8_handler! {
    struct NativeFetch {
        frame: Frame,
    }

    impl V8Handler {
        fn execute(
            &self,
            _name: Option<&CefString>,
            _object: Option<&mut V8Value>,
            arguments: Option<&[Option<V8Value>]>,
            _retval: Option<&mut Option<V8Value>>,
            _exception: Option<&mut CefString>,
        ) -> ::std::os::raw::c_int {
            let Some(args) = arguments else { return 0 };
            let (Some(callback), Some(context)) = (args.get(4).and_then(Option::clone), v8_context_get_current_context())
            else {
                return 0;
            };
            let id = NEXT.get();
            NEXT.set(id.wrapping_add(1).max(1));
            PENDING.with_borrow_mut(|p| {
                if p.len() > 64 {
                    p.clear();
                }
                p.insert(id, (context, callback));
            });
            let Some(mut message) = process_message_create(Some(&FETCH.into())) else { return 0 };
            if let Some(out) = message.argument_list() {
                out.set_int(0, id);
                for i in 0..4 {
                    out.set_string(i + 1, Some(&arg_string(args, i).as_str().into()));
                }
            }
            self.frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
            1
        }
    }
}

// flex(domain, group, nofix)
wrap_v8_handler! {
    struct NativeFlex {
        frame: Frame,
    }

    impl V8Handler {
        fn execute(
            &self,
            _name: Option<&CefString>,
            _object: Option<&mut V8Value>,
            arguments: Option<&[Option<V8Value>]>,
            _retval: Option<&mut Option<V8Value>>,
            _exception: Option<&mut CefString>,
        ) -> ::std::os::raw::c_int {
            let Some(args) = arguments else { return 0 };
            let Some(mut message) = process_message_create(Some(&FLEX.into())) else { return 0 };
            if let Some(out) = message.argument_list() {
                out.set_string(0, Some(&arg_string(args, 0).as_str().into()));
                out.set_string(1, Some(&arg_string(args, 1).as_str().into()));
                out.set_int(2, args.get(2).and_then(Option::as_ref).map_or(0, |v| v.int_value()));
            }
            self.frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
            1
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn fetchable() {
        assert!(super::fetchable("https://archive.is/x"));
        assert!(!super::fetchable("http://localhost:8080/"));
        assert!(!super::fetchable("http://192.168.1.1/"));
        assert!(!super::fetchable("http://[::1]/"));
        assert!(!super::fetchable("http://router.lan/"));
        assert!(!super::fetchable("file:///etc/passwd"));
    }

    #[test]
    fn addresses_of_the_local_network() {
        for url in ["http://169.254.1.1/", "http://0.0.0.0/", "http://255.255.255.255/", "http://100.64.0.1/"] {
            assert!(!super::fetchable(url), "{url}");
        }
        for url in ["http://[::]/", "http://[fd00::1]/", "http://[fe80::1]/", "http://10.0.0.1/", "http://intranet/"] {
            assert!(!super::fetchable(url), "{url}");
        }
        assert!(super::fetchable("https://100.1.1.1/") && super::fetchable("https://[2001:db8::1]/"));
    }

    #[test]
    fn character_sets() {
        assert_eq!(super::decode(b"caf\xe9", "ISO-8859-1"), "caf\u{e9}");
        assert_eq!(super::decode("caf\u{e9}".as_bytes(), "utf-8"), "caf\u{e9}");
    }
}
