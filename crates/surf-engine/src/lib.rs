//! SurfBrowser's web engine: Chromium (through CEF, windowless) behind a
//! GTK4 widget. This is the only crate that touches CEF; the UI sees
//! [`WebView`], [`Runtime`] and [`Config`].
//!
//! ```no_run
//! // Chromium subprocesses re-execute this binary: dispatch them first.
//! if let Some(code) = surf_engine::run_subprocess() {
//!     std::process::exit(code);
//! }
//! gtk::init().unwrap();
//! let config = surf_engine::Config::new("/tmp/profile".into());
//! let runtime = surf_engine::Runtime::start(config).unwrap();
//! let view = surf_engine::WebView::new();
//! view.load_uri("https://example.com/");
//! // ... put `view` in a window, run the main loop, close every view ...
//! runtime.shutdown();
//! ```
//!
//! Debug knobs (environment): `SURF_FRAMES=cpu` (no dmabuf), `=dmabuf`
//! (dmabuf even with software GL),
//! `SURF_BEGIN_FRAME=cef` (CEF times frames), `SURF_SYNC=flush`.

mod accessibility;
mod adblock;
mod app_links;
mod cards;
mod cast;
mod cdp;
mod clear;
mod client;
mod clipboard;
mod cookie_banners;
mod cookies;
mod copy_image;
mod devices;
mod devtools;
mod dnd;
mod dns;
mod downloads;
mod egl;
mod extension_tabs;
mod file_dialog;
mod forms;
mod frames;
mod https_first;
mod image_text;
mod ime;
mod keys;
mod logins;
mod media;
mod menu;
mod notes;
mod page_dialogs;
mod page_frame;
mod page_look;
mod paywall;
mod pip;
mod print;
mod processes;
mod prompts;
mod pump;
mod query;
mod quiet;
mod runtime;
mod safe_browsing;
mod security;
mod selftest;
mod shields;
mod spelling;
mod store;
mod tab_history;
mod tor;
mod touch;
mod translate;
mod video_area;
mod web_app;
mod webauthn;
mod webview;

pub use adblock::{set_blocker, set_content_blocking};
pub use app_links::{AppLink, set_app_link_handler};
pub use cards::plain_buffers;
pub use cast::{CastDevice, CastMode, CastState, set_cast_handler};
pub use clear::{ClearData, can_clear_data, clear_data};
pub use client::{end_private_session, end_tor_session, new_tor_circuit_for_site, new_tor_circuits};
pub use cookies::{ImportedCookie, SiteCookie, import_cookies, site_cookies};
pub use devices::{Device, DeviceChooser, device_chooser_action, set_device_chooser_handler};
pub use devtools::{DevTools, ListenerId};
pub use dns::{SecureDns, set_secure_dns};
pub use downloads::{
    DownloadProgress, DownloadRequest, DownloadState, PageFormat, cancel_download, continue_download, pause_download,
    resume_download, set_download_handler, set_download_observer, set_scheme_handler,
};
pub use egl::gtk_render_node;
#[cfg(debug_assertions)]
pub use extension_tabs::receive_host_message;
pub use extension_tabs::{
    can_load_extensions, granted_hosts, load_extension, post_host_message, query_host, set_host_handler,
    unload_extension,
};
pub use file_dialog::{FileChooserMode, FileChooserRequest, set_file_chooser};
pub use forms::{FormEvent, FormKind, set_form_handler};
pub use https_first::{HTTPS_UNAVAILABLE, set_https_first};
pub use image_text::{ImageAnswer, ImageBlock, ImageOrder, ImageSays, ImageWords, set_image_reader};
pub use logins::{LoginEvent, set_login_handler, web_origin};
pub use menu::{ContextMenu, Media, MediaKind};
pub use page_dialogs::{PageDialog, has_page_dialogs, page_dialog_action, set_page_dialog_handler};
pub use page_look::set_page_look;
pub use paywall::{set_paywall_bypass, set_paywall_updates};
pub use print::Paper;
pub use processes::{ChildProcess, ProcessPage, child_processes, set_restart_handler};
pub use prompts::{
    ClientCertificate, ClientCertificateRequest, HungPage, JsDialog, JsDialogKind, Permission, PermissionRequest,
    PromptEvent, SignInRequest, reset_site_permissions, set_prompts, set_site_permission, site_permissions,
};
pub use runtime::{Config, Runtime, run_subprocess};
pub use safe_browsing::{DANGEROUS_MALWARE, DANGEROUS_PHISHING, set_safe_browsing, set_safe_browsing_lists};
pub use security::{Certificate, Security};
pub use selftest::run as selftest_dmabuf;
pub use shields::{SiteShields, set_cookie_banner_blocking, set_site_shields, site_of, site_shields};
pub use spelling::{set_spelling, spelling_languages};
pub use store::{StoreReply, StoreRequest, set_store_handler};
pub use tab_history::HistoryPage;
pub use tor::{
    Circuit, Relay, TorStatus, connect_tor_status, disconnect_tor_status, site_circuit as tor_site_circuit,
    start as retry_tor, tor_status,
};
pub use touch::{Phase, Swipe, set_swipe_handler};
pub use translate::{
    TranslationEvent, TranslationModel, guess_language, set_translation_handler, translate_texts, unpack,
};
pub use web_app::WebAppInfo;
pub use webauthn::{
    OfferedPasskey, PasskeyOffer, WebAuthnAccount, WebAuthnChoice, WebAuthnPin, WebAuthnStep,
    set_passkey_offer_handler, set_webauthn_handler,
};
pub use webview::choose_render_node;
pub use webview::{HoldOpen, PAGE_CRASHED, PAGE_OUT_OF_MEMORY, WebView, connect_gpu_frames_failed};
