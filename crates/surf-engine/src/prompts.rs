//! What pages ask of the user: JavaScript dialogs (`alert`, `confirm`,
//! `prompt`, and "leave site?" before unloading) and permissions (camera,
//! microphone, location, notifications...). The handler set with
//! [`set_prompts`] shows them and answers. Without one, CEF's windowless
//! pages get no dialogs and every permission is refused.
//!
//! Chromium remembers the answers to permission prompts itself (Allow and
//! Block, per site, in the profile); camera and microphone requests
//! ([`PermissionRequest::is_media`]) come through CEF's media access query,
//! which remembers nothing: the handler decides whether to ask again.
//!
//! Runs on the CEF UI thread (= the GTK main thread).

use std::cell::{Cell, RefCell};

use cef::*;
use gtk::glib;
use gtk::prelude::ObjectExt;

use crate::webview::WebView;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsDialogKind {
    Alert,
    Confirm,
    Prompt,
    /// "Leave site?" (`reload`: "Reload site?").
    BeforeUnload {
        reload: bool,
    },
}

/// A JavaScript dialog: answer it once.
pub struct JsDialog {
    pub kind: JsDialogKind,
    /// The page that asks (empty for before-unload).
    pub origin: String,
    pub message: String,
    /// The text a prompt starts with.
    pub default_text: String,
    view: glib::WeakRef<WebView>,
    callback: JsdialogCallback,
}

impl JsDialog {
    /// OK (or Leave), with a prompt's text.
    pub fn accept(self, text: Option<&str>) {
        self.callback.cont(1, text.map(CefString::from).as_ref());
    }

    /// Cancel (or Stay).
    pub fn cancel(self) {
        self.callback.cont(0, None);
        if let (JsDialogKind::BeforeUnload { .. }, Some(view)) = (self.kind, self.view.upgrade()) {
            view.close_refused();
        }
    }
}

/// What a page may ask for. Camera, microphone and screen sharing come as
/// media requests, the rest as permission prompts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Permission {
    Camera,
    Microphone,
    ScreenVideo,
    ScreenAudio,
    Location,
    Notifications,
    Clipboard,
    Midi,
    StorageAccess,
    WindowManagement,
    LocalFonts,
    IdleDetection,
    ProtectedMedia,
    PointerLock,
    KeyboardLock,
    MultipleDownloads,
    VirtualReality,
    AugmentedReality,
    HandTracking,
    CameraPanTiltZoom,
    FileSystem,
    ProtocolHandler,
    LocalNetwork,
    Other,
}

impl Permission {
    /// A stable name, for remembering answers.
    pub fn key(self) -> &'static str {
        match self {
            Self::Camera => "camera",
            Self::Microphone => "microphone",
            Self::ScreenVideo => "screen",
            Self::ScreenAudio => "screen-audio",
            Self::Location => "location",
            Self::Notifications => "notifications",
            Self::Clipboard => "clipboard",
            Self::Midi => "midi",
            Self::StorageAccess => "storage-access",
            Self::WindowManagement => "window-management",
            Self::LocalFonts => "local-fonts",
            Self::IdleDetection => "idle-detection",
            Self::ProtectedMedia => "protected-media",
            Self::PointerLock => "pointer-lock",
            Self::KeyboardLock => "keyboard-lock",
            Self::MultipleDownloads => "multiple-downloads",
            Self::VirtualReality => "vr",
            Self::AugmentedReality => "ar",
            Self::HandTracking => "hand-tracking",
            Self::CameraPanTiltZoom => "camera-ptz",
            Self::FileSystem => "file-system",
            Self::ProtocolHandler => "protocol-handler",
            Self::LocalNetwork => "local-network",
            Self::Other => "other",
        }
    }
}

// cef_media_access_permission_types_t
const MEDIA_MIC: u32 = 1 << 0;
const MEDIA_CAMERA: u32 = 1 << 1;
const MEDIA_SCREEN_AUDIO: u32 = 1 << 2;
const MEDIA_SCREEN_VIDEO: u32 = 1 << 3;

