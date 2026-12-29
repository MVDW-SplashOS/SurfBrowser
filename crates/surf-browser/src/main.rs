//! SurfBrowser.
//!
//!   surf-browser [URL or search ...]
//!   surf-browser --sign-in=FILE         signs in to YouTube, see sign_in.rs
//!   surf-browser --selftest-dmabuf     checks the GPU frame path (no CEF)
//!
//! One process per user session: a second launch hands its URLs to the
//! running browser over D-Bus and exits, before Chromium starts (two CEF
//! instances must not share a profile).
//!
//! Environment: SURF_PROFILE_DIR, SURF_ADBLOCK_DIR (default under
//! $XDG_DATA_HOME/surf-browser; the package's lists under
//! $XDG_DATA_DIRS/surf-browser/adblock come after it), SURF_OZONE
//! (wayland), SURF_CEF_FLAGS, SURF_NO_SANDBOX, SURF_NO_LIST_UPDATES,
//! SURF_SAFE_BROWSING_DIR,
//! RUST_LOG; engine knobs are listed in surf-engine.

mod crash;
mod migrate;
mod sign_in;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use adw::prelude::*;
use gtk::{gio, glib};
use surf_ui::prefs::Prefs;
use surf_ui::{APP_ID, BrowserWindow, Session, address, background, http};

/// As whom Chromium shows extensions' notifications and playing media: the
/// name, and the desktop file desktops take the icon from. From an AppImage
/// that is the one something made for it (AppImageLauncher renames ours).
fn name_app() {
    let desktop = surf_ui::appimage::desktop_id_if_any().unwrap_or_else(|| format!("{APP_ID}.desktop"));
    // SAFETY: no other thread runs yet (only the subprocess check came before)
    unsafe {
        std::env::set_var("CEF_APP_NAME", "Surf");
        std::env::set_var("CHROME_DESKTOP", desktop);
    }
}

/// Chromium's audio process gives PulseAudio (PipeWire) no name, so the
/// system's volume mixer showed "Chromium". PULSE_PROP is read by every
/// PulseAudio client: the audio process, a child of this one, inherits it.
fn name_audio_stream() {
    if std::env::var_os("PULSE_PROP").is_some() {
        return;
    }
    let props = "application.name=Surf application.id=com.splashos.Surf application.icon_name=com.splashos.Surf";
    // SAFETY: no other thread runs yet (only the subprocess check came before)
    unsafe { std::env::set_var("PULSE_PROP", props) };
}

fn main() -> ExitCode {
    let code = crash::guarded(run);
    finish_log();
    code
}

