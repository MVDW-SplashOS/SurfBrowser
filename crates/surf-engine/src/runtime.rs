//! Process-wide CEF state: subprocess dispatch, initialization, the message
//! pump, and the data every browser and renderer shares.
//!
//! Every Chromium subprocess re-executes our binary, so `run_subprocess` must
//! be the first thing `main` does, before GTK initializes.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::sync::OnceLock;

use cef::*;

/// How the engine runs. Paths belong to the caller (the app decides where
/// profiles live).
pub struct Config {
    /// Profile data: cookies, cache, local storage.
    pub cache_dir: PathBuf,
    /// Content blocking; `None` disables it.
    pub adblock: Option<surf_adblock::Blocker>,
    /// Ozone platform; `wayland` in a session, `headless` for tests.
    pub ozone: String,
    /// Extra Chromium switches (`name` or `name=value`, no dashes).
    pub switches: Vec<String>,
    /// Disables Chromium's sandbox (debugging only).
    pub no_sandbox: bool,
}

impl Config {
    pub fn new(cache_dir: PathBuf) -> Self {
        Self { cache_dir, adblock: None, ozone: "wayland".into(), switches: Vec::new(), no_sandbox: false }
    }
}

/// Browser-process data read from CEF callbacks on any thread.
pub(crate) struct Shared {
    /// Swapped when the filter lists are updated (see adblock::set_blocker).
    pub adblock: std::sync::RwLock<Option<std::sync::Arc<surf_adblock::Blocker>>>,
    pub adblock_version: std::sync::atomic::AtomicU64,
    ozone: String,
    switches: Vec<String>,
    pub(crate) cache_dir: PathBuf,
}

static SHARED: OnceLock<Shared> = OnceLock::new();

pub(crate) fn shared() -> Option<&'static Shared> {
    SHARED.get()
}

/// Where a profile next to the default one is. Its name becomes a folder:
/// nothing that leads elsewhere, or is Chromium's own ("Default").
pub(crate) fn profile_dir(name: &str) -> Option<PathBuf> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    ok.then(|| shared().map(|s| s.cache_dir.join(name))).flatten()
}

thread_local! {
    static CONTEXT_READY: Cell<bool> = const { Cell::new(false) };
    static ON_READY: RefCell<Vec<Box<dyn FnOnce()>>> = const { RefCell::new(Vec::new()) };
}

/// Runs `f` on the UI thread once the CEF context exists (now if it does).
pub(crate) fn when_ready(f: impl FnOnce() + 'static) {
    if CONTEXT_READY.get() {
        f();
    } else {
        ON_READY.with_borrow_mut(|v| v.push(Box::new(f)));
    }
}

fn context_initialized() {
    CONTEXT_READY.set(true);
    crate::cards::watch();
    for f in ON_READY.with_borrow_mut(std::mem::take) {
        f();
    }
}

fn args() -> args::Args {
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);
    args::Args::new()
}

/// If this process is a Chromium subprocess (renderer, GPU, utility…), runs
/// it and returns its exit code. Returns `None` in the browser process.
pub fn run_subprocess() -> Option<i32> {
    let args = args();
    let cmd = args.as_cmd_line()?;
    if cmd.has_switch(Some(&"type".into())) != 1 {
        return None;
    }
    let mut app = SurfApp::new();
    Some(execute_process(Some(args.as_main_args()), Some(&mut app), std::ptr::null_mut()))
}

/// The running engine. Create one, before any [`crate::WebView`], after GTK
/// is initialized; call [`Runtime::shutdown`] after every WebView is closed.
pub struct Runtime {
    _private: (),
}

impl Runtime {
    pub fn start(config: Config) -> Result<Runtime, String> {
        if let Some(blocker) = &config.adblock {
            log::info!("adblock: {}", blocker.summary());
        }
        let shared = Shared {
            adblock: std::sync::RwLock::new(config.adblock.map(std::sync::Arc::new)),
            adblock_version: std::sync::atomic::AtomicU64::new(1),
            ozone: config.ozone,
            switches: config.switches,
            cache_dir: config.cache_dir.clone(),
        };
        SHARED.set(shared).map_err(|_| "engine already started")?;

        let args = args();
        let mut app = SurfApp::new();
        // Returns at once in the browser process; CEF requires the call.
        execute_process(Some(args.as_main_args()), Some(&mut app), std::ptr::null_mut());

        let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
        let settings = Settings {
            windowless_rendering_enabled: true as _,
            external_message_pump: true as _,
            no_sandbox: config.no_sandbox as _,
            browser_subprocess_path: exe.to_string_lossy().as_ref().into(),
            root_cache_path: config.cache_dir.to_string_lossy().as_ref().into(),
            cache_path: config.cache_dir.join("Default").to_string_lossy().as_ref().into(),
            log_severity: LogSeverity::from(sys::cef_log_severity_t::LOGSEVERITY_WARNING),
            ..Default::default()
        };
        // before Chromium's start-up cleanup deletes their parts
        crate::downloads::protect_partials(&config.cache_dir);
        if initialize(Some(args.as_main_args()), Some(&settings), Some(&mut app), std::ptr::null_mut()) != 1 {
            return Err("CefInitialize failed".into());
        }
        crate::pump::start();
        crate::accessibility::unlist_helper_windows();
        Ok(Runtime { _private: () })
    }