fn media_permissions(bits: u32) -> Vec<Permission> {
    [
        (MEDIA_CAMERA, Permission::Camera),
        (MEDIA_MIC, Permission::Microphone),
        (MEDIA_SCREEN_VIDEO, Permission::ScreenVideo),
        (MEDIA_SCREEN_AUDIO, Permission::ScreenAudio),
    ]
    .into_iter()
    .filter(|(b, _)| bits & b != 0)
    .map(|(_, p)| p)
    .collect()
}

fn media_bit(p: Permission) -> u32 {
    match p {
        Permission::Camera => MEDIA_CAMERA,
        Permission::Microphone => MEDIA_MIC,
        Permission::ScreenVideo => MEDIA_SCREEN_VIDEO,
        Permission::ScreenAudio => MEDIA_SCREEN_AUDIO,
        _ => 0,
    }
}

/// cef_permission_request_types_t, bit by bit.
fn prompt_permissions(bits: u32) -> Vec<Permission> {
    use Permission::*;
    let map: &[(u32, Permission)] = &[
        (1 << 0, AugmentedReality),
        (1 << 1, CameraPanTiltZoom),
        (1 << 2, Camera),
        (1 << 3, Other), // captured surface control
        (1 << 4, Clipboard),
        (1 << 5, StorageAccess),
        (1 << 6, Other), // disk quota
        (1 << 7, LocalFonts),
        (1 << 8, Location),
        (1 << 9, HandTracking),
        (1 << 10, Other), // identity provider
        (1 << 11, IdleDetection),
        (1 << 12, Microphone),
        (1 << 13, Midi),
        (1 << 14, MultipleDownloads),
        (1 << 15, Notifications),
        (1 << 16, KeyboardLock),
        (1 << 17, PointerLock),
        (1 << 18, ProtectedMedia),
        (1 << 19, ProtocolHandler),
        (1 << 20, StorageAccess),
        (1 << 21, VirtualReality),
        (1 << 22, Other), // web app installation
        (1 << 23, WindowManagement),
        (1 << 24, FileSystem),
        (1 << 25, LocalNetwork),
        (1 << 26, LocalNetwork),
        (1 << 27, LocalNetwork),
    ];
    let mut out: Vec<Permission> = Vec::new();
    for (b, p) in map {
        if bits & b != 0 && !out.contains(p) {
            out.push(*p);
        }
    }
    if out.is_empty() {
        out.push(Other);
    }
    out
}

enum Responder {
    Prompt(PermissionPromptCallback),
    Media(MediaAccessCallback),
}

/// A page asking for permissions: answer it once (or it is dismissed when
/// dropped unanswered).
pub struct PermissionRequest {
    /// The same in [`PromptEvent::PermissionDismissed`].
    pub id: u64,
    /// The asking site, `https://example.com`.
    pub origin: String,
    pub permissions: Vec<Permission>,
    responder: Option<Responder>,
}

impl PermissionRequest {
    /// Camera, microphone or screen: CEF remembers no answer.
    pub fn is_media(&self) -> bool {
        matches!(self.responder, Some(Responder::Media(_)))
    }

    /// Allows `allowed` of the permissions (a media request can get some
    /// of them; a prompt is all or nothing: any refused is a Block).
    pub fn answer(mut self, allowed: &[Permission]) {
        match self.responder.take() {
            Some(Responder::Prompt(c)) => {
                let all = self.permissions.iter().all(|p| allowed.contains(p));
                c.cont(if all { PermissionRequestResult::ACCEPT } else { PermissionRequestResult::DENY });
            }
            Some(Responder::Media(c)) => {
                let bits = allowed.iter().map(|p| media_bit(*p)).fold(0, |a, b| a | b);
                c.cont(bits);
            }
            None => {}
        }
    }

    pub fn allow(self) {
        let all = self.permissions.clone();
        self.answer(&all);
    }

    pub fn block(self) {
        self.answer(&[]);
    }

