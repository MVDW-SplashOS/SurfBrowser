//! Extensions in the interface: installing (from the Web Store's own
//! "Add to Chrome" button, or a folder), the Extensions
//! dialog, the toolbar buttons with their popups, and the restart banner.
//!
//! Changes take effect at once ([`loaded`] is what runs now). An older or
//! stock CEF loads extensions only at start-up: there every change asks for
//! a restart.

use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use serde_json::json;
use surf_engine::{StoreReply, StoreRequest, WebView};
use surf_extensions::{Extension, Registry, SiteAccess, Source};

/// Google's Picture-in-Picture extension: its button runs the browser's own
/// Picture-in-Picture.
const PIP_EXTENSION: &str = "hkgfoiooedgoejojocmhlaklaeopbecg";

/// The app action that restarts the browser (the app registers it).
pub const RESTART_ACTION: &str = "app.restart";

struct State {
    root: PathBuf,
    loaded: RefCell<Vec<Extension>>,
    restart: Cell<bool>,
    listeners: RefCell<Vec<Rc<dyn Fn()>>>,
}

thread_local! {
    static STATE: OnceCell<Rc<State>> = const { OnceCell::new() };
}

fn state() -> Rc<State> {
    STATE.with(|s| s.get().cloned()).expect("extensions::init first")
}

/// Before the engine starts: applies staged updates, removes uninstalled
/// extensions' files, and returns the folders Chromium should load.
pub fn init(root: &Path) -> Vec<PathBuf> {
    let registry = Registry::open(root);
    registry.prepare();
    let loaded: Vec<Extension> = registry.list().into_iter().filter(|e| e.enabled).collect();
    for e in &loaded {
        log::info!("extension {} {} ({})", e.manifest.name, e.manifest.version, e.id);
    }
    let paths = loaded.iter().map(|e| e.dir.clone()).collect();
    STATE.with(|s| {
        let _ = s.set(Rc::new(State {
            root: root.to_path_buf(),
            loaded: RefCell::new(loaded),
            restart: Cell::new(false),
            listeners: RefCell::new(Vec::new()),
        }));
    });
    paths
}

/// The extensions running in this session.
pub fn loaded() -> Vec<Extension> {
    state().loaded.borrow().clone()
}

/// The page an extension puts in place of the empty new tab (of several, the
/// last added).
pub fn new_tab_page() -> Option<String> {
    let loaded = loaded();
    let e = loaded.iter().rev().find(|e| e.manifest.new_tab.is_some())?;
    Some(e.url(e.manifest.new_tab.as_deref()?))
}

/// What the user can allow an extension that runs, and whether it is
/// (SplashOS's CEF): in private windows, user scripts.
#[derive(Default)]
struct Options {
    private: Option<bool>,
    user_scripts: Option<bool>,
}

fn options(id: &str) -> Options {
    let v = surf_engine::query_host(&json!({"type": "extension_options", "extension": id})).unwrap_or_default();
    Options { private: v["private"].as_bool(), user_scripts: v["user_scripts"].as_bool() }
}

/// The shortcuts extension `id` can have: (name, description, shortcut).
fn commands(id: &str) -> Vec<(String, String, String)> {
    let Some(browser) = crate::extension_host::any_browser() else { return Vec::new() };
    let v = surf_engine::query_host(&json!({"type": "commands", "browser": browser, "all": true})).unwrap_or_default();
    let mut out: Vec<(String, String, String)> = Vec::new();
    for c in v["commands"].as_array().into_iter().flatten().filter(|c| c["extension"] == id) {
        let text = |k: &str| c[k].as_str().unwrap_or_default().to_owned();
        if !out.iter().any(|(name, ..)| *name == text("name")) {
            out.push((text("name"), text("description"), text("shortcut")));
        }
    }
    out
}

/// A change waits for a restart (and the user did not close the banner).
pub fn restart_needed() -> bool {
    state().restart.get()
}

/// The user closed the banner: not asked again until the next change that
/// needs a restart.
pub(crate) fn restart_later() {
    state().restart.set(false);
    notify();
}

/// `f` runs when the installed or running set changes.
pub fn connect_changed(f: impl Fn() + 'static) {
    state().listeners.borrow_mut().push(Rc::new(f));
}

/// What changed about an extension, in the registry already.
enum Change {
    /// Added, switched on, or a newer version installed.
    Start,
    Stop,
    Remove,
}

/// Carries out a change now, or asks for a restart when the engine cannot.
fn changed(id: &str, change: Change) {
    let s = state();
    if !surf_engine::can_load_extensions() {
        s.restart.set(true);
        return notify();
    }
    let stop = |uninstall| {
        close_pages(id);
        surf_engine::unload_extension(id, uninstall);
        s.loaded.borrow_mut().retain(|e| e.id != id);
    };
    match change {
        Change::Start => {
            let registry = registry();
            if registry.has_update(id) {
                stop(false);
                registry.apply_update(id);
            }
            // in `loaded` once it runs (`extension_loaded`)
            if let Some(e) = registry.get(id)
                && !surf_engine::load_extension(&e.dir)
            {
                s.restart.set(true);
            }
        }
        Change::Stop => stop(false),
        Change::Remove => {
            stop(true);
            registry().delete_files(id);
        }
    }
    running_changed();
}

/// Tabs, popups and side panels of an extension that stops: their pages go
/// with it, as in Chrome.
fn close_pages(id: &str) {
    crate::extension_host::close_extension_pages(id);
}

/// The engine's answer to a start: `error` when it could not.
pub(crate) fn extension_loaded(path: &Path, error: Option<&str>) {
    let s = state();
    let Some(e) = registry().list().into_iter().find(|e| e.dir == path) else { return };
    if let Some(error) = error {
        log::warn!("extension {} ({}) does not start: {error}", e.manifest.name, e.id);
        if let Some(window) = crate::extension_host::front_window() {
            error_dialog(window.upcast_ref(), &format!("“{}” could not start", e.manifest.name), error);
        }
    } else if !e.enabled {
        // switched off again meanwhile
        surf_engine::unload_extension(&e.id, false);
    } else {
        log::info!("extension {} {} ({}) runs", e.manifest.name, e.manifest.version, e.id);
        let mut loaded = s.loaded.borrow_mut();
        loaded.retain(|l| l.id != e.id);
        loaded.push(e);
        // in the registry's order, as after a restart
        let order: Vec<String> = registry().list().into_iter().map(|e| e.id).collect();
        loaded.sort_by_key(|l| order.iter().position(|id| *id == l.id));
    }
    running_changed();
}

/// Toolbars, menus, shortcuts and the dialog follow the running set.
fn running_changed() {
    crate::devtools::extensions_changed();
    let toolbars: Vec<_> = PIN_LISTENERS.with_borrow(|l| l.clone());
    for f in toolbars {
        f();
    }
    let windows: Vec<gtk::Window> = CURRENT_TABS.with_borrow(|l| l.iter().filter_map(|(w, _)| w.upgrade()).collect());
    for w in windows {
        sync_shortcuts(&w);
    }
    notify();
}

fn notify() {
    let listeners: Vec<_> = state().listeners.borrow().clone();
    for f in listeners {
        f();
    }
}

fn registry() -> Registry {
    Registry::open(&state().root)
}

/// The Web Store's servers, through the same HTTP client as list updates.
fn fetch(url: &str) -> Result<Vec<u8>, String> {
    let agent =
        crate::http::agent(crate::http::Timeouts { connect: Some(20), whole: Some(300), ..Default::default() }, None);
    let response = crate::http::get(&agent, url, &[])?;
    let mut body = Vec::new();
    use std::io::Read;
    crate::http::reader(response).take(256 << 20).read_to_end(&mut body).map_err(|e| e.to_string())?;
    Ok(body)
}