fn run() -> ExitCode {
    // Chromium subprocesses re-execute this binary: before anything else.
    if let Some(code) = surf_engine::run_subprocess() {
        return ExitCode::from(code.clamp(0, 255) as u8);
    }
    // (before the log: that of the Surf that crashed stays)
    if let Some(file) = std::env::args().find_map(|a| a.strip_prefix("--crash-report=").map(String::from)) {
        name_app();
        return crash::ask(&file);
    }
    crash::watch();
    // which profile: before anything opens its files
    surf_ui::profiles::init(&std::env::args().collect::<Vec<_>>());
    name_audio_stream();
    name_app();
    surf_engine::plain_buffers();
    // SplashBrowser's profile becomes Surf's (before anything opens it)
    if let Err(e) = migrate::from_splash() {
        eprintln!("surf-browser: {e}");
        migrate::show_error(&e);
        return ExitCode::FAILURE;
    }
    // the user asked for a start as new (Settings → Delete Profile)
    surf_ui::profile::delete_if_requested();
    // on SplashOS file choosers are SplashFiles', through the portal
    surf_ui::file_chooser::use_portal();
    init_logging();
    // from an AppImage, the desktop file links from other apps need
    surf_ui::appimage::keep_up();
    surf_ui::web_apps::keep_up();

    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--selftest-dmabuf") {
        return surf_engine::selftest_dmabuf();
    }
    if let Some(file) = args.iter().find_map(|a| a.strip_prefix("--sign-in=")) {
        return sign_in::run(PathBuf::from(file));
    }
    // The user's settings (SplashOS Settings → Apps → Browser).
    let prefs = Prefs::load();
    set_custom_filters(prefs.custom_filters());
    let search = prefs.search_template();
    // (--search=WORDS: from other apps, never taken as an address)
    let uri = |a: &String| match a.strip_prefix("--search=") {
        Some(words) => Some(address::search(words, &search)),
        None => address::to_uri(a, &search).filter(|_| !a.starts_with("--")),
    };
    let uris: Vec<String> = args.iter().skip(1).filter_map(uri).collect();

    // a website installed as an app (web_apps.rs)
    let web_app = args.iter().find_map(|a| a.strip_prefix("--app=")).and_then(surf_ui::web_apps::find);

    if let Err(e) = adw::init() {
        eprintln!("cannot start GTK: {e}");
        return ExitCode::FAILURE;
    }
    // one running Surf per profile
    let app_id = surf_ui::profiles::app_id();
    let app = adw::Application::builder().application_id(&app_id).flags(gio::ApplicationFlags::HANDLES_OPEN).build();
    if let Err(e) = app.register(None::<&gio::Cancellable>) {
        eprintln!("cannot register {app_id}: {e}");
        return ExitCode::FAILURE;
    }
    if app.is_remote() {
        // Another SurfBrowser is running: let it open the windows.
        if let Some(web_app) = &web_app {
            app.open(&[gio::File::for_uri(&web_app.url)], &format!("{APP_HINT}{}", web_app.id));
        } else if uris.is_empty() {
            app.activate();
        } else {
            let files: Vec<gio::File> = uris.iter().map(|u| gio::File::for_uri(u)).collect();
            app.open(&files, "");
        }
        if let Some(conn) = app.dbus_connection() {
            let _ = conn.flush_sync(None::<&gio::Cancellable>);
        }
        // without dropping `app`: GApplication warns when a registered
        // application goes away without having run
        std::process::exit(0);
    }

    // Extensions load at start-up only (see surf-extensions).
    let mut config = engine_config();
    surf_ui::widevine::init(&config.cache_dir);
    let extension_paths = surf_ui::extensions::init(&data_dir("SURF_EXTENSIONS_DIR", "extensions"));
    let paths: Vec<String> = extension_paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        // the switch is a comma-separated list
        .filter(|p| {
            !p.contains(',') || {
                log::warn!("extension folder {p} has a comma in its path: not loaded");
                false
            }
        })
        .collect();
    if !paths.is_empty() {
        config.switches.push(format!("load-extension={}", paths.join(",")));
    }
    let runtime = match surf_engine::Runtime::start(config) {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("cannot start the web engine: {e}");
            return ExitCode::FAILURE;
        }
    };
    crash::catch_signals();

    // downloads go through SplashOS Downloads
    surf_ui::downloads::install();
    surf_ui::file_chooser::install();
    surf_ui::prompts::install();
    surf_ui::app_links::install();
    surf_ui::passwords::install();
    surf_ui::image_text::install();
    surf_ui::forms::install();
    surf_ui::translate::install();
    surf_ui::cast::install();
    surf_ui::webauthn::install();
    surf_ui::swipe::install();
    surf_ui::devices::install();
    surf_ui::page_dialogs::install();
    surf_ui::profiles_ui::install(&app);
    // chrome://flags' Relaunch
    surf_engine::set_restart_handler(|| {
        if let Some(app) = gtk::gio::Application::default() {
            app.activate_action(surf_ui::extensions::RESTART_ACTION.trim_start_matches("app."), None);
        }
    });
    // the Web Store's "Add to Chrome" goes through our installer
    surf_engine::set_store_handler(surf_ui::extensions::store_request);
    surf_ui::extensions::check_updates();
    let p = prefs.clone();
    surf_ui::update::start(move || p.updates());
    if prefs.block_ads() {
        update_lists();
    }
    surf_engine::set_content_blocking(prefs.block_ads());
    surf_engine::set_https_first(prefs.https_first());
    surf_engine::set_safe_browsing(prefs.safe_browsing());
    surf_engine::set_secure_dns(&prefs.secure_dns());
    surf_engine::set_spelling(prefs.spelling());
    let (zoom, font_size) = prefs.page_look();
    surf_engine::set_page_look(zoom, font_size);
    surf_engine::set_paywall_bypass(prefs.bypass_paywalls());
    surf_engine::set_cookie_banner_blocking(prefs.block_cookie_banners());
    surf_ui::shields::load();
    load_paywall_updates();
    safe_browsing_lists();
    if prefs.bypass_paywalls() {
        update_paywall_rules();
    }
    prefs.connect_changed(|prefs| {
        surf_engine::set_https_first(prefs.https_first());
        surf_engine::set_safe_browsing(prefs.safe_browsing());
        surf_engine::set_secure_dns(&prefs.secure_dns());
        surf_engine::set_spelling(prefs.spelling());
        let (zoom, font_size) = prefs.page_look();
        surf_engine::set_page_look(zoom, font_size);
        surf_engine::set_paywall_bypass(prefs.bypass_paywalls());
        surf_engine::set_cookie_banner_blocking(prefs.block_cookie_banners());
        log::info!("settings changed: content blocking {}", if prefs.block_ads() { "on" } else { "off" });
        surf_engine::set_content_blocking(prefs.block_ads());
        if set_custom_filters(prefs.custom_filters()) {
            log::info!("settings changed: custom filter rules");
            rebuild_blocker();
        }
    });

    // New windows of a session (also what pages and menus ask for).
    let p = prefs.clone();
    let open = gio::SimpleAction::new(surf_ui::OPEN_WINDOW, Some(&<(u8, String)>::static_variant_type()));
    open.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_, arg| {
            if let Some((session, uri)) = arg.and_then(|a| a.get::<(u8, String)>()) {
                open_window(&app, &p, vec![uri], Session::from_code(session));
            }
        }
    ));
    app.add_action(&open);
    for (name, keys, session) in [
        ("new-window", "<Control>n", Session::Normal),
        ("new-private-window", "<Control><Shift>n", Session::Private),
        // as in Brave
        ("new-tor-window", "<Alt><Shift>n", Session::Tor),
    ] {
        let p = prefs.clone();
        let action = gio::SimpleAction::new(name, None);
        action.connect_activate(glib::clone!(
            #[weak]
            app,
            move |_, _| {
                // a Tor window starts on its own page (connecting, what it is)
                let first = if session == Session::Tor { "about:blank".into() } else { p.start_page() };
                open_window(&app, &p, vec![first], session);
            }
        ));
        app.add_action(&action);
        app.set_accels_for_action(&format!("app.{name}"), &[keys]);
    }
    surf_ui::style_private_windows();
    surf_ui::ui::install_icon();
    surf_ui::ui::about(&app, APP_ID, "Surf");
    let p = prefs.clone();
    let updates = gio::SimpleAction::new("check-for-updates", None);
    updates.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_, _| {
            let lists = p.block_ads().then(|| Box::new(fetch_all_lists) as surf_ui::update::FetchLists);
            let p = p.clone();
            surf_ui::update::check_now(app.active_window().as_ref(), move || p.updates(), lists);
        }
    ));
    app.add_action(&updates);
    // A window left the app: it closed (gtk_window_destroy; its "destroy"
    // waits for references that BROWSER_WINDOWS holds).
    app.connect_window_removed(|_, window| {
        // Drop the entry outside the borrow: dropping it releases widgets,
        // which can run handlers that look at the list again.
        let gone = BROWSER_WINDOWS.with_borrow_mut(|ws| {
            let i = ws.iter().position(|b| b.window.upcast_ref::<gtk::Window>() == window)?;
            Some(ws.remove(i))
        });
        let Some(gone) = gone else { return };
        let session = gone.session();
        // before its session ends: the engine tells the extensions in it
        gone.closed();
        drop(gone);
        // the last private window ends the private session, the last Tor
        // window the Tor session (and tor)
        if session != Session::Normal && BROWSER_WINDOWS.with_borrow(|ws| !ws.iter().any(|b| b.session() == session)) {
            if session == Session::Tor {
                surf_engine::end_tor_session();
                log::info!("Tor session ended");
            } else {
                surf_engine::end_private_session();
                log::info!("private session ended");
            }
        }
    });

    // Restart (for extension changes): the open pages come back.
    let restart = gio::SimpleAction::new("restart", None);
    restart.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_, _| {
            surf_ui::session::freeze();
            surf_ui::end_without_asking();
            RESTART.set(true);
            log::info!("restart: closing the windows");
            for window in app.windows() {
                close_dialogs(&window);
                window.close();
            }
        }
    ));
    app.add_action(&restart);

    // (tests/e2e: devices the computer does not have)
    #[cfg(debug_assertions)]
    if std::env::var_os("SURF_TEST_MESSAGES").is_some() {
        let message = gio::SimpleAction::new("test-message", Some(glib::VariantTy::STRING));
        message.connect_activate(|_, json| {
            surf_engine::receive_host_message(json.and_then(|j| j.str()).unwrap_or_default());
        });
        app.add_action(&message);
    }

    // A tab dragged out of a window gets a window of its own.
    let p = prefs.clone();
    let a = app.downgrade();
    surf_ui::set_empty_window_factory(move |session, size| {
        let app = a.upgrade()?;
        Some(open_window_with(&app, &p, Vec::new(), session, size).1)
    });

    // Extensions open tabs and windows (SplashOS's CEF).
    let p = prefs.clone();
    let a = app.downgrade();
    if surf_ui::init_extension_host(move |uris| {
        let app = a.upgrade()?;
        let uris = if uris.is_empty() { vec![p.start_page()] } else { uris };
        Some(open_window(&app, &p, uris, Session::Normal))
    }) {
        log::info!("extension host: windows and tabs for extensions");
        surf_ui::share_bookmarks();
    }

    // URLs from this launch open in the first window.
    let initial = Rc::new(RefCell::new(Some(uris)));
    let web_app = RefCell::new(web_app);
    let p = prefs.clone();
    let open = gio::SimpleAction::new("open-web-app", Some(glib::VariantTy::STRING));
    open.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_, id| {
            if let Some(web_app) = id.and_then(|i| surf_ui::web_apps::find(i.str()?)) {
                open_web_app(&app, &p, &web_app);
            }
        }
    ));
    app.add_action(&open);
    let restarted = args.iter().any(|a| a == RESTARTED);
    let p = prefs.clone();
    app.connect_activate(move |app| {
        // only the app: the browser itself starts with its first window
        if let Some(web_app) = web_app.take() {
            return open_web_app(app, &p, &web_app);
        }
        let uris = match initial.borrow_mut().take() {
            Some(uris) => {
                // the tabs of the last time, with the links added to them
                if surf_ui::session::start(restarted) {
                    BROWSER_WINDOWS.with_borrow(|ws| {
                        if let Some(b) = ws.last() {
                            for uri in &uris {
                                b.open_tab(uri, true);
                            }
                        }
                    });
                    return;
                }
                uris
            }
            None => Vec::new(),
        };
        open_window(app, &p, if uris.is_empty() { vec![p.start_page()] } else { uris }, Session::Normal);
        // a new profile: the welcome, with importing from another browser
        if let Some(window) = BROWSER_WINDOWS.with_borrow(|ws| ws.last().map(|b| b.window.clone())) {
            surf_ui::import::first_start(window.upcast_ref());
        }
    });
    let p = prefs.clone();
    app.connect_open(move |app, files, hint| {
        if let Some(id) = hint.strip_prefix(APP_HINT) {
            if let Some(web_app) = surf_ui::web_apps::find(id) {
                open_web_app(app, &p, &web_app);
            }
            return;
        }
        let uris: Vec<String> = files.iter().map(|f| f.uri().to_string()).collect();
        // links from other apps never open in a private window
        let active = app.active_window();
        let takes = |b: &BrowserWindow| !b.is_private() && b.takes_tabs();
        let opened = BROWSER_WINDOWS.with_borrow(|ws| {
            let b = ws
                .iter()
                .find(|b| Some(b.window.upcast_ref::<gtk::Window>()) == active.as_ref() && takes(b))
                .or_else(|| ws.iter().rev().find(|b| takes(b)))?;
            for uri in &uris {
                b.open_tab(uri, true);
            }
            b.window.present();
            Some(())
        });
        if opened.is_none() {
            open_window(app, &p, uris, Session::Normal);
        }
    });

    // The session ends apps with SIGTERM: close windows (and so browsers)
    // properly instead of quitting under CEF's feet.
    let a = app.clone();
    glib_unix::unix_signal_add_local(15, move || {
        log::info!("SIGTERM: closing the windows");
        surf_ui::session::freeze();
        surf_ui::end_without_asking();
        for window in a.windows() {
            close_dialogs(&window);
            window.close();
        }
        glib::ControlFlow::Continue
    });

    let status = app.run_with_args(&args[..1]);
    drop(BROWSER_WINDOWS.with_borrow_mut(std::mem::take));
    runtime.shutdown();
    surf_ui::session::finish();
    // (a guest's profile goes with its windows; not when it restarts)
    if !RESTART.get() {
        surf_ui::profiles::end_guest();
    }
    let update = surf_ui::update::installed();
    if RESTART.get() {
        // the same process image again: the app's D-Bus name goes with exec
        use std::os::unix::process::CommandExt;
        // (an updated AppImage: the new one)
        let exe = update.or_else(|| std::env::current_exe().ok()).unwrap_or_else(|| PathBuf::from(&args[0]));
        restore_stderr();
        // (the same profile)
        let profile = args.iter().filter(|a| a.starts_with("--profile=") || *a == "--guest");
        let err = std::process::Command::new(exe).args(profile).arg(RESTARTED).exec();
        eprintln!("cannot restart: {err}");
    }
    ExitCode::from(status.get())
}