    /// Not now: the page may ask again.
    pub fn dismiss(mut self) {
        Self::dismiss_responder(self.responder.take());
    }

    /// Chromium took the prompt back: drops it without an answer.
    pub fn forget(mut self) {
        self.responder.take();
    }

    fn dismiss_responder(r: Option<Responder>) {
        match r {
            Some(Responder::Prompt(c)) => c.cont(PermissionRequestResult::DISMISS),
            Some(Responder::Media(c)) => c.cancel(),
            None => {}
        }
    }
}

impl Drop for PermissionRequest {
    fn drop(&mut self) {
        Self::dismiss_responder(self.responder.take());
    }
}

/// A server (or proxy) wants a name and password for a page (HTTP
/// authentication): answer it once, or it is cancelled when dropped, and
/// the page shows what the server sends without one.
pub struct SignInRequest {
    /// The address that asks, `https://example.com`; of a proxy its
    /// `host:port`.
    pub origin: String,
    pub proxy: bool,
    /// What the server calls the protected part; requests with the same
    /// origin and realm want the same answer.
    pub realm: String,
    callback: Option<AuthCallback>,
}

impl SignInRequest {
    pub fn answer(mut self, username: &str, password: &str) {
        if let Some(c) = self.callback.take() {
            c.cont(Some(&username.into()), Some(&password.into()));
        }
    }
}

impl Drop for SignInRequest {
    fn drop(&mut self) {
        if let Some(c) = self.callback.take() {
            c.cancel();
        }
    }
}

/// From CEF's network thread (get_auth_credentials): asks on the main one.
pub(crate) fn sign_in_wanted(
    browser: i32,
    url: &str,
    proxy: bool,
    host: &str,
    port: i32,
    realm: String,
    callback: AuthCallback,
) {
    let origin = if proxy {
        format!("{host}:{port}")
    } else {
        crate::web_origin(url).unwrap_or_else(|| format!("http://{host}:{port}"))
    };
    let request = SignInRequest { origin, proxy, realm, callback: Some(callback) };
    glib::idle_add_once(move || {
        log::info!("sign-in wanted by {} (browser {browser})", request.origin);
        // without a tab, or someone to ask, dropping it cancels
        if let Some(view) = crate::webview::view_by_browser_id(browser) {
            send(Some(view), PromptEvent::SignIn(request));
        }
    });
}

/// A certificate the user can show a site: who they are, from the system's
/// NSS database (`~/.pki/nssdb`) or a smart card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientCertificate {
    pub name: String,
    pub issuer: String,
    /// Its serial number, in hexadecimal: two of one name differ in it.
    pub serial: String,
}

/// A server wants to know who the user is by certificate: answer it once,
/// or, dropped, it gets none.
pub struct ClientCertificateRequest {
    /// `example.com`, with the port when it is not the usual one.
    pub host: String,
    pub proxy: bool,
    pub certificates: Vec<ClientCertificate>,
    raw: Vec<X509Certificate>,
    callback: Option<SelectClientCertificateCallback>,
}

impl ClientCertificateRequest {
    pub(crate) fn new(
        host: String,
        port: i32,
        proxy: bool,
        raw: Vec<X509Certificate>,
        callback: SelectClientCertificateCallback,
    ) -> Self {
        let name = |p: Option<X509CertPrincipal>| {
            let Some(p) = p else { return String::new() };
            let common = CefString::from(&p.common_name()).to_string();
            if common.is_empty() { CefString::from(&p.display_name()).to_string() } else { common }
        };
        let certificates = raw
            .iter()
            .map(|c| ClientCertificate {
                name: name(c.subject()),
                issuer: name(c.issuer()),
                serial: crate::security::hex(&crate::security::bytes(c.serial_number())),
            })
            .collect();
        let host = if port == 443 { host } else { format!("{host}:{port}") };
        Self { host, proxy, certificates, raw, callback: Some(callback) }
    }