/// Once a day, in the background: newer versions of Web Store extensions
/// are downloaded and used from the next start.
pub fn check_updates() {
    if std::env::var_os("SURF_NO_EXTENSION_UPDATES").is_some() {
        return;
    }
    let root = state().root.clone();
    if !Registry::open(&root).updates_due(std::time::SystemTime::now()) {
        return;
    }
    crate::background::thread("extension updates", move || {
        let updated = Registry::open(&root).check_updates(&fetch);
        if !updated.is_empty() {
            log::info!("extensions updated (used from the next start): {}", updated.join(", "));
        }
    });
}

// ---- installing ------------------------------------------------------------

/// The engine's store handler: the Web Store's install and remove buttons.
pub fn store_request(view: &WebView, request: StoreRequest, reply: StoreReply) {
    match request {
        StoreRequest::Install { id, name, .. } => install(view.upcast_ref(), &id, &name, move |ok| reply.finish(ok)),
        StoreRequest::Uninstall { id } => {
            let name = registry().get(&id).map(|e| e.manifest.name).unwrap_or(id.clone());
            confirm_remove(view.upcast_ref(), &id, &name, move |ok| reply.finish(ok));
        }
    }
}

fn error_dialog(parent: &gtk::Widget, heading: &str, body: &str) {
    let dialog = adw::AlertDialog::builder().heading(heading).body(body).build();
    dialog.add_response("close", "Close");
    dialog.present(Some(parent));
}

/// Downloads `id` from the Chrome Web Store, shows what it may do, and
/// installs it when the user agrees. `done(true)` once installed.
pub fn install(parent: &gtk::Widget, id: &str, name: &str, done: impl FnOnce(bool) + 'static) {
    install_with(parent, id, name, Import::No, done)
}

/// How an extension is added.
pub enum Import {
    /// The user asked for it: every failure is shown.
    No,
    /// Brought from another browser. `copy`: that browser's installed folder
    /// of it, added when the Web Store cannot give it (not there, or no
    /// connection). Without one, an extension the store does not have is
    /// passed over without a word (ones taken out of the store).
    From { copy: Option<std::path::PathBuf> },
}

/// Adds an unpacked extension (a developer's folder; loaded from there).
pub fn add_folder(parent: &gtk::Widget, path: &std::path::Path) -> bool {
    match registry().add_folder(path) {
        Ok(e) => {
            changed(&e.id, Change::Start);
            true
        }
        Err(e) => {
            error_dialog(parent, "Could not load the extension", &e);
            false
        }
    }
}

/// As `install`, also for an import (see [`Import`]).
pub fn install_with(parent: &gtk::Widget, id: &str, name: &str, import: Import, done: impl FnOnce(bool) + 'static) {
    let (skip_missing, copy) = match import {
        Import::No => (false, None),
        Import::From { copy } => (copy.is_none(), copy),
    };
    let label = if name.is_empty() { "the extension".to_string() } else { format!("“{name}”") };
    let waiting = adw::AlertDialog::builder()
        .heading(format!("Getting {label}…"))
        .body("Downloading it from the Chrome Web Store")
        .extra_child(&adw::Spinner::new())
        .build();
    waiting.add_response("cancel", "Cancel");
    let cancelled = Rc::new(Cell::new(false));
    let c = cancelled.clone();
    waiting.connect_response(None, move |_, _| c.set(true));
    waiting.present(Some(parent));

    let root = state().root.clone();
    let id = id.to_string();
    let task = gio::spawn_blocking(move || match (surf_extensions::stage(&root, &id, &fetch), copy) {
        (Err(e), Some(copy)) => {
            log::info!("{id} from the Web Store: {e}; adding the other browser's copy");
            surf_extensions::stage_folder(&root, &id, &copy)
        }
        (staged, _) => staged,
    });
    let parent = parent.clone();
    glib::spawn_future_local(async move {
        let staged = task.await.unwrap_or_else(|_| Err("the download stopped".into()));
        if cancelled.get() {
            if let Ok(s) = staged {
                s.discard();
            }
            return done(false);
        }
        waiting.force_close();
        let staged = match staged {
            Ok(s) => s,
            Err(e) => {
                if skip_missing && e == surf_extensions::NOT_IN_STORE {
                    log::info!("{label} is not in the Web Store: skipped");
                    return done(false);
                }
                error_dialog(&parent, &format!("Could not add {label}"), &e);
                return done(false);
            }
        };
        let m = &staged.manifest;
        let mut body = String::new();
        let warnings = m.warnings();
        if warnings.is_empty() {
            body.push_str("It needs no special permissions.");
        } else {
            body.push_str("It can:\n");
            for w in warnings {
                body.push_str(&format!("• {w}\n"));
            }
        }
        if !surf_engine::can_load_extensions() {
            body.push_str("\nThe browser restarts to start it.");
        }
        let ask = adw::AlertDialog::builder().heading(format!("Add “{}”?", m.name)).body(body.trim_end()).build();
        ask.add_responses(&[("cancel", "Cancel"), ("add", "Add Extension")]);
        ask.set_response_appearance("add", adw::ResponseAppearance::Suggested);
        ask.set_default_response(Some("add"));
        ask.set_close_response("cancel");
        let staged = RefCell::new(Some(staged));
        let done = RefCell::new(Some(done));
        let p = parent.clone();
        ask.connect_response(None, move |_, response| {
            let (Some(staged), Some(done)) = (staged.take(), done.take()) else { return };
            if response != "add" {
                staged.discard();
                return done(false);
            }
            let name = staged.manifest.name.clone();
            match registry().commit(staged) {
                Ok(e) => {
                    changed(&e.id, Change::Start);
                    done(true);
                }
                Err(e) => {
                    error_dialog(&p, &format!("Could not add “{name}”"), &e);
                    done(false);
                }
            }
        });
        ask.present(Some(&parent));
    });
}

fn confirm_remove(parent: &gtk::Widget, id: &str, name: &str, done: impl FnOnce(bool) + 'static) {
    let dialog = adw::AlertDialog::builder()
        .heading(format!("Remove “{name}”?"))
        .body("Its settings and data are removed too.")
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("remove", "Remove")]);
    dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
    dialog.set_close_response("cancel");
    let id = id.to_string();
    let done = RefCell::new(Some(done));
    dialog.connect_response(None, move |_, response| {
        let Some(done) = done.take() else { return };
        if response == "remove" && registry().remove(&id).is_ok() {
            changed(&id, Change::Remove);
            done(true);
        } else {
            done(false);
        }
    });
    dialog.present(Some(parent));
}

// ---- the Extensions dialog -------------------------------------------------

fn icon_image(e: &Extension, size: i32) -> gtk::Image {
    let image = match e.icon_path() {
        Some(path) => gtk::Image::from_file(path),
        None => gtk::Image::from_icon_name("application-x-addon-symbolic"),
    };
    image.set_pixel_size(size);
    image
}