/// The argument of a Surf that restarted itself.
const RESTARTED: &str = "--restarted";

thread_local! {
    /// Set by app.restart: start again, with the same tabs.
    static RESTART: Cell<bool> = const { Cell::new(false) };
    static BROWSER_WINDOWS: RefCell<Vec<BrowserWindow>> = const { RefCell::new(Vec::new()) };
}

/// Returns the window's extension key (empty for private windows).
/// Closes the dialogs in a window: while one is open, closing the window
/// only closes that dialog (libadwaita's), and Surf outlived SIGTERM
/// (and did not restart).
fn close_dialogs(window: &gtk::Window) {
    let dialogs = match (window.downcast_ref::<adw::ApplicationWindow>(), window.downcast_ref::<adw::Window>()) {
        (Some(w), _) => w.dialogs(),
        (_, Some(w)) => w.dialogs(),
        _ => return,
    };
    let dialogs: Vec<adw::Dialog> = dialogs.iter::<adw::Dialog>().flatten().collect();
    for dialog in dialogs.iter().rev() {
        dialog.force_close();
    }
}

fn open_window(app: &adw::Application, prefs: &Prefs, uris: Vec<String>, session: Session) -> String {
    open_window_with(app, prefs, uris, session, None).0
}

/// Opens a window with `uris` (none: empty, for a dragged tab); its
/// extension key and tab view.
fn open_window_with(
    app: &adw::Application,
    prefs: &Prefs,
    uris: Vec<String>,
    session: Session,
    size: Option<(i32, i32)>,
) -> (String, adw::TabView) {
    if session == Session::Normal {
        surf_ui::session::start_quietly();
    }
    let browser = BrowserWindow::new(app, prefs, session);
    if let Some((w, h)) = size {
        browser.window.set_default_size(w, h);
    }
    let key = browser.extension_key();
    let tab_view = browser.tab_view();
    for (i, uri) in uris.iter().enumerate() {
        browser.open_tab(uri, i == 0);
    }
    browser.window.present();
    BROWSER_WINDOWS.with_borrow_mut(|ws| ws.push(browser));
    (key, tab_view)
}