    /// Shows the site the certificate at `index`. Chromium does so again
    /// until the browser closes.
    pub fn answer(mut self, index: usize) {
        if let Some(c) = self.callback.take() {
            c.select(self.raw.get_mut(index));
        }
    }
}

impl Drop for ClientCertificateRequest {
    fn drop(&mut self) {
        if let Some(c) = self.callback.take() {
            c.select(None);
        }
    }
}

/// A page that does not answer: wait for it, or stop it (it then counts as
/// crashed).
pub struct HungPage {
    view: glib::WeakRef<WebView>,
    callback: UnresponsiveProcessCallback,
}

impl HungPage {
    pub(crate) fn new(view: &WebView, callback: UnresponsiveProcessCallback) -> Self {
        Self { view: view.downgrade(), callback }
    }

    pub fn wait(self) {
        self.callback.wait();
    }

    /// Ends the process that hangs. Not with CEF's `terminate`: that uses
    /// the page or frame it was asked about, which may be freed by now (a
    /// frame the page took out while the question was open), and Surf went
    /// down with it.
    pub fn stop(self) {
        let Some(view) = self.view.upgrade() else { return };
        let page_hangs = view.host().is_some_and(|h| h.is_render_process_unresponsive() != 0);
        let processes = crate::processes::child_processes();
        if processes.is_empty() {
            // (an engine that does not list them; the page itself is there)
            if page_hangs {
                self.callback.terminate();
            }
            return;
        }
        let Some(browser) = view.browser_id() else { return };
        for pid in crate::processes::to_stop(&processes, browser, page_hangs) {
            log::info!("stopping process {pid} of {}", view.uri());
            // SAFETY: kill(2) with a pid the engine reported as its child
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
        }
    }
}

pub enum PromptEvent {
    JsDialog(JsDialog),
    /// HTTP authentication.
    SignIn(SignInRequest),
    /// A server wants a client certificate.
    ClientCertificate(ClientCertificateRequest),
    Hung(HungPage),
    /// The page that hung answers again, or its process ended: there is
    /// nothing to wait for or stop (CEF would use what is freed by then).
    Responsive,
    /// The page went away or reloaded: its open dialog is no longer
    /// answered (close it).
    JsDialogReset,
    Permission(PermissionRequest),
    /// Another page took this one's place, or its tab closed: what it asked
    /// is no longer answered (Chromium takes back only its own prompts).
    PageLeft,
    /// Chromium took back the prompt with this id (the page left).
    PermissionDismissed(u64),
}

pub(crate) fn page_left(view: &WebView) {
    send(Some(view.clone()), PromptEvent::PageLeft);
}

type Handler = Box<dyn Fn(Option<WebView>, PromptEvent)>;

thread_local! {
    static HANDLER: RefCell<Option<Handler>> = RefCell::default();
    static MEDIA_IDS: Cell<u64> = const { Cell::new(1 << 62) };
}

/// Who shows pages' dialogs and permission prompts.
pub fn set_prompts(f: impl Fn(Option<WebView>, PromptEvent) + 'static) {
    HANDLER.with_borrow_mut(|h| *h = Some(Box::new(f)));
}

pub(crate) fn has_handler() -> bool {
    HANDLER.with_borrow(|h| h.is_some())
}

pub(crate) fn send(view: Option<WebView>, event: PromptEvent) {
    HANDLER.with_borrow(|h| {
        if let Some(h) = h {
            h(view, event)
        }
    });
}