/// The Extensions dialog. `open_tab` opens an address in a new tab.
pub fn manager(parent: &gtk::Widget, open_tab: Rc<dyn Fn(&str)>) {
    let page = adw::PreferencesPage::new();
    let installed = adw::PreferencesGroup::builder().title("Installed").build();
    let banner = adw::Banner::builder()
        .title("Restart the browser to finish the changes")
        .button_label("Restart")
        .action_name(RESTART_ACTION)
        .revealed(restart_needed())
        .build();
    page.add(&installed);

    let rows: Rc<RefCell<Vec<gtk::Widget>>> = Rc::default();
    let fill: Rc<dyn Fn()> = {
        let installed = installed.clone();
        let rows = rows.clone();
        let open_tab = open_tab.clone();
        let parent = parent.clone();
        let banner = banner.clone();
        Rc::new(move || {
            for row in rows.borrow_mut().drain(..) {
                installed.remove(&row);
            }
            banner.set_revealed(restart_needed());
            let list = registry().list();
            if list.is_empty() {
                let row = adw::ActionRow::builder()
                    .title("No Extensions")
                    .subtitle("Add them from the Chrome Web Store")
                    .build();
                installed.add(&row);
                rows.borrow_mut().push(row.upcast());
            }
            for e in list {
                let from = match &e.source {
                    Source::Store => String::new(),
                    Source::Folder(p) => format!(" · from {}", p.display()),
                };
                let row = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(&e.manifest.name))
                    .subtitle(glib::markup_escape_text(&format!("{}{from}", e.manifest.version)))
                    .build();
                row.add_prefix(&icon_image(&e, 32));
                if let Some(options) = &e.manifest.options_page {
                    let button = gtk::Button::builder()
                        .icon_name("emblem-system-symbolic")
                        .tooltip_text("Options")
                        .valign(gtk::Align::Center)
                        .css_classes(["flat"])
                        .sensitive(loaded().iter().any(|l| l.id == e.id))
                        .build();
                    let (o, url) = (open_tab.clone(), e.url(options));
                    button.connect_clicked(move |_| o(&url));
                    row.add_suffix(&button);
                }
                let running = loaded().iter().any(|l| l.id == e.id);
                let can = if running { options(&e.id) } else { Options::default() };
                if can.private.is_some() || can.user_scripts.is_some() || (running && !commands(&e.id).is_empty()) {
                    let button = gtk::Button::builder()
                        .icon_name("view-more-symbolic")
                        .tooltip_text("Permissions and Shortcuts")
                        .valign(gtk::Align::Center)
                        .css_classes(["flat"])
                        .build();
                    let (p, e) = (parent.clone(), e.clone());
                    button.connect_clicked(move |_| details(&p, &e));
                    row.add_suffix(&button);
                }
                let remove = gtk::Button::builder()
                    .icon_name("user-trash-symbolic")
                    .tooltip_text("Remove")
                    .valign(gtk::Align::Center)
                    .css_classes(["flat"])
                    .build();
                let (p, id, name) = (parent.clone(), e.id.clone(), e.manifest.name.clone());
                remove.connect_clicked(move |_| confirm_remove(&p, &id, &name, |_| {}));
                row.add_suffix(&remove);
                let switch = gtk::Switch::builder().active(e.enabled).valign(gtk::Align::Center).build();
                switch.update_property(&[gtk::accessible::Property::Label(&e.manifest.name)]);
                let id = e.id.clone();
                switch.connect_active_notify(move |s| {
                    if registry().set_enabled(&id, s.is_active()).is_ok() {
                        // the rows are made anew: not from inside the
                        // switch's own signal
                        let (id, change) = (id.clone(), if s.is_active() { Change::Start } else { Change::Stop });
                        glib::idle_add_local_once(move || changed(&id, change));
                    }
                });
                row.add_suffix(&switch);
                installed.add(&row);
                rows.borrow_mut().push(row.upcast());
            }
        })
    };
    fill();
    let f = Rc::downgrade(&fill);
    connect_changed(move || {
        if let Some(f) = f.upgrade() {
            f();
        }
    });

    let add = adw::PreferencesGroup::builder().title("Add Extensions").build();
    let store = adw::ActionRow::builder()
        .title("Chrome Web Store")
        .subtitle("Find extensions and add them with “Add to Chrome”")
        .activatable(true)
        .build();
    store.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
    let o = open_tab.clone();
    store.connect_activated(move |row| {
        o("https://chromewebstore.google.com/category/extensions");
        if let Some(d) = row.ancestor(adw::Dialog::static_type()).and_downcast::<adw::Dialog>() {
            d.close();
        }
    });
    add.add(&store);
    let folder = adw::ActionRow::builder()
        .title("Load from Folder…")
        .subtitle("An unpacked extension, for developers")
        .activatable(true)
        .build();
    let p = parent.clone();
    folder.connect_activated(move |_| {
        let chooser = gtk::FileDialog::builder().title("Extension Folder").modal(true).build();
        let p2 = p.clone();
        let window = p.root().and_downcast::<gtk::Window>();
        chooser.select_folder(window.as_ref(), None::<&gio::Cancellable>, move |result| {
            let Ok(dir) = result else { return };
            let Some(path) = dir.path() else { return };
            add_folder(&p2, &path);
        });
    });
    add.add(&folder);
    page.add(&add);

    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.add_top_bar(&crate::ui::closable(&banner, restart_later));
    view.set_content(Some(&page));
    let dialog = adw::Dialog::builder().title("Extensions").content_width(560).content_height(620).child(&view).build();
    // the rows follow the changes as long as the dialog is there
    dialog.connect_closed(move |_| {
        let _ = &fill;
    });
    dialog.present(Some(parent));
}

/// What an extension may do beyond its permissions, and its shortcuts.
fn details(parent: &gtk::Widget, e: &Extension) {
    let page = adw::PreferencesPage::new();
    let can = options(&e.id);
    let allow = adw::PreferencesGroup::builder().title("Allow").build();
    for (option, state, title, subtitle) in [
        (
            "private",
            can.private,
            "Run in private windows",
            "It can see what you do there, and may keep it. Never in Tor windows.",
        ),
        (
            "user_scripts",
            can.user_scripts,
            "Run user scripts",
            "Scripts you add to it change pages. Nobody checked them: add only those you trust.",
        ),
    ] {
        let Some(on) = state else { continue };
        let row = adw::SwitchRow::builder().title(title).subtitle(subtitle).active(on).build();
        let id = e.id.clone();
        row.connect_active_notify(move |r| {
            let m =
                json!({"type": "set_extension_option", "extension": id, "option": option, "enabled": r.is_active()});
            surf_engine::post_host_message(&m);
        });
        allow.add(&row);
    }
    if can.private.is_some() || can.user_scripts.is_some() {
        page.add(&allow);
    }
    let shortcuts = commands(&e.id);
    let group = adw::PreferencesGroup::builder().title("Keyboard Shortcuts").build();
    for (name, description, shortcut) in &shortcuts {
        // (only `_execute_action` may be without one)
        let title = if description.is_empty() { "Use the extension" } else { description };
        let row = adw::ActionRow::builder().title(glib::markup_escape_text(title)).activatable(true).build();
        let label = gtk::Label::builder().css_classes(["dim-label"]).build();
        let show = |label: &gtk::Label, shortcut: &str| {
            label.set_label(if shortcut.is_empty() { "Not set" } else { shortcut });
        };
        show(&label, shortcut);
        row.add_suffix(&label);
        let (id, name) = (e.id.clone(), name.clone());
        row.connect_activated(move |row| {
            let (id, name, label) = (id.clone(), name.clone(), label.clone());
            ask_shortcut(row.upcast_ref(), &row.title(), move |shortcut| {
                show(&label, &shortcut);
                surf_engine::post_host_message(
                    &json!({"type": "set_shortcut", "extension": id, "name": name, "shortcut": shortcut}),
                );
                let windows: Vec<gtk::Window> =
                    CURRENT_TABS.with_borrow(|l| l.iter().filter_map(|(w, _)| w.upgrade()).collect());
                for w in windows {
                    sync_shortcuts(&w);
                }
            });
        });
        group.add(&row);
    }
    if !shortcuts.is_empty() {
        page.add(&group);
    }
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&page));
    let dialog = adw::Dialog::builder()
        .title(&e.manifest.name)
        .content_width(460)
        .content_height(if shortcuts.is_empty() { 260 } else { 480 })
        .child(&view)
        .build();
    dialog.present(Some(parent));
}