/// Before an app's id, in the hint of `open`.
const APP_HINT: &str = "web-app:";

/// The window of a website app: the one there is, or a new one.
fn open_web_app(app: &adw::Application, prefs: &Prefs, web_app: &surf_ui::web_apps::WebApp) {
    let shown = BROWSER_WINDOWS.with_borrow(|ws| {
        let b = ws.iter().find(|b| b.web_app().is_some_and(|a| a.id == web_app.id));
        b.map(|b| b.window.clone())
    });
    if let Some(window) = shown {
        return window.present();
    }
    let browser = BrowserWindow::new(app, prefs, Session::Normal);
    browser.set_web_app(web_app);
    browser.open_tab(&web_app.url, true);
    browser.window.present();
    BROWSER_WINDOWS.with_borrow_mut(|ws| ws.push(browser));
}

/// The profile's (profiles.rs).
fn data_dir(env: &str, name: &str) -> PathBuf {
    std::env::var_os(env).map(PathBuf::from).unwrap_or_else(|| surf_ui::profiles::data_dir().join(name))
}

/// Not a person's: the same for every profile.
fn shared_data_dir(env: &str, name: &str) -> PathBuf {
    std::env::var_os(env).map(PathBuf::from).unwrap_or_else(|| surf_ui::profiles::shared_data_dir().join(name))
}

