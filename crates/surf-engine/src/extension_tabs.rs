//! Pages as tabs to extensions, with SplashOS's CEF
//! (engine/patches/splash/extension-*): which tab the user has in front,
//! which pages are no tabs (extension popups), toolbar clicks
//! (`action.onClicked`), and the browser's windows (the extension host: the
//! UI reports its windows and tabs, CEF asks it to open, close and focus
//! them, see `set_host_handler`).
//!
//! The functions are SplashOS additions to libcef, looked up at run time: a
//! stock CEF lacks them, and then nothing here does anything.

use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char, c_int};
use std::rc::Rc;
use std::sync::OnceLock;

type ById = unsafe extern "C" fn(c_int) -> c_int;
type Clicked = unsafe extern "C" fn(c_int, *const c_char) -> c_int;
type Listener = unsafe extern "C" fn(*const c_char);
type SetHandler = unsafe extern "C" fn(Option<Listener>);
type Post = unsafe extern "C" fn(*const c_char) -> c_int;
type Query = unsafe extern "C" fn(*const c_char) -> *mut c_char;
type Free = unsafe extern "C" fn(*mut c_char);

struct Api {
    set_active_tab: Option<ById>,
    hide_from_extensions: Option<ById>,
    action_clicked: Option<Clicked>,
    set_handler: Option<SetHandler>,
    post: Option<Post>,
    query: Option<Query>,
    free: Option<Free>,
}

fn api() -> &'static Api {
    static API: OnceLock<Api> = OnceLock::new();
    API.get_or_init(|| {
        fn find(name: &str) -> *mut libc::c_void {
            // (tests: as with a stock CEF)
            if cfg!(debug_assertions) && std::env::var_os("SURF_TEST_STOCK_CEF").is_some() {
                return std::ptr::null_mut();
            }
            let name = CString::new(name).expect("no NUL");
            // SAFETY: a lookup in the already loaded objects (libcef among
            // them); a missing symbol gives null.
            unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) }
        }
        macro_rules! sym {
            ($name:literal, $ty:ty) => {{
                let p = find($name);
                // SAFETY: SplashOS's libcef defines it with exactly this type.
                (!p.is_null()).then(|| unsafe { std::mem::transmute::<*mut libc::c_void, $ty>(p) })
            }};
        }
        Api {
            set_active_tab: sym!("cef_splash_set_active_tab", ById),
            hide_from_extensions: sym!("cef_splash_hide_from_extensions", ById),
            action_clicked: sym!("cef_splash_extension_action_clicked", Clicked),
            set_handler: sym!("cef_splash_set_handler", SetHandler),
            post: sym!("cef_splash_post", Post),
            query: sym!("cef_splash_query", Query),
            free: sym!("cef_splash_free", Free),
        }
    })
}

pub(crate) fn set_active_tab(browser_id: i32) -> bool {
    // SAFETY: called on the CEF UI thread (GTK's main thread); an unknown id
    // is refused.
    api().set_active_tab.is_some_and(|f| unsafe { f(browser_id) } == 1)
}

pub(crate) fn hide_from_extensions(browser_id: i32) -> bool {
    // SAFETY: as above
    api().hide_from_extensions.is_some_and(|f| unsafe { f(browser_id) } == 1)
}

pub(crate) fn action_clicked(browser_id: i32, extension_id: &str) -> bool {
    let Ok(id) = CString::new(extension_id) else { return false };
    // SAFETY: as above; the string lives for the call
    api().action_clicked.is_some_and(|f| unsafe { f(browser_id, id.as_ptr()) } == 1)
}

type HostHandler = Rc<dyn Fn(serde_json::Value)>;

thread_local! {
    static HOST: RefCell<Option<HostHandler>> = const { RefCell::new(None) };
}

unsafe extern "C" fn on_host_message(json: *const c_char) {
    if json.is_null() {
        return;
    }
    // SAFETY: CEF passes a NUL-terminated string valid for the call
    let text = unsafe { CStr::from_ptr(json) }.to_string_lossy();
    let Ok(message) = serde_json::from_str::<serde_json::Value>(&text) else { return };
    // the engine's own: a page's focused element, for the input method
    match message.get("type").and_then(|t| t.as_str()) {
        Some("text_input") => return crate::ime::on_text_input(&message),
        Some("cast_devices" | "cast_gone") => return crate::cast::on_message(&message),
        Some("webauthn" | "webauthn_gone") => return crate::webauthn::on_message(&message),
        Some("passkey_offer" | "passkey_offer_gone") => return crate::webauthn::on_offer(&message),
        Some("clipboard") => return crate::clipboard::on_message(&message),
        Some("overscroll") => return crate::touch::on_message(&message),
        Some("device_chooser" | "device_chooser_gone") => return crate::devices::on_message(&message),
        Some("dialog" | "dialog_gone") => return crate::page_dialogs::on_message(&message),
        Some("restart") => return crate::processes::on_restart(),
        Some("data_cleared") => return crate::clear::on_cleared(&message),
        _ => {}
    }
    // out of the borrow: the handler may post back
    let handler = HOST.with_borrow(Clone::clone);
    if let Some(handler) = handler {
        handler(message);
    }
}