/// Asks for a key combination; `set` gets it as Chrome writes it
/// ("Ctrl+Shift+Y", "" for none).
fn ask_shortcut(parent: &gtk::Widget, title: &str, set: impl Fn(String) + 'static) {
    let dialog = adw::AlertDialog::builder()
        .heading(title)
        .body("Press the new keys, with Ctrl or Alt.\nBackspace removes the shortcut, Escape cancels.")
        .build();
    dialog.add_response("cancel", "Cancel");
    dialog.set_close_response("cancel");
    let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
    let d = dialog.downgrade();
    keys.connect_key_pressed(move |_, key, _, state| {
        let Some(d) = d.upgrade() else { return glib::Propagation::Proceed };
        let found = match key {
            gdk::Key::Escape | gdk::Key::Tab | gdk::Key::ISO_Left_Tab => return glib::Propagation::Proceed,
            gdk::Key::BackSpace => Some(String::new()),
            _ => chrome_shortcut(key, state),
        };
        if let Some(shortcut) = found {
            set(shortcut);
            d.close();
        }
        glib::Propagation::Stop
    });
    dialog.add_controller(keys);
    dialog.present(Some(parent));
}

/// Pressed keys as Chrome writes a shortcut; None for what it does not
/// accept (no Ctrl or Alt, both of them, or a key it has no name for).
fn chrome_shortcut(key: gdk::Key, state: gdk::ModifierType) -> Option<String> {
    let has = |m| state.contains(m);
    let (ctrl, alt) = (has(gdk::ModifierType::CONTROL_MASK), has(gdk::ModifierType::ALT_MASK));
    if ctrl == alt {
        return None;
    }
    let name = key.to_upper().name()?;
    let key = match name.as_str() {
        k if k.len() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric()) => k,
        "comma" => "Comma",
        "period" => "Period",
        "space" => "Space",
        "Page_Up" => "PageUp",
        "Page_Down" => "PageDown",
        k @ ("Home" | "End" | "Insert" | "Delete" | "Up" | "Down" | "Left" | "Right") => k,
        _ => return None,
    };
    let shift = if has(gdk::ModifierType::SHIFT_MASK) { "Shift+" } else { "" };
    Some(format!("{}+{shift}{key}", if ctrl { "Ctrl" } else { "Alt" }))
}

// ---- toolbar ---------------------------------------------------------------

type CurrentTab = Rc<dyn Fn() -> Option<WebView>>;

thread_local! {
    /// Each browser window's page in front, for its toolbar buttons.
    static CURRENT_TABS: RefCell<Vec<(glib::WeakRef<gtk::Window>, CurrentTab)>> = const { RefCell::new(Vec::new()) };
}

/// Tells the toolbar buttons in `window` which page is in front there.
pub fn set_current_tab_source(window: &gtk::Window, current: impl Fn() -> Option<WebView> + 'static) {
    CURRENT_TABS.with_borrow_mut(|l| {
        l.retain(|(w, _)| w.upgrade().is_some());
        l.push((window.downgrade(), Rc::new(current)));
    });
}

/// The page in front in the window of `widget`.
fn current_tab(widget: &gtk::Widget) -> Option<WebView> {
    let window = widget.root().and_downcast::<gtk::Window>()?;
    let current = CURRENT_TABS
        .with_borrow(|l| l.iter().find(|(w, _)| w.upgrade().as_ref() == Some(&window)).map(|(_, c)| c.clone()))?;
    current()
}

/// What clicking an extension's toolbar action does, given the widget its
/// popup hangs from.
fn action_handler(e: &Extension, open_tab: Rc<dyn Fn(&str)>) -> Rc<dyn Fn(&gtk::Widget)> {
    if e.id != PIP_EXTENSION {
        // SplashOS's CEF knows the button's state now (the extension may
        // have changed its popup); a stock one falls through
        let (id, fallback) = (e.id.clone(), action_handler_from_manifest(e, open_tab));
        return Rc::new(move |w| {
            if let Some(view) = current_tab(w)
                && let Some(state) = action_state(&id, &view)
            {
                match state.popup.as_deref() {
                    Some(url) => show_popup(w, url),
                    // sidePanel.setPanelBehavior({openPanelOnActionClick})
                    None if toggle_side_panel(w, &id, &view) => {}
                    None => {
                        view.run_extension_action(&id);
                    }
                }
                return;
            }
            fallback(w);
        });
    }
    action_handler_from_manifest(e, open_tab)
}

/// What the manifest says a click does (a stock CEF).
fn action_handler_from_manifest(e: &Extension, open_tab: Rc<dyn Fn(&str)>) -> Rc<dyn Fn(&gtk::Widget)> {
    let action = e.manifest.action.clone().unwrap_or_default();
    if let Some(popup) = action.popup {
        let url = e.url(&popup);
        return Rc::new(move |w| show_popup(w, &url));
    }
    if e.id == PIP_EXTENSION {
        // it acts on Chrome's current tab, which CEF pages are not; the
        // browser does the same itself
        return Rc::new(|w| {
            let _ = w.activate_action("win.picture-in-picture", None);
        });
    }
    // Chrome tells the extension about the click (action.onClicked) with the
    // current tab; SplashOS's CEF can (see surf_engine::extension_tabs)
    let (id, name, options) =
        (e.id.clone(), e.manifest.name.clone(), e.manifest.options_page.clone().map(|o| e.url(&o)));
    Rc::new(move |w| {
        if current_tab(w).is_some_and(|view| view.run_extension_action(&id)) {
            return;
        }
        let dialog = adw::AlertDialog::builder()
            .heading(format!("“{name}” Has No Menu Here"))
            .body(
                "This extension’s button acts on the current tab, which this build of SurfBrowser’s engine \
                 cannot offer. Its work on pages (content scripts) still runs.",
            )
            .build();
        dialog.add_response("close", "Close");
        if options.is_some() {
            dialog.add_response("options", "Options");
        }
        let (o, options) = (open_tab.clone(), options.clone());
        dialog.connect_response(Some("options"), move |_, _| {
            if let Some(url) = &options {
                o(url);
            }
        });
        dialog.present(Some(w));
    })
}

/// A pinned toolbar button, redrawn when its extension changes it.
struct ActionButton {
    button: glib::WeakRef<gtk::Button>,
    extension: String,
    title: String,
    icon: gtk::Image,
    /// The manifest's icon, for when the extension stops setting its own.
    default_icon: Extension,
    badge: gtk::Label,
}

thread_local! {
    static ACTION_BUTTONS: RefCell<Vec<ActionButton>> = const { RefCell::new(Vec::new()) };
    static MENU_BUTTONS: RefCell<Vec<glib::WeakRef<gtk::MenuButton>>> = const { RefCell::new(Vec::new()) };
}

/// What an extension's button shows for a tab (SplashOS's CEF).
struct ActionState {
    title: String,
    badge: String,
    badge_background: Option<String>,
    badge_text_color: Option<String>,
    enabled: bool,
    popup: Option<String>,
    icon: Option<gdk::Texture>,
}