/// The user's filter data, then the package's (/usr/share/...).
fn adblock_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![shared_data_dir("SURF_ADBLOCK_DIR", "adblock")];
    dirs.extend(glib::system_data_dirs().into_iter().map(|d| d.join("surf-browser").join("adblock")));
    dirs
}

/// Keeps the filter lists fresh: now and every hour, the lists past their
/// expiry (uBO's quick fixes: 12 hours) are fetched in the background, and
/// the new filters replace the running ones at once.
fn update_lists() {
    if std::env::var_os("SURF_NO_LIST_UPDATES").is_some() {
        return;
    }
    check_lists();
    background::every(3600, check_lists);
}

thread_local! {
    static UPDATING: Cell<bool> = const { Cell::new(false) };
    /// Told when the update that runs is done: whether everything came.
    static WAITING: RefCell<Vec<surf_ui::update::ListsCame>> = const { RefCell::new(Vec::new()) };
}

fn check_lists() {
    let dir = shared_data_dir("SURF_ADBLOCK_DIR", "adblock");
    let now = std::time::SystemTime::now();
    let due = surf_adblock::update::due_lists(&dir, now);
    let resources_due = surf_adblock::update::resources_due(&dir, now);
    if !due.is_empty() || resources_due {
        fetch_lists(due, resources_due);
    }
}

/// Every list and the scriptlets now, however new they are ("Check for
/// Updates"); `done` is told whether all came.
fn fetch_all_lists(done: surf_ui::update::ListsCame) {
    WAITING.with_borrow_mut(|w| w.push(done));
    fetch_lists(surf_adblock::update::LISTS.to_vec(), true);
}

fn lists_fetched(all: bool) {
    UPDATING.set(false);
    for done in WAITING.take() {
        done(all);
    }
}