    pub fn shutdown(self) {
        crate::translate::shutdown();
        crate::devtools::shutdown();
        crate::client::end_profiles();
        crate::pump::stop();
        cef::shutdown();
    }
}

wrap_app! {
    struct SurfApp {}

    impl App {
        fn on_before_command_line_processing(
            &self,
            process_type: Option<&CefStringUtf16>,
            command_line: Option<&mut CommandLine>,
        ) {
            let Some(command_line) = command_line else { return };
            // Only the browser process decides; subprocesses inherit.
            if process_type.is_some_and(|t| !t.to_string().is_empty()) {
                return;
            }
            let Some(shared) = shared() else { return };
            let switch = |name: &str, value: Option<&str>| match value {
                Some(v) => command_line.append_switch_with_value(Some(&name.into()), Some(&v.into())),
                None => command_line.append_switch(Some(&name.into())),
            };
            switch("ozone-platform", Some(&shared.ozone));
            switch("no-startup-window", None);
            switch("noerrdialogs", None);
            switch(crate::clipboard::SWITCH, None);
            // speechSynthesis: the system's voices (Speech Dispatcher)
            switch("enable-speech-dispatcher", None);
            switch("use-mock-keychain", None);
            // Chromium's HTTPS-Upgrades try http:// addresses over https://
            // first and, when that fails, need an interstitial page to fall
            // back, which CEF doesn't have: the page ends as
            // ERR_BLOCKED_BY_CLIENT. Addresses load as typed; the padlock
            // says when a page is not secure.
            let mut disabled = vec![
                "HttpsUpgrades".to_string(),
                "HttpsFirstBalancedModeAutoEnable".to_string(),
                "HttpsFirstModeV2ForTypicallySecureUsers".to_string(),
                // Chromium keeps a connection to the default search engine
                // open in every profile (Tor windows too): the search
                // engine learns when the browser runs, for a few ms saved
                "PreconnectToSearch".to_string(),
                "SearchEnginePreconnect2".to_string(),
                // Chromium's omnibox (not ours) asks google.com for its AI
                // Mode in every profile at startup, Tor windows too
                "AimEnabled".to_string(),
            ];
            // Tor windows: site credentials for tor's SOCKS port (tor.rs)
            let mut enabled: Vec<String> = crate::tor::feature_switch().into_iter().collect();
            // extensions put tabs to sleep (chrome.tabs.discard)
            enabled.push("WebContentsDiscard".to_string());
            for s in &shared.switches {
                let s = s.trim_start_matches('-');
                match s.split_once('=') {
                    Some(("disable-features", value)) => disabled.extend(value.split(',').map(String::from)),
                    Some(("enable-features", value)) => enabled.extend(value.split(',').map(String::from)),
                    Some((name, value)) => switch(name, Some(value)),
                    None => switch(s, None),
                }
            }
            switch("disable-features", Some(&disabled.join(",")));
            if !enabled.is_empty() {
                switch("enable-features", Some(&enabled.join(",")));
            }
        }

        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(SurfBrowserProcessHandler::new())
        }

        fn render_process_handler(&self) -> Option<RenderProcessHandler> {
            Some(crate::adblock::render_process_handler())
        }
    }
}

wrap_browser_process_handler! {
    struct SurfBrowserProcessHandler {}

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            context_initialized();
        }

        fn on_before_child_process_launch(&self, command_line: Option<&mut CommandLine>) {
            if let Some(command) = command_line {
                crate::cards::child_starts(command);
            }
        }

        fn on_schedule_message_pump_work(&self, delay_ms: i64) {
            crate::pump::request(delay_ms);
        }
    }
}