fn action_state(extension: &str, view: &WebView) -> Option<ActionState> {
    let browser = view.browser_id()?;
    let v = surf_engine::query_host(
        &serde_json::json!({"type": "action_state", "extension": extension, "browser": browser}),
    )?;
    let text = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_owned();
    v.get("enabled")?;
    let color = |k: &str, has: &str| v.get(has).and_then(|x| x.as_bool()).unwrap_or(false).then(|| text(k));
    let icon = v.get("icon_png").and_then(|x| x.as_str()).and_then(|b64| {
        use base64::Engine;
        let png = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
        gdk::Texture::from_bytes(&glib::Bytes::from_owned(png)).ok()
    });
    Some(ActionState {
        title: text("title"),
        badge: text("badge"),
        badge_background: color("badge_background", "has_badge_background"),
        badge_text_color: color("badge_text_color", "has_badge_text_color"),
        enabled: v.get("enabled").and_then(|x| x.as_bool()).unwrap_or(true),
        popup: Some(text("popup")).filter(|p| !p.is_empty()),
        icon,
    })
}

/// "#rrggbbaa" as Pango's "#rrggbb" (badges are opaque); None for anything
/// else.
fn pango_color(hex: &str) -> Option<String> {
    let h = hex.strip_prefix('#').filter(|h| h.len() == 8 && h.chars().all(|c| c.is_ascii_hexdigit()))?;
    Some(format!("#{}", &h[..6]))
}

fn refresh_button(button: &gtk::Button) {
    ACTION_BUTTONS.with_borrow(|l| {
        let Some(entry) = l.iter().find(|b| b.button.upgrade().as_ref() == Some(button)) else { return };
        let state = current_tab(button.upcast_ref()).and_then(|v| action_state(&entry.extension, &v));
        let Some(state) = state else {
            entry.badge.set_visible(false);
            return;
        };
        let title = if state.title.is_empty() { &entry.title } else { &state.title };
        button.set_tooltip_text(Some(title));
        // (a screen reader would only say the badge)
        button.update_property(&[gtk::accessible::Property::Label(title)]);
        log::debug!(
            "{}: badge {:?}, popup {:?}, icon {}",
            entry.extension,
            state.badge,
            state.popup,
            state.icon.is_some()
        );
        match &state.icon {
            Some(texture) => entry.icon.set_paintable(Some(texture)),
            None => {
                let default = action_icon(&entry.default_icon, 16);
                match default.paintable() {
                    Some(p) => entry.icon.set_paintable(Some(&p)),
                    None => entry.icon.set_icon_name(default.icon_name().as_deref()),
                }
            }
        }
        button.set_opacity(if state.enabled { 1.0 } else { 0.5 });
        entry.badge.set_visible(!state.badge.is_empty());
        if !state.badge.is_empty() {
            let bg = state.badge_background.as_deref().and_then(pango_color).unwrap_or_else(|| "#555555".into());
            let fg = state.badge_text_color.as_deref().and_then(pango_color).unwrap_or_else(|| "#ffffff".into());
            let markup = format!(
                "<span background=\"{bg}\" foreground=\"{fg}\" size=\"x-small\" weight=\"bold\"> {} </span>",
                glib::markup_escape_text(&state.badge)
            );
            entry.badge.set_markup(&markup);
        }
    });
}

/// Redraws the buttons of `extension` (all with None), as the extension or
/// the tab in front changed.
pub fn refresh_actions(extension: Option<&str>) {
    let buttons: Vec<gtk::Button> = ACTION_BUTTONS.with_borrow(|l| {
        l.iter().filter(|b| extension.is_none_or(|e| e == b.extension)).filter_map(|b| b.button.upgrade()).collect()
    });
    for b in buttons {
        refresh_button(&b);
    }
}

/// action.openPopup: the extension's popup from its button in `window` (or
/// from the extensions menu when it is not pinned).
pub fn open_popup(window: &gtk::Window, extension: &str) -> Result<(), String> {
    let in_window = |w: &gtk::Widget| w.root().and_downcast::<gtk::Window>().as_ref() == Some(window) && w.is_mapped();
    let anchor: Option<gtk::Widget> = ACTION_BUTTONS
        .with_borrow(|l| {
            l.iter()
                .filter(|b| b.extension == extension)
                .filter_map(|b| b.button.upgrade())
                .find(|b| in_window(b.upcast_ref()))
                .map(|b| b.upcast())
        })
        .or_else(|| {
            MENU_BUTTONS.with_borrow(|l| {
                l.iter().filter_map(|b| b.upgrade()).find(|b| in_window(b.upcast_ref())).map(|b| b.upcast())
            })
        });
    let anchor = anchor.ok_or("The browser window has no extension buttons")?;
    let state_popup = current_tab(&anchor).and_then(|v| action_state(extension, &v)).and_then(|s| s.popup);
    let manifest_popup = || {
        let e = loaded().into_iter().find(|e| e.id == extension)?;
        e.manifest.action.as_ref()?.popup.as_ref().map(|p| e.url(p))
    };
    let url = state_popup.or_else(manifest_popup).ok_or("The extension has no popup")?;
    show_popup(&anchor, &url);
    Ok(())
}

fn action_icon(e: &Extension, size: i32) -> gtk::Image {
    let action = e.manifest.action.clone().unwrap_or_default();
    let icon = action
        .icon
        .as_deref()
        .map(|i| e.dir.join(i.trim_start_matches('/')))
        .filter(|p| p.is_file())
        .or_else(|| e.icon_path());
    let image = match icon {
        Some(path) => gtk::Image::from_file(path),
        None => gtk::Image::from_icon_name("application-x-addon-symbolic"),
    };
    image.set_pixel_size(size);
    image
}

fn action_title(e: &Extension) -> String {
    let title = e.manifest.action.as_ref().map(|a| a.title.clone()).unwrap_or_default();
    if e.id == PIP_EXTENSION {
        "Picture-in-Picture (Alt+P)".into()
    } else if title.is_empty() {
        e.manifest.name.clone()
    } else {
        title
    }
}

thread_local! {
    static PIN_LISTENERS: RefCell<Vec<Rc<dyn Fn()>>> = const { RefCell::new(Vec::new()) };
}

fn set_pinned(id: &str, pinned: bool) {
    if let Err(e) = registry().set_pinned(id, pinned) {
        log::warn!("extension {id}: {e}");
    }
    let listeners: Vec<_> = PIN_LISTENERS.with_borrow(|l| l.clone());
    for f in listeners {
        f();
    }
}

/// The toolbar's extension area: a button for each pinned extension, then
/// the extensions menu (all running extensions, each with a pin). Pinning
/// takes effect at once, in every window.
/// (`private`: for a private window, with the extensions allowed there).
pub fn toolbar(open_tab: Rc<dyn Fn(&str)>, manage: Rc<dyn Fn()>, private: bool) -> gtk::Box {
    let row = gtk::Box::builder().spacing(2).build();
    let fill: Rc<dyn Fn()> = {
        let row = row.downgrade();
        Rc::new(move || {
            let Some(row) = row.upgrade() else { return };
            while let Some(c) = row.first_child() {
                row.remove(&c);
            }
            let loaded: Vec<Extension> =
                loaded().into_iter().filter(|e| !private || options(&e.id).private == Some(true)).collect();
            let registry = registry();
            for e in loaded.iter().filter(|e| e.manifest.action.is_some() && registry.is_pinned(&e.id)) {
                row.append(&pinned_button(e, open_tab.clone(), manage.clone()));
            }
            if !loaded.is_empty() {
                row.append(&extensions_menu(loaded, open_tab.clone(), manage.clone()));
            }
        })
    };
    fill();
    PIN_LISTENERS.with_borrow_mut(|l| l.push(fill));
    row
}