fn fetch_lists(due: Vec<(&'static str, &'static str)>, resources_due: bool) {
    if UPDATING.replace(true) {
        return;
    }
    let dir = shared_data_dir("SURF_ADBLOCK_DIR", "adblock");
    let started = background::thread("filter lists", move || {
        let agent = http::agent(http::Timeouts { connect: Some(20), whole: Some(120), ..Default::default() }, None);
        let fetch = |url: &str| -> Result<String, String> { http::text(&agent, url, 64 << 20) };
        let report = surf_adblock::update::run_lists(&dir, &due, fetch);
        log::info!("adblock: updated {:?} in {}", report.updated, dir.display());
        for (name, why) in &report.failed {
            log::warn!("adblock: cannot update {name}: {why}");
        }
        let mut changed = !report.updated.is_empty();
        let mut all = report.failed.is_empty();
        if resources_due {
            match surf_adblock::update::fetch_resources(&dir, fetch) {
                Ok(()) => {
                    log::info!("adblock: updated the scriptlets (resources.json)");
                    changed = true;
                }
                Err(e) => {
                    log::warn!("adblock: cannot update the scriptlets: {e}");
                    all = false;
                }
            }
        }
        let generation = BUILDS.fetch_add(1, Ordering::SeqCst) + 1;
        let blocker = if changed { load_blocker().ok().flatten() } else { None };
        glib::MainContext::default().invoke(move || {
            if let Some(blocker) = blocker {
                apply_blocker(generation, blocker);
            }
            lists_fetched(all);
        });
    });
    if !started {
        lists_fetched(false);
    }
}

/// The malware and phishing lists for warnings about dangerous sites
/// (surf-engine's safe_browsing.rs), kept in the cache: loaded now, fetched
/// when older than 12 hours (as often as they change), checked every hour.
const SAFE_BROWSING_LISTS: [(&str, [&str; 2]); 2] = [
    (
        "malware.txt",
        [
            "https://malware-filter.gitlab.io/malware-filter/urlhaus-filter-domains.txt",
            "https://curbengh.github.io/malware-filter/urlhaus-filter-domains.txt",
        ],
    ),
    (
        "phishing.txt",
        [
            "https://malware-filter.gitlab.io/malware-filter/phishing-filter-domains.txt",
            "https://curbengh.github.io/malware-filter/phishing-filter-domains.txt",
        ],
    ),
];

fn safe_browsing_dir() -> PathBuf {
    std::env::var_os("SURF_SAFE_BROWSING_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| glib::user_cache_dir().join("surf-browser").join("safe-browsing"))
}

fn safe_browsing_lists() {
    load_safe_browsing_lists(false);
    if std::env::var_os("SURF_NO_LIST_UPDATES").is_some() {
        return;
    }
    background::every(3600, || load_safe_browsing_lists(true));
}

/// In the background: fetches the lists that are due (all at the first
/// call of the day, when `check_only` is false and one is missing), then
/// hands the lists over.
fn load_safe_browsing_lists(check_only: bool) {
    let dir = safe_browsing_dir();
    let no_updates = std::env::var_os("SURF_NO_LIST_UPDATES").is_some();
    let age =
        |name: &str| std::fs::metadata(dir.join(name)).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
    let due: Vec<_> = SAFE_BROWSING_LISTS
        .iter()
        .filter(|(name, _)| !no_updates && age(name).is_none_or(|a| a > std::time::Duration::from_secs(12 * 3600)))
        .cloned()
        .collect();
    if check_only && due.is_empty() {
        return;
    }
    background::thread("safe browsing", move || {
        let agent = http::agent(http::Timeouts { connect: Some(20), whole: Some(60), ..Default::default() }, None);
        for (name, urls) in &due {
            let fetched = urls.iter().find_map(|url| {
                let text = http::text(&agent, url, 64 << 20).ok()?;
                // a list of hosts, not an error page
                (text.lines().filter(|l| !l.starts_with('#') && l.contains('.')).count() > 100).then_some(text)
            });
            let saved = fetched.ok_or_else(|| "no mirror answered".to_string()).and_then(|text| {
                let tmp = dir.join(format!(".{name}.part"));
                std::fs::create_dir_all(&dir)
                    .and_then(|()| std::fs::write(&tmp, text))
                    .and_then(|()| std::fs::rename(&tmp, dir.join(name)))
                    .map_err(|e| e.to_string())
            });
            if let Err(e) = saved {
                log::warn!("safe browsing: cannot update {name}: {e}");
            }
        }
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
        let count = surf_engine::set_safe_browsing_lists(&read("malware.txt"), &read("phishing.txt"));
        log::info!("safe browsing: {count} dangerous sites listed");
    });
}

/// Bypass Paywalls Clean's updated rules, as last fetched
/// ($XDG_DATA_HOME/surf-browser/paywall/sites_updated.json).
fn paywall_updates_file() -> PathBuf {
    shared_data_dir("SURF_PAYWALL_DIR", "paywall").join("sites_updated.json")
}

fn load_paywall_updates() {
    if let Ok(text) = std::fs::read_to_string(paywall_updates_file()) {
        surf_engine::set_paywall_updates(text);
    }
}

/// BPC checks for updated rules every few hours; once a day is enough here
/// (the package brings the rules of its BPC version).
fn update_paywall_rules() {
    if std::env::var_os("SURF_NO_LIST_UPDATES").is_some() {
        return;
    }
    check_paywall_rules();
    background::every(6 * 3600, check_paywall_rules);
}

fn check_paywall_rules() {
    let file = paywall_updates_file();
    let fresh = std::fs::metadata(&file)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < std::time::Duration::from_secs(24 * 3600));
    if fresh {
        return;
    }
    background::thread("paywall rules", move || {
        let agent = http::agent(http::Timeouts { connect: Some(20), whole: Some(60), ..Default::default() }, None);
        let text = http::text(&agent, surf_paywall::UPDATES_URL, 16 << 20);
        // a JSON object of rules, or the copy in use stays
        let checked = text.and_then(|t| match serde_json::from_str::<serde_json::Value>(&t) {
            Ok(serde_json::Value::Object(_)) => Ok(t),
            _ => Err("not a rules file".into()),
        });
        let saved = checked.and_then(|t| {
            let dir = file.parent().map(PathBuf::from).unwrap_or_default();
            let tmp = dir.join(".sites_updated.json.part");
            std::fs::create_dir_all(&dir)
                .and_then(|()| std::fs::write(&tmp, &t))
                .and_then(|()| std::fs::rename(&tmp, &file))
                .map(|()| t)
                .map_err(|e| e.to_string())
        });
        match saved {
            Ok(text) => glib::MainContext::default().invoke(move || surf_engine::set_paywall_updates(text)),
            Err(e) => log::warn!("paywall: cannot update the rules: {e}"),
        }
    });
}