wrap_jsdialog_handler! {
    pub(crate) struct SurfJsDialogHandler {
        view: glib::WeakRef<WebView>,
    }

    impl JsdialogHandler {
        fn on_jsdialog(
            &self,
            _browser: Option<&mut Browser>,
            origin_url: Option<&CefString>,
            dialog_type: JsdialogType,
            message_text: Option<&CefString>,
            default_prompt_text: Option<&CefString>,
            callback: Option<&mut JsdialogCallback>,
            _suppress_message: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            let Some(callback) = callback else { return 0 };
            if !has_handler() {
                return 0;
            }
            let kind = match dialog_type {
                JsdialogType::CONFIRM => JsDialogKind::Confirm,
                JsdialogType::PROMPT => JsDialogKind::Prompt,
                _ => JsDialogKind::Alert,
            };
            let dialog = JsDialog {
                kind,
                origin: origin_url.map(|t| t.to_string()).unwrap_or_default(),
                message: message_text.map(|t| t.to_string()).unwrap_or_default(),
                default_text: default_prompt_text.map(|t| t.to_string()).unwrap_or_default(),
                view: self.view.clone(),
                callback: callback.clone(),
            };
            log::info!("js dialog: {:?} from {}", dialog.kind, dialog.origin);
            send(self.view.upgrade(), PromptEvent::JsDialog(dialog));
            1
        }

        fn on_before_unload_dialog(
            &self,
            _browser: Option<&mut Browser>,
            message_text: Option<&CefString>,
            is_reload: ::std::os::raw::c_int,
            callback: Option<&mut JsdialogCallback>,
        ) -> ::std::os::raw::c_int {
            let Some(callback) = callback else { return 0 };
            if !has_handler() {
                return 0;
            }
            if self.view.upgrade().is_some_and(|v| v.must_close()) {
                callback.cont(1, None);
                return 1;
            }
            let dialog = JsDialog {
                kind: JsDialogKind::BeforeUnload { reload: is_reload != 0 },
                origin: String::new(),
                message: message_text.map(|t| t.to_string()).unwrap_or_default(),
                default_text: String::new(),
                view: self.view.clone(),
                callback: callback.clone(),
            };
            send(self.view.upgrade(), PromptEvent::JsDialog(dialog));
            1
        }

        fn on_reset_dialog_state(&self, _browser: Option<&mut Browser>) {
            send(self.view.upgrade(), PromptEvent::JsDialogReset);
        }
    }
}

wrap_permission_handler! {
    pub(crate) struct SurfPermissionHandler {
        view: glib::WeakRef<WebView>,
    }

    impl PermissionHandler {
        fn on_request_media_access_permission(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            requesting_origin: Option<&CefString>,
            requested_permissions: u32,
            callback: Option<&mut MediaAccessCallback>,
        ) -> ::std::os::raw::c_int {
            let Some(callback) = callback else { return 0 };
            if !has_handler() {
                return 0;
            }
            let id = MEDIA_IDS.get();
            MEDIA_IDS.set(id + 1);
            let request = PermissionRequest {
                id,
                origin: requesting_origin.map(|t| t.to_string()).unwrap_or_default(),
                permissions: media_permissions(requested_permissions),
                responder: Some(Responder::Media(callback.clone())),
            };
            log::info!("media access: {:?} for {}", request.permissions, request.origin);
            send(self.view.upgrade(), PromptEvent::Permission(request));
            1
        }

        fn on_show_permission_prompt(
            &self,
            _browser: Option<&mut Browser>,
            prompt_id: u64,
            requesting_origin: Option<&CefString>,
            requested_permissions: u32,
            callback: Option<&mut PermissionPromptCallback>,
        ) -> ::std::os::raw::c_int {
            let Some(callback) = callback else { return 0 };
            if !has_handler() {
                return 0;
            }
            let request = PermissionRequest {
                id: prompt_id,
                origin: requesting_origin.map(|t| t.to_string()).unwrap_or_default(),
                permissions: prompt_permissions(requested_permissions),
                responder: Some(Responder::Prompt(callback.clone())),
            };
            log::info!("permission prompt {}: {:?} for {}", prompt_id, request.permissions, request.origin);
            send(self.view.upgrade(), PromptEvent::Permission(request));
            1
        }

        fn on_dismiss_permission_prompt(
            &self,
            _browser: Option<&mut Browser>,
            prompt_id: u64,
            _result: PermissionRequestResult,
        ) {
            send(self.view.upgrade(), PromptEvent::PermissionDismissed(prompt_id));
        }
    }
}