fn pinned_button(e: &Extension, open_tab: Rc<dyn Fn(&str)>, manage: Rc<dyn Fn()>) -> gtk::Button {
    let icon = action_icon(e, 16);
    let badge = gtk::Label::builder()
        .halign(gtk::Align::End)
        .valign(gtk::Align::End)
        .css_classes(["extension-badge"])
        .visible(false)
        .can_target(false)
        .build();
    let face = gtk::Overlay::builder().child(&icon).build();
    face.add_overlay(&badge);
    let button = gtk::Button::builder().child(&face).tooltip_text(action_title(e)).css_classes(["flat"]).build();
    if e.id != PIP_EXTENSION {
        ACTION_BUTTONS.with_borrow_mut(|l| {
            l.retain(|b| b.button.upgrade().is_some());
            l.push(ActionButton {
                button: button.downgrade(),
                extension: e.id.clone(),
                title: action_title(e),
                icon: icon.clone(),
                default_icon: e.clone(),
                badge,
            });
        });
        let b = button.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(b) = b.upgrade() {
                refresh_button(&b);
            }
        });
    }
    if e.id == PIP_EXTENSION {
        // greyed out while the tab has no video
        button.set_action_name(Some("win.picture-in-picture"));
    } else {
        let run = action_handler(e, open_tab.clone());
        button.connect_clicked(move |b| run(b.upcast_ref()));
    }
    // right click: options, unpin, manage
    let click = gtk::GestureClick::builder().button(3).build();
    let ext = e.clone();
    click.connect_pressed(move |g, _, x, y| {
        let Some(button) = g.widget() else { return };
        extension_menu(&button, x, y, &ext, open_tab.clone(), manage.clone());
    });
    button.add_controller(click);
    button
}

/// The puzzle piece: every running extension, by what it may do with the page
/// in front (as Chrome's menu); click to use it, pin to keep it on the
/// toolbar.
fn extensions_menu(running: Vec<Extension>, open_tab: Rc<dyn Fn(&str)>, manage: Rc<dyn Fn()>) -> gtk::MenuButton {
    let button = gtk::MenuButton::builder()
        .icon_name("application-x-addon-symbolic")
        .tooltip_text("Extensions")
        .css_classes(["flat"])
        .build();
    MENU_BUTTONS.with_borrow_mut(|l| {
        l.retain(|b| b.upgrade().is_some());
        l.push(button.downgrade());
    });
    // made anew each time it opens: the sections follow the page
    button.set_create_popup_func(move |button| {
        button.set_popover(Some(&menu_popover(button, &running, open_tab.clone(), manage.clone())));
    });
    button
}

/// The heading of a section and what it says, for a page of `site` (None: a
/// page closed to extensions).
fn section_words(access: SiteAccess, site: Option<&str>) -> (&'static str, String) {
    match (access, site) {
        (SiteAccess::Granted, site) => ("Has Access", format!("Can read and change {}", site.unwrap_or("this page"))),
        (SiteAccess::Requested, site) => {
            ("Access Requested", format!("Ask to see {} when you use them", site.unwrap_or("this page")))
        }
        (SiteAccess::None, Some(site)) => ("No Access", format!("Cannot read or change {site}")),
        (SiteAccess::None, None) => ("No Access", "This page is closed to extensions".into()),
    }
}

fn menu_popover(
    button: &gtk::MenuButton,
    running: &[Extension],
    open_tab: Rc<dyn Fn(&str)>,
    manage: Rc<dyn Fn()>,
) -> gtk::Popover {
    let content = crate::ui::popover_content(320);
    let popover = gtk::Popover::builder().child(&content).build();
    let view = current_tab(button.upcast_ref());
    let url = view.as_ref().map(|v| v.uri()).unwrap_or_default();
    let site = surf_extensions::access::is_open(&url)
        .then(|| surf_engine::site_of(&url).unwrap_or_else(|| "this page".to_owned()));
    let access: Vec<SiteAccess> =
        running.iter().map(|e| e.manifest.site_access(&url, || surf_engine::granted_hosts(&e.id))).collect();
    let registry = registry();

    let sections = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
    for kind in [SiteAccess::Granted, SiteAccess::Requested, SiteAccess::None] {
        let mut members = running.iter().zip(&access).filter(|(_, a)| **a == kind).map(|(e, _)| e).peekable();
        if members.peek().is_none() {
            continue;
        }
        let (title, words) = section_words(kind, site.as_deref());
        let title = gtk::Label::builder().label(title).xalign(0.0).css_classes(["heading"]).build();
        let words = gtk::Label::builder()
            .label(words)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            // (no wider than the menu for a long site)
            .max_width_chars(1)
            .hexpand(true)
            .css_classes(["caption", "dim-label"])
            .build();
        let heading = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .margin_start(10)
            .margin_end(10)
            .margin_bottom(4)
            .build();
        heading.append(&title);
        heading.append(&words);
        let section = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .accessible_role(gtk::AccessibleRole::Group)
            .build();
        section.update_relation(&[
            gtk::accessible::Relation::LabelledBy(&[title.upcast_ref()]),
            gtk::accessible::Relation::DescribedBy(&[words.upcast_ref()]),
        ]);
        section.append(&heading);
        for e in members {
            let icon = view.as_ref().and_then(|v| action_state(&e.id, v)).and_then(|s| s.icon);
            section.append(&menu_row(button, &popover, e, icon, registry.is_pinned(&e.id), open_tab.clone()));
        }
        sections.append(&section);
    }
    // many extensions scroll; the way to manage them stays
    let scrolled = gtk::ScrolledWindow::builder()
        .child(&sections)
        .hscrollbar_policy(gtk::PolicyType::Never)
        // (beside the pins, not over them)
        .overlay_scrolling(false)
        .propagate_natural_height(true)
        .max_content_height(480)
        .build();
    content.append(&scrolled);
    content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    let manage_button = gtk::Button::builder().label("Manage Extensions").css_classes(["flat"]).build();
    if let Some(l) = manage_button.child().and_downcast::<gtk::Label>() {
        l.set_xalign(0.0);
    }
    let p = popover.downgrade();
    manage_button.connect_clicked(move |_| {
        if let Some(p) = p.upgrade() {
            p.popdown();
        }
        manage();
    });
    content.append(&manage_button);
    popover
}

/// An extension in the menu, with the icon it set for the tab in front
/// (`icon`), as on its toolbar button.
fn menu_row(
    button: &gtk::MenuButton,
    popover: &gtk::Popover,
    e: &Extension,
    icon: Option<gdk::Texture>,
    pinned: bool,
    open_tab: Rc<dyn Fn(&str)>,
) -> gtk::Box {
    let row = gtk::Box::builder().spacing(4).build();
    let content = gtk::Box::builder().spacing(8).build();
    let image = action_icon(e, 16);
    if let Some(texture) = &icon {
        image.set_paintable(Some(texture));
    }
    content.append(&image);
    content.append(
        &gtk::Label::builder()
            .label(&e.manifest.name)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .xalign(0.0)
            .hexpand(true)
            // (a button's label is bold, as the sections' headings are)
            .css_classes(["body"])
            .build(),
    );
    if e.manifest.action.is_none() {
        // nothing to click or pin, but it may see the page all the same
        // (as far in as the others' buttons have it)
        content.set_margin_start(10);
        content.set_margin_end(10);
        content.set_margin_top(9);
        content.set_margin_bottom(9);
        content.set_tooltip_text(Some("Works without a button"));
        row.append(&content);
        return row;
    }
    let open = gtk::Button::builder()
        .child(&content)
        .tooltip_text(action_title(e))
        .css_classes(["flat"])
        .hexpand(true)
        .build();
    let run = action_handler(e, open_tab);
    let (b, p) = (button.downgrade(), popover.downgrade());
    open.connect_clicked(move |_| {
        if let Some(p) = p.upgrade() {
            p.popdown();
        }
        // a popup hangs from the menu button, once the menu has gone
        // (opened at once, the closing menu took it along)
        let (b, run) = (b.clone(), run.clone());
        glib::idle_add_local_once(move || {
            if let Some(b) = b.upgrade() {
                run(b.upcast_ref());
            }
        });
    });
    let pin = gtk::ToggleButton::builder()
        .icon_name("view-pin-symbolic")
        .active(pinned)
        .tooltip_text(if pinned { "Unpin" } else { "Pin to Toolbar" })
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    let (id, p) = (e.id.clone(), popover.downgrade());
    pin.connect_toggled(move |t| {
        let (id, active) = (id.clone(), t.is_active());
        if let Some(p) = p.upgrade() {
            p.popdown();
        }
        // the menu is rebuilt: not from inside its own signal
        glib::idle_add_local_once(move || set_pinned(&id, active));
    });
    row.append(&open);
    row.append(&pin);
    row
}