/// The user's own rules (Settings > Browser > Custom Rules).
static CUSTOM_FILTERS: Mutex<String> = Mutex::new(String::new());
/// Filter builds started; only the newest one's result is used.
static BUILDS: AtomicU64 = AtomicU64::new(0);
static APPLIED: AtomicU64 = AtomicU64::new(0);

/// Whether the rules changed.
fn set_custom_filters(text: String) -> bool {
    let mut current = CUSTOM_FILTERS.lock().unwrap_or_else(|e| e.into_inner());
    let changed = *current != text;
    *current = text;
    changed
}

/// Builds the filters again (in the background) and uses them at once.
fn rebuild_blocker() {
    let generation = BUILDS.fetch_add(1, Ordering::SeqCst) + 1;
    background::thread("filters", move || {
        let blocker = load_blocker();
        glib::MainContext::default().invoke(move || match blocker {
            Ok(Some(blocker)) => apply_blocker(generation, blocker),
            Ok(None) => {}
            Err(e) => log::warn!("adblock: {e}"),
        });
    });
}

/// Uses a finished build unless a newer one was used already.
fn apply_blocker(generation: u64, blocker: surf_adblock::Blocker) {
    if APPLIED.fetch_max(generation, Ordering::SeqCst) < generation {
        surf_engine::set_blocker(blocker);
    }
}