/// A message as if CEF sent it: the end-to-end tests have no TV, security
/// key or Bluetooth device. Not in release builds.
#[cfg(debug_assertions)]
pub fn receive_host_message(json: &str) {
    if let Ok(message) = serde_json::from_str::<serde_json::Value>(json)
        && message["type"] == "test_input"
    {
        return crate::touch::test_input(&message);
    }
    if let Ok(json) = CString::new(json) {
        // SAFETY: a NUL-terminated string that lives for the call
        unsafe { on_host_message(json.as_ptr()) };
    }
}

/// Receives CEF's requests and events for the browser's windows (JSON
/// objects with a "type": create_tab, close_tab, activate_tab,
/// create_window, update_window, close_window, open_popup, action_changed;
/// those with a "request" wait for `post_host_message` with a "reply").
/// False with a stock CEF.
pub fn set_host_handler(handler: impl Fn(serde_json::Value) + 'static) -> bool {
    let Some(set) = api().set_handler else { return false };
    HOST.with_borrow_mut(|h| *h = Some(Rc::new(handler)));
    // SAFETY: on the CEF UI thread; the function stays valid
    unsafe { set(Some(on_host_message)) };
    crate::clipboard::start();
    crate::accessibility::start();
    true
}

/// Tells CEF about a window ("window", "window_closed") or answers a
/// request ("reply").
pub fn post_host_message(message: &serde_json::Value) -> bool {
    let Some(post) = api().post else { return false };
    let Ok(json) = CString::new(message.to_string()) else { return false };
    // SAFETY: on the CEF UI thread; the string lives for the call
    unsafe { post(json.as_ptr()) == 1 }
}

/// What renderer processes are told of the open pages' browsers from now on
/// (their creation info): a page of another site is often in a process that
/// starts later, and CEF would give it what the browser was created with.
/// Surf's CEF from 158.0.7.21; with another one such a page keeps to the old.
pub(crate) fn update_page_info(values: serde_json::Value, binaries: &[(&str, &[u8])]) {
    use base64::Engine;
    use cef::ImplBrowser;
    let browsers: Vec<i32> = crate::webview::all_browsers().iter().map(|b| b.identifier()).collect();
    if browsers.is_empty() {
        return;
    }
    let encode = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let binaries: serde_json::Map<String, serde_json::Value> =
        binaries.iter().map(|(k, b)| (k.to_string(), encode(b).into())).collect();
    post_host_message(&serde_json::json!({
        "type": "page_info", "browsers": browsers, "values": values, "binaries": binaries,
    }));
}

/// The host patterns extension `id` has now, with the ones the user gave it
/// while it ran. From Chromium's preferences: it writes them some seconds
/// after a change.
pub fn granted_hosts(id: &str) -> Vec<String> {
    let Some(shared) = crate::runtime::shared() else { return Vec::new() };
    let read = std::fs::read(shared.cache_dir.join("Default/Preferences"));
    let Some(prefs) = read.ok().and_then(|t| serde_json::from_slice::<serde_json::Value>(&t).ok()) else {
        return Vec::new();
    };
    let active = &prefs["extensions"]["settings"][id]["active_permissions"];
    ["explicit_host", "scriptable_host"]
        .iter()
        .flat_map(|k| active[*k].as_array().into_iter().flatten())
        .filter_map(|p| p.as_str().map(String::from))
        .collect()
}

/// Whether extensions can be started and stopped while the browser runs
/// ([`load_extension`], [`unload_extension`]). False with an older or stock
/// CEF: changes then wait for a restart.
pub fn can_load_extensions() -> bool {
    query_host(&serde_json::json!({"type": "extension_runtime"})).is_some_and(|v| v["load"] == true)
}

/// Starts the extension in `dir`, replacing an older version that runs. The
/// host handler gets "extension_loaded" ({path, extension | error}).
pub fn load_extension(dir: &std::path::Path) -> bool {
    post_host_message(&serde_json::json!({"type": "extension_load", "path": dir.to_string_lossy()}))
}

/// Stops extension `id`; `uninstall` also removes its settings and data.
pub fn unload_extension(id: &str, uninstall: bool) -> bool {
    post_host_message(&serde_json::json!({"type": "extension_unload", "extension": id, "uninstall": uninstall}))
}

/// Asks CEF ("action_state").
pub fn query_host(question: &serde_json::Value) -> Option<serde_json::Value> {
    let (query, free) = (api().query?, api().free?);
    let json = CString::new(question.to_string()).ok()?;
    // SAFETY: on the CEF UI thread; the answer is CEF's malloc'd string,
    // copied and then freed with its own function
    unsafe {
        let answer = query(json.as_ptr());
        if answer.is_null() {
            return None;
        }
        let text = CStr::from_ptr(answer).to_string_lossy().into_owned();
        free(answer);
        serde_json::from_str(&text).ok()
    }
}