fn extension_menu(
    button: &gtk::Widget,
    x: f64,
    y: f64,
    e: &Extension,
    open_tab: Rc<dyn Fn(&str)>,
    manage: Rc<dyn Fn()>,
) {
    let model = gio::Menu::new();
    let actions = gio::SimpleActionGroup::new();
    let add = |label: &str, name: &str, f: Box<dyn Fn()>| {
        let action = gio::SimpleAction::new(name, None);
        action.connect_activate(move |_, _| f());
        actions.add_action(&action);
        model.append(Some(label), Some(&format!("ext.{name}")));
    };
    if let Some(options) = &e.manifest.options_page {
        let url = e.url(options);
        add("Options", "options", Box::new(move || open_tab(&url)));
    }
    if let Some(view) = current_tab(button)
        && crate::side_panel::state(&e.id, &view).is_some_and(|s| s.url.is_some())
        && let Some(window) = button.root().and_downcast::<gtk::Window>()
        && let Some(w) = crate::extension_host::window_of(&window)
    {
        let id = e.id.clone();
        add("Open Side Panel", "side-panel", Box::new(move || w.open_side_panel(&id, None)));
    }
    let id = e.id.clone();
    add(
        "Unpin",
        "unpin",
        Box::new(move || {
            let id = id.clone();
            glib::idle_add_local_once(move || set_pinned(&id, false));
        }),
    );
    add("Manage Extensions", "manage", Box::new(move || manage()));
    let popover = gtk::PopoverMenu::from_model(Some(&model));
    popover.insert_action_group("ext", Some(&actions));
    crate::ui::popup_at(&popover, button.upcast_ref(), x, y);
}

/// Chrome sizes a popup to its page, from 25×25 up to 800×600.
const POPUP_MIN: (i32, i32) = (25, 25);
const POPUP_MAX: (i32, i32) = (800, 600);

fn show_popup(button: &gtk::Widget, url: &str) {
    // from the button inside a menu button: that closes any popover of its
    // own but its menu (the popup lasted a frame)
    let inner = button.downcast_ref::<gtk::MenuButton>().and_then(|b| b.first_child());
    let button = inner.as_ref().unwrap_or(button);
    log::debug!("extension popup {url} on {}", button.type_().name());
    let view = WebView::new();
    // to the extension, the tab in front stays the current tab
    view.hide_from_extensions();
    crate::extension_host::open_links_in_tabs(&view);
    // the popup's size is what the page asks for, held by this box: the
    // view itself would ask for the size of the frame it drew last
    let frame = gtk::ScrolledWindow::builder()
        .child(&view)
        .hscrollbar_policy(gtk::PolicyType::External)
        .vscrollbar_policy(gtk::PolicyType::External)
        .width_request(POPUP_MIN.0)
        .height_request(POPUP_MIN.1)
        .build();
    // the page fills the popup, as in Chrome (no popover padding around it)
    static STYLED: std::sync::Once = std::sync::Once::new();
    STYLED.call_once(|| crate::ui::style("popover.extension-popup > contents { padding: 0; }"));
    let popover = gtk::Popover::builder().child(&frame).css_classes(["extension-popup"]).build();
    crate::ui::hang_from(&popover, button);
    // shown once the page has its size and has drawn at it: before, the
    // popup grew from a dot and showed stretched frames
    popover.set_opacity(0.0);
    // nor does the button's tooltip cover it (the extension may change the
    // button meanwhile, which turns the tooltip on again)
    button.set_has_tooltip(false);
    let no_tooltip = button.connect_has_tooltip_notify(|b| {
        if b.has_tooltip() {
            b.set_has_tooltip(false);
        }
    });
    // sized by its page as in Chrome: Blink lays it out at the least size
    // and measures it (FrameViewAutoSizeInfo), following it while open;
    // the box takes that size
    view.set_auto_resize(POPUP_MIN, POPUP_MAX);
    let sized = Rc::new(Cell::new(false));
    let (held, got) = (frame.downgrade(), sized.clone());
    view.connect_closure(
        "auto-resized",
        false,
        glib::closure_local!(move |_: WebView, w: i32, h: i32| {
            if let Some(frame) = held.upgrade() {
                log::debug!("extension popup: {w}x{h}");
                frame.set_size_request(w, h);
                got.set(true);
            }
        }),
    );
    // shown, as Chrome does, once the page has loaded and has its size (and
    // a frame drawn at it); at the latest after 1.5s
    let (weak, pop, started) = (view.downgrade(), popover.downgrade(), std::time::Instant::now());
    glib::timeout_add_local(Duration::from_millis(16), move || {
        let (Some(view), Some(p)) = (weak.upgrade(), pop.upgrade()) else { return glib::ControlFlow::Break };
        let ready = sized.get() && !view.is_loading();
        if !ready && started.elapsed() < Duration::from_millis(1500) {
            return glib::ControlFlow::Continue;
        }
        glib::timeout_add_local_once(Duration::from_millis(32), move || p.set_opacity(1.0));
        log::debug!("extension popup: shown after {:?}", started.elapsed());
        glib::ControlFlow::Break
    });
    // window.close() in the popup closes it
    let p = popover.downgrade();
    view.connect_closed(move |_| {
        if let Some(p) = p.upgrade() {
            p.popdown();
        }
    });
    let v = view.downgrade();
    let (b, no_tooltip) = (button.downgrade(), RefCell::new(Some(no_tooltip)));
    popover.connect_closed(move |_| {
        log::debug!("extension popup closed");
        if let Some(view) = v.upgrade() {
            view.close();
        }
        if let (Some(b), Some(id)) = (b.upgrade(), no_tooltip.take()) {
            b.disconnect(id);
            b.set_has_tooltip(b.tooltip_text().is_some());
        }
    });
    // Escape closes it, as in Chrome (the page would keep the key)
    let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
    let p = popover.downgrade();
    keys.connect_key_pressed(move |_, key, _, _| match (key, p.upgrade()) {
        (gdk::Key::Escape, Some(p)) => {
            p.popdown();
            glib::Propagation::Stop
        }
        _ => glib::Propagation::Proceed,
    });
    popover.add_controller(keys);
    view.load_uri(url);
    popover.popup();
    view.grab_focus();
}

/// Turns a Chromium shortcut ("Ctrl+Shift+Y", "Alt+Comma") into a GTK
/// trigger.
fn gtk_trigger(shortcut: &str) -> Option<gtk::ShortcutTrigger> {
    gtk::ShortcutTrigger::parse_string(&gtk_accel(shortcut)?)
}