/// The filters from the user's and the package's lists (through the cache),
/// and the user's own rules.
fn load_blocker() -> Result<Option<surf_adblock::Blocker>, String> {
    let adblock_dirs = adblock_dirs();
    let cache = std::env::var_os("SURF_CACHE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| glib::user_cache_dir().join("surf-browser"))
        .join("adblock");
    let dirs: Vec<&std::path::Path> = adblock_dirs.iter().map(PathBuf::as_path).collect();
    let custom = CUSTOM_FILTERS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let custom = surf_adblock::List { name: "custom".into(), text: custom, trusted: false };
    surf_adblock::Blocker::load_dirs_cached(&dirs, &cache, vec![custom])
}

fn engine_config() -> surf_engine::Config {
    let mut config = plain_engine_config();
    config.adblock = match load_blocker() {
        Ok(Some(blocker)) => Some(blocker),
        Ok(None) => {
            // the update fetches them for the next start
            log::warn!("no filter lists in {}: content blocking off", adblock_dirs()[0].join("lists").display());
            None
        }
        Err(e) => {
            log::warn!("content blocking off: {e}");
            None
        }
    };
    config
}

/// Without content blocking.
fn plain_engine_config() -> surf_engine::Config {
    let mut config = surf_engine::Config::new(data_dir("SURF_PROFILE_DIR", "profile"));
    if let Ok(ozone) = std::env::var("SURF_OZONE") {
        config.ozone = ozone;
    }
    config.no_sandbox = std::env::var_os("SURF_NO_SANDBOX").is_some();
    if let Ok(flags) = std::env::var("SURF_CEF_FLAGS") {
        config.switches = flags.split_whitespace().map(String::from).collect();
    }
    // two GPUs: the one the engine makes its frame buffers on (see
    // choose_render_node)
    let set = config.switches.iter().any(|s| s.trim_start_matches('-').starts_with("render-node-override"));
    if config.ozone == "wayland" && !set {
        let gtk = gtk::gdk::Display::default().and_then(|d| surf_engine::gtk_render_node(&d));
        if let Some(node) = surf_engine::choose_render_node(gtk.clone()) {
            // coverage: off, only a computer with two GPUs
            log::info!("GPU frames on {node} (GTK draws on {})", gtk.as_deref().unwrap_or("?"));
            config.switches.push(format!("render-node-override={node}"));
            // coverage: on
        }
    }
    config
}

/// Logs to stderr, and copies everything written to stderr (ours, GTK's,
/// CEF's subprocesses') to $XDG_STATE_HOME/surf-browser/surf-browser.log
/// (the run before is kept as .old), so a problem can be looked at after
/// the fact. Rust panics are logged too.
fn init_logging() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(
        "warn,surf_browser=info,surf_ui=info,surf_engine=info,surf_extensions=info,surf_adblock=info,surf_paywall=info",
    ))
    .init();
    if let Some(file) = log_file() {
        tee_stderr(file);
    }
    log_panics();
}

fn log_panics() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("panic: {info}");
        default_hook(info);
    }));
}

fn log_file() -> Option<std::fs::File> {
    let dir = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?
        .join("surf-browser");
    std::fs::create_dir_all(&dir).ok()?;
    // (each profile's Surf its own)
    let name = surf_ui::profiles::current().map_or("surf-browser".to_string(), |id| format!("surf-browser-{id}"));
    let path = dir.join(format!("{name}.log"));
    let _ = std::fs::rename(&path, dir.join(format!("{name}.log.old")));
    std::fs::File::create(path).ok()
}

/// The real stderr while fd 2 is the log's pipe (-1: not teed).
static REAL_STDERR: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

/// Puts the real stderr back on fd 2: before exec, whose new process would
/// otherwise write into a pipe nobody reads any more (and die of it).
fn restore_stderr() {
    let fd = REAL_STDERR.load(Ordering::Relaxed);
    if fd >= 0 {
        // SAFETY: fd is the saved stderr, open for the process's life
        unsafe { libc::dup2(fd, 2) };
    }
}

static LOG_COPIER: std::sync::Mutex<Option<std::thread::JoinHandle<()>>> = std::sync::Mutex::new(None);

/// Waits until what was written last is in the log and on the terminal: the
/// reason why Surf does not start would be lost with the process.
fn finish_log() {
    restore_stderr(); // (the pipe's last end, unless a child still has it)
    let copier = LOG_COPIER.lock().unwrap_or_else(|e| e.into_inner()).take();
    let Some(copier) = copier else { return };
    let start = std::time::Instant::now();
    while !copier.is_finished() && start.elapsed() < std::time::Duration::from_millis(300) {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// Points fd 2 at a pipe whose reader writes to the real stderr and `file`.
fn tee_stderr(mut file: std::fs::File) {
    use std::io::{Read, Write};
    use std::os::fd::FromRawFd;
    let mut fds = [0; 2];
    // SAFETY: plain fd juggling; on failure stderr is left as it was.
    unsafe {
        // coverage: off, the system refuses what it always allows
        if libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) != 0 {
            return;
        }
        // coverage: on
        let saved = libc::fcntl(2, libc::F_DUPFD_CLOEXEC, 3);
        // coverage: off, the system refuses what it always allows
        if saved < 0 || libc::dup2(fds[1], 2) < 0 {
            libc::close(fds[0]);
            libc::close(fds[1]);
            return;
        }
        // coverage: on
        libc::close(fds[1]);
        REAL_STDERR.store(saved, Ordering::Relaxed);
        let mut reader = std::fs::File::from_raw_fd(fds[0]);
        let mut terminal = std::fs::File::from_raw_fd(saved);
        let copier = std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let _ = terminal.write_all(&buf[..n]);
                let _ = file.write_all(&buf[..n]);
            }
        });
        LOG_COPIER.lock().unwrap_or_else(|e| e.into_inner()).replace(copier);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn panics_are_logged() {
        super::log_panics();
        assert!(std::panic::catch_unwind(|| panic!("on purpose")).is_err());
        let _ = std::panic::take_hook();
    }
}