/// The permissions Chromium remembers per site, with their content
/// settings (those that ask by default: a stored value is an answer).
const REMEMBERED: [Permission; 9] = [
    Permission::Location,
    Permission::Notifications,
    Permission::Camera,
    Permission::Microphone,
    Permission::Clipboard,
    Permission::Midi,
    Permission::IdleDetection,
    Permission::WindowManagement,
    Permission::LocalFonts,
];

fn content_setting(p: Permission) -> Option<ContentSettingTypes> {
    use Permission::*;
    Some(match p {
        Location => ContentSettingTypes::GEOLOCATION,
        Notifications => ContentSettingTypes::NOTIFICATIONS,
        Camera => ContentSettingTypes::MEDIASTREAM_CAMERA,
        Microphone => ContentSettingTypes::MEDIASTREAM_MIC,
        Clipboard => ContentSettingTypes::CLIPBOARD_READ_WRITE,
        Midi => ContentSettingTypes::MIDI_SYSEX,
        IdleDetection => ContentSettingTypes::IDLE_DETECTION,
        WindowManagement => ContentSettingTypes::WINDOW_MANAGEMENT,
        LocalFonts => ContentSettingTypes::LOCAL_FONTS,
        _ => return None,
    })
}

/// The answers Chromium keeps for the page's site: (permission, allowed).
pub fn site_permissions(view: &WebView) -> Vec<(Permission, bool)> {
    let Some(context) = view.cef_host().and_then(|h| h.request_context()) else { return Vec::new() };
    let url = CefString::from(view.uri().as_str());
    REMEMBERED
        .iter()
        .filter_map(|p| {
            let v = context.content_setting(Some(&url), Some(&url), content_setting(*p)?);
            if v == ContentSettingValues::ALLOW {
                Some((*p, true))
            } else if v == ContentSettingValues::BLOCK {
                Some((*p, false))
            } else {
                None
            }
        })
        .collect()
}

/// Allows or blocks one of the answers Chromium keeps (not camera,
/// microphone or screen: the browser keeps those). False: not one of those.
pub fn set_site_permission(view: &WebView, permission: Permission, allowed: bool) -> bool {
    let (Some(context), Some(kind)) = (view.cef_host().and_then(|h| h.request_context()), content_setting(permission))
    else {
        return false;
    };
    let url = CefString::from(view.uri().as_str());
    let value = if allowed { ContentSettingValues::ALLOW } else { ContentSettingValues::BLOCK };
    context.set_content_setting(Some(&url), Some(&url), kind, value);
    true
}

/// Forgets them: the site asks again.
pub fn reset_site_permissions(view: &WebView) {
    let Some(context) = view.cef_host().and_then(|h| h.request_context()) else { return };
    let url = CefString::from(view.uri().as_str());
    for kind in REMEMBERED.into_iter().filter_map(content_setting) {
        context.set_content_setting(Some(&url), Some(&url), kind, ContentSettingValues::DEFAULT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_bits() {
        assert_eq!(media_permissions(MEDIA_CAMERA | MEDIA_MIC), vec![Permission::Camera, Permission::Microphone]);
        assert_eq!(prompt_permissions(1 << 8), vec![Permission::Location]);
        assert_eq!(prompt_permissions(1 << 15 | 1 << 8), vec![Permission::Location, Permission::Notifications]);
        assert_eq!(prompt_permissions(0), vec![Permission::Other]);
        for bit in 0..4 {
            assert_eq!(media_bit(media_permissions(1 << bit)[0]), 1 << bit);
        }
        assert_eq!(media_bit(Permission::Location), 0);
    }

    #[test]
    fn every_answer_is_kept_under_a_name_of_its_own() {
        let mut all = prompt_permissions(u32::MAX);
        all.extend(media_permissions(u32::MAX));
        all.sort_by_key(|p| p.key());
        all.dedup();
        let names: std::collections::HashSet<_> = all.iter().map(|p| p.key()).collect();
        assert_eq!(names.len(), all.len());
        assert!(names.len() > 20);
    }
}