fn gtk_accel(shortcut: &str) -> Option<String> {
    let mut accel = String::new();
    let mut key = None;
    for part in shortcut.split('+') {
        match part {
            "Ctrl" | "MacCtrl" => accel.push_str("<Control>"),
            "Alt" => accel.push_str("<Alt>"),
            "Shift" => accel.push_str("<Shift>"),
            "Command" | "Search" => accel.push_str("<Super>"),
            k => {
                key = Some(match k {
                    "Comma" => "comma".to_owned(),
                    "Period" => "period".to_owned(),
                    "Space" => "space".to_owned(),
                    "Tab" => "Tab".to_owned(),
                    "Insert" | "Ins" => "Insert".to_owned(),
                    "Delete" | "Del" => "Delete".to_owned(),
                    "PageUp" => "Page_Up".to_owned(),
                    "PageDown" => "Page_Down".to_owned(),
                    "MediaNextTrack" => "AudioNext".to_owned(),
                    "MediaPrevTrack" => "AudioPrev".to_owned(),
                    "MediaPlayPause" => "AudioPlay".to_owned(),
                    "MediaStop" => "AudioStop".to_owned(),
                    // letters, digits, Home, End, Up, Down, Left, Right
                    k if k.len() == 1 => k.to_lowercase(),
                    k => k.to_owned(),
                })
            }
        }
    }
    Some(format!("{accel}{}", key?))
}

const SHORTCUTS: &str = "extension-shortcuts";

/// Gives `window` the keyboard shortcuts of the extensions' "commands"
/// (as they are now: the user can change them in CEF's prefs, extensions
/// can come and go). Needs SplashOS's CEF.
pub fn sync_shortcuts(window: &gtk::Window) {
    let Some(view) = current_tab(window.upcast_ref()) else { return };
    let Some(browser) = view.browser_id() else { return };
    let Some(answer) = surf_engine::query_host(&serde_json::json!({"type": "commands", "browser": browser})) else {
        return;
    };
    let controllers = window.observe_controllers();
    for i in (0..controllers.n_items()).rev() {
        if let Some(c) = controllers.item(i).and_downcast::<gtk::EventController>()
            && c.name().as_deref() == Some(SHORTCUTS)
        {
            window.remove_controller(&c);
        }
    }
    let controller = gtk::ShortcutController::new();
    controller.set_name(Some(SHORTCUTS));
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    controller.set_scope(gtk::ShortcutScope::Local);
    for command in answer.get("commands").and_then(|v| v.as_array()).into_iter().flatten() {
        let text = |k: &str| command.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
        let Some(trigger) = gtk_trigger(&text("shortcut")) else { continue };
        let (extension, name) = (text("extension"), text("name"));
        let callback = gtk::CallbackAction::new(move |widget, _| {
            let Some(window) = widget.downcast_ref::<gtk::Window>() else { return glib::Propagation::Proceed };
            run_command(window, &extension, &name);
            glib::Propagation::Stop
        });
        controller.add_shortcut(gtk::Shortcut::new(Some(trigger), Some(callback)));
    }
    window.add_controller(controller);
}

/// An extension's shortcut was pressed in `window`.
fn run_command(window: &gtk::Window, extension: &str, name: &str) {
    let Some(view) = current_tab(window.upcast_ref()) else { return };
    if name.starts_with("_execute_") {
        // like clicking its button
        let popup = action_state(extension, &view).and_then(|s| s.popup).is_some();
        if popup && open_popup(window, extension).is_ok() {
            return;
        }
        if !toggle_side_panel(window.upcast_ref(), extension, &view) {
            view.run_extension_action(extension);
        }
        return;
    }
    let Some(browser) = view.browser_id() else { return };
    surf_engine::post_host_message(
        &serde_json::json!({"type": "command", "extension": extension, "name": name, "browser": browser}),
    );
}

/// permissions.request(): asks the user; `done(granted)`.
pub fn ask_permissions(parent: &gtk::Widget, name: &str, warnings: &[String], done: impl FnOnce(bool) + 'static) {
    let dialog = adw::AlertDialog::builder()
        .heading(format!("“{name}” Wants More Permissions"))
        .body(format!(
            "It asks to:\n\n{}",
            warnings.iter().map(|w| format!("• {}", w.trim_start())).collect::<Vec<_>>().join("\n")
        ))
        .build();
    dialog.add_responses(&[("deny", "Deny"), ("allow", "Allow")]);
    dialog.set_response_appearance("allow", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("deny"));
    dialog.set_close_response("deny");
    let done = std::cell::Cell::new(Some(done));
    dialog.connect_response(None, move |_, response| {
        if let Some(done) = done.take() {
            done(response == "allow");
        }
    });
    dialog.present(Some(parent));
}

/// Opens or closes `extension`'s side panel if its action is set to do
/// that; false if it isn't.
fn toggle_side_panel(widget: &gtk::Widget, extension: &str, view: &WebView) -> bool {
    let Some(state) = crate::side_panel::state(extension, view) else { return false };
    if !state.open_on_action_click || state.url.is_none() {
        return false;
    }
    let Some(w) = widget.root().and_downcast::<gtk::Window>().and_then(|w| crate::extension_host::window_of(&w)) else {
        return false;
    };
    w.toggle_side_panel(extension);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_as_chrome_writes_them() {
        use gdk::{Key, ModifierType as M};
        let f = |k, m| chrome_shortcut(k, m);
        assert_eq!(f(Key::y, M::CONTROL_MASK).as_deref(), Some("Ctrl+Y"));
        assert_eq!(f(Key::Y, M::ALT_MASK | M::SHIFT_MASK).as_deref(), Some("Alt+Shift+Y"));
        assert_eq!(f(Key::Page_Up, M::CONTROL_MASK).as_deref(), Some("Ctrl+PageUp"));
        assert_eq!(f(Key::comma, M::ALT_MASK).as_deref(), Some("Alt+Comma"));
        assert_eq!(f(Key::y, M::SHIFT_MASK), None);
        assert_eq!(f(Key::y, M::CONTROL_MASK | M::ALT_MASK), None);
        assert_eq!(f(Key::Control_L, M::CONTROL_MASK), None);
    }

    #[test]
    fn every_key_of_a_shortcut() {
        use gdk::{Key, ModifierType as M};
        let names = [
            (Key::period, "Period"),
            (Key::space, "Space"),
            (Key::Page_Down, "PageDown"),
            (Key::Home, "Home"),
            (Key::Left, "Left"),
        ];
        for (key, name) in names {
            assert_eq!(chrome_shortcut(key, M::CONTROL_MASK), Some(format!("Ctrl+{name}")));
        }
        assert_eq!(chrome_shortcut(Key::F5, M::CONTROL_MASK), None);
    }

    #[test]
    fn shortcuts_as_gtk_has_them() {
        let keys = [
            ("Ctrl+Comma", "<Control>comma"),
            ("MacCtrl+Period", "<Control>period"),
            ("Command+Shift+Space", "<Super><Shift>space"),
            ("Alt+Tab", "<Alt>Tab"),
            ("Alt+Insert", "<Alt>Insert"),
            ("Alt+Delete", "<Alt>Delete"),
            ("Alt+PageUp", "<Alt>Page_Up"),
            ("Alt+PageDown", "<Alt>Page_Down"),
            ("Alt+Home", "<Alt>Home"),
            ("Ctrl+Y", "<Control>y"),
            ("MediaNextTrack", "AudioNext"),
            ("MediaPrevTrack", "AudioPrev"),
            ("MediaPlayPause", "AudioPlay"),
            ("MediaStop", "AudioStop"),
        ];
        for (chrome, gtk) in keys {
            assert_eq!(gtk_accel(chrome).as_deref(), Some(gtk), "{chrome}");
        }
        assert!(gtk_accel("Ctrl+Shift").is_none());
    }

    #[test]
    fn colors_without_their_alpha() {
        assert_eq!(pango_color("#11223344").as_deref(), Some("#112233"));
        assert_eq!(pango_color("#112233"), None);
        assert_eq!(pango_color("red"), None);
    }
}
