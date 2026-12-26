//! Saved passwords: in a sign-in field, a list of the site's accounts to
//! pick from; after signing in with a new one, a question whether to save
//! it; and the Passwords window to see, copy, change and delete them. The
//! list also has the passkeys the page would take instead.
//!
//! Passwords go to a page only when the user picks an account there, and
//! only on the site they were saved for, or (https only) another address
//! of the same site, which the list then names. Private windows use saved
//! passwords but save none; Tor windows have nothing to do with them.

mod checkup;
mod csv;
mod manager;
pub mod others;
pub mod store;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use surf_engine::{LoginEvent, PasskeyOffer, WebView};

use crate::db;
use crate::prefs::Prefs;
use store::{Entry, Loaded, Login};

pub use manager::show;

/// The setting.
const SETTING: &str = "save-passwords";
/// How long after sending a form its sign-in may finish.
const PATIENCE: Duration = Duration::from_secs(300);

/// A form sent with a password, until the sign-in worked.
struct Sent {
    view: glib::WeakRef<WebView>,
    login: Login,
    at: Instant,
}

#[derive(Default)]
struct State {
    loaded: RefCell<Option<Rc<Loaded>>>,
    /// A closed keyring was already asked to open (once is enough).
    asked: Cell<bool>,
    sent: RefCell<Vec<Sent>>,
    /// User names of sign-ins whose password is on the next page.
    names: RefCell<Vec<(glib::WeakRef<WebView>, String, String)>>,
    list: RefCell<Option<gtk::Popover>>,
    /// Counts the fields entered: an answer for an earlier one is late.
    field: Cell<u32>,
    listeners: RefCell<Vec<std::rc::Weak<dyn Fn()>>>,
    /// Pages that take a passkey in their sign-in field.
    passkeys: RefCell<Vec<(glib::WeakRef<WebView>, PasskeyOffer)>>,
    /// The sign-in field the user is in.
    at: RefCell<Option<(glib::WeakRef<WebView>, String, Place)>>,
}

type Place = Option<(i32, i32, i32, i32)>;

thread_local! {
    static STATE: Rc<State> = Rc::default();
}

fn state() -> Rc<State> {
    STATE.with(Clone::clone)
}

pub fn install() {
    surf_engine::set_login_handler(|view, event| {
        // not inside CEF's callback
        let view = view.clone();
        glib::idle_add_local_once(move || on_event(&view, event));
    });
    surf_engine::set_passkey_offer_handler(|view, offer| {
        let s = state();
        s.passkeys.borrow_mut().retain(|(v, _)| v.upgrade().is_some_and(|v| &v != view));
        if let Some(offer) = offer {
            s.passkeys.borrow_mut().push((view.downgrade(), offer));
            // already in the field: the list gets them now
            let at = s.at.borrow().clone();
            if let Some((_, origin, at)) = at.filter(|(v, ..)| v.upgrade().as_ref() == Some(view)) {
                on_event(view, LoginEvent::Field { origin, at });
            }
        }
    });
}

/// What `view`'s page takes for a passkey, if its sign-in form is `origin`'s.
fn offered(view: &WebView, origin: &str) -> Option<PasskeyOffer> {
    let s = state();
    let offers = s.passkeys.borrow();
    offers.iter().find(|(v, o)| v.upgrade().as_ref() == Some(view) && o.origin == origin).map(|(_, o)| o.clone())
}

// ---- sites -----------------------------------------------------------------

pub(crate) use surf_engine::web_origin as origin_of;

/// `example.com:8080` of an origin.
fn host(origin: &str) -> &str {
    let host = origin.split_once("://").map_or(origin, |(_, h)| h);
    host.strip_prefix("www.").unwrap_or(host)
}

/// The site an https origin belongs to (`example.co.uk`); none for
/// addresses without a name of their own.
fn site(origin: &str) -> Option<&str> {
    let host = origin.strip_prefix("https://")?;
    if host.contains(':') || host.parse::<std::net::IpAddr>().is_ok() {
        return None;
    }
    psl::domain_str(host)
}

/// The saved sign-ins for a page: its own first, then those of other
/// addresses of its site.
fn matching<'a>(entries: &'a [Entry], origin: &str) -> Vec<&'a Entry> {
    let mut found: Vec<&Entry> = entries.iter().filter(|e| e.origin == origin).collect();
    if let Some(s) = site(origin) {
        let others = entries.iter().filter(|e| e.origin != origin && site(&e.origin) == Some(s));
        found.extend(others);
    }
    found
}

// ---- the list of sign-ins --------------------------------------------------

/// Reads the sign-ins when they were not yet, then runs `f`. A closed
/// keyring is asked to open once, unless `ask`: always.
fn with_loaded(ask: bool, f: impl FnOnce(Result<Rc<Loaded>, String>) + 'static) {
    let s = state();
    if let Some(loaded) = s.loaded.borrow().clone().filter(|l| !(ask && l.locked)) {
        return f(Ok(loaded));
    }
    let unlock = ask || !s.asked.replace(true);
    glib::spawn_future_local(async move {
        let result = gio::spawn_blocking(move || store::load(unlock)).await.unwrap_or_else(|_| Err("stopped".into()));
        f(match result {
            Ok(loaded) => {
                let loaded = Rc::new(loaded);
                state().loaded.replace(Some(loaded.clone()));
                Ok(loaded)
            }
            Err(e) => {
                log::warn!("passwords: {e}");
                Err(e)
            }
        });
    });
}

/// Something changed: read again, and tell who shows them.
fn changed() {
    let s = state();
    s.loaded.replace(None);
    let mut listeners = Vec::new();
    s.listeners.borrow_mut().retain(|l| {
        listeners.extend(l.upgrade());
        l.strong_count() > 0
    });
    for f in listeners {
        f();
    }
}

/// Runs a change off the main thread; `done` gets how it went.
fn change(work: impl FnOnce() -> Result<(), String> + Send + 'static, done: impl FnOnce(Result<(), String>) + 'static) {
    glib::spawn_future_local(async move {
        let result = gio::spawn_blocking(work).await.unwrap_or_else(|_| Err("stopped".into()));
        if let Err(e) = &result {
            log::warn!("passwords: {e}");
        }
        changed();
        done(result);
    });
}

fn password_of(entry: &Entry, f: impl FnOnce(Result<String, String>) + 'static) {
    let entry = entry.clone();
    glib::spawn_future_local(async move {
        f(gio::spawn_blocking(move || store::password(&entry)).await.unwrap_or_else(|_| Err("stopped".into())));
    });
}

/// Every saved password goes (Delete Profile); `done` runs either way.
pub(crate) fn delete_all(done: impl FnOnce() + 'static) {
    let work = || store::load(true).and_then(|l| store::delete(&l.entries));
    change(work, move |_| {
        done();
    });
}

/// Adds sign-ins from another browser or a file; `replace` the ones Surf
/// has for the same site and user name, or keep those.
pub(crate) fn import(mut logins: Vec<Login>, replace: bool, done: impl FnOnce(Result<(), String>) + 'static) {
    let work = move || {
        if !replace {
            let have = store::load(true)?.entries;
            logins.retain(|l| !have.iter().any(|e| e.origin == l.origin && e.username == l.username));
        }
        store::save(&logins)
    };
    change(work, done);
}

// ---- events from pages -----------------------------------------------------

fn on_event(view: &WebView, event: LoginEvent) {
    if let LoginEvent::Menu { origin, asks } = &event {
        return others::clicked(view, origin, asks);
    }
    let s = state();
    if let LoginEvent::Field { origin, at } = &event {
        s.at.replace(Some((view.downgrade(), origin.clone(), *at)));
    } else if event == LoginEvent::Left {
        s.at.replace(None);
    }
    if !enabled() {
        // (passkeys are not Surf's to keep)
        return match event {
            LoginEvent::Field { origin, at } => show_list(view, &[], &origin, at),
            _ => hide_list(),
        };
    }
    match event {
        LoginEvent::Field { origin, at } => {
            let field = s.field.get().wrapping_add(1);
            s.field.set(field);
            let view = view.downgrade();
            with_loaded(false, move |loaded| {
                let Some(view) = view.upgrade() else { return };
                if state().field.get() == field && view.is_mapped() {
                    show_list(&view, loaded.as_ref().map_or(&[], |l| l.entries.as_slice()), &origin, at);
                }
            });
        }
        LoginEvent::Left => {
            s.field.set(s.field.get().wrapping_add(1));
            hide_list();
        }
        LoginEvent::Username { origin, username } => {
            let mut names = s.names.borrow_mut();
            names.retain(|(v, ..)| v.upgrade().is_some_and(|v| &v != view));
            names.push((view.downgrade(), origin, username));
        }
        LoginEvent::Submitted { origin, mut username, password } => {
            hide_list();
            if view.is_private() {
                return;
            }
            if username.is_empty() {
                let same = |o: &str| o == origin || site(o).is_some() && site(o) == site(&origin);
                let names = s.names.borrow();
                let found = names.iter().find(|(v, o, _)| v.upgrade().as_ref() == Some(view) && same(o));
                username = found.map(|(_, _, n)| n.clone()).unwrap_or_default();
            }
            let mut sent = s.sent.borrow_mut();
            sent.retain(|c| c.at.elapsed() < PATIENCE && c.view.upgrade().is_some_and(|v| &v != view));
            let login = Login { origin, username, password };
            sent.push(Sent { view: view.downgrade(), login, at: Instant::now() });
        }
        LoginEvent::Gone => signed_in(view),
        LoginEvent::Menu { .. } => {}
        LoginEvent::Page { origin, main, password } => {
            let ours = s
                .sent
                .borrow()
                .iter()
                .any(|c| c.view.upgrade().as_ref() == Some(view) && (main || c.login.origin == origin));
            if ours && password {
                // asked again: that one was wrong
                take_sent(view);
            } else if ours {
                signed_in(view);
            }
        }
    }
}

fn take_sent(view: &WebView) -> Option<Login> {
    let s = state();
    let mut sent = s.sent.borrow_mut();
    let i = sent.iter().position(|c| c.view.upgrade().as_ref() == Some(view))?;
    let c = sent.remove(i);
    (c.at.elapsed() < PATIENCE).then_some(c.login)
}

// ---- sign-in dialogs (HTTP authentication, prompts.rs) ---------------------

fn enabled() -> bool {
    // (a guest's would outlive it, in the keyring)
    Prefs::load().get(SETTING).as_bool() != Some(false) && !crate::profiles::is_guest()
}

/// The sign-in saved for exactly `origin`, if there is one.
pub(crate) fn saved_for(origin: &str, f: impl FnOnce(&str, &str) + 'static) {
    if !enabled() {
        return;
    }
    let origin = origin.to_string();
    with_loaded(false, move |loaded| {
        let Ok(loaded) = loaded else { return };
        let Some(entry) = loaded.entries.iter().find(|e| e.origin == origin).cloned() else { return };
        password_of(&entry.clone(), move |password| {
            if let Ok(password) = password {
                f(&entry.username, &password);
            }
        });
    });
}

/// The user signed in to `origin` with these: saved (after asking) when the
/// page then loads without being asked again.
pub(crate) fn answered(view: &WebView, origin: &str, username: &str, password: &str) {
    if !enabled() {
        return;
    }
    let s = state();
    s.sent.borrow_mut().retain(|c| c.view.upgrade().is_some_and(|v| &v != view));
    let login = Login { origin: origin.into(), username: username.into(), password: password.into() };
    s.sent.borrow_mut().push(Sent { view: view.downgrade(), login, at: Instant::now() });
    let id: Rc<Cell<Option<glib::SignalHandlerId>>> = Rc::default();
    let held = id.clone();
    id.set(Some(view.connect_notify_local(Some("is-loading"), move |view, _| {
        if !view.is_loading() {
            if let Some(id) = held.take() {
                view.disconnect(id);
            }
            signed_in(view);
        }
    })));
}

/// `origin` asks (again): whether it just refused the last answer, which is
/// then not saved.
pub(crate) fn refused(view: &WebView, origin: &str) -> bool {
    let ours =
        state().sent.borrow().iter().any(|c| c.view.upgrade().as_ref() == Some(view) && c.login.origin == origin);
    ours && take_sent(view).is_some()
}

// ---- picking an account ----------------------------------------------------

pub(crate) fn hide_list() {
    let list = state().list.take();
    if let Some(list) = list {
        list.popdown();
    }
}

fn name_of(username: &str) -> &str {
    if username.is_empty() { "No user name" } else { username }
}

/// The passkeys a page takes, and "from another device".
fn passkey_choices(view: &WebView, origin: &str) -> Vec<Choice> {
    let Some(offer) = offered(view, origin) else { return Vec::new() };
    let choice = |title: String, subtitle: Option<&str>, id: Option<String>| {
        let view = view.downgrade();
        Choice {
            icon: "channel-secure-symbolic",
            title,
            subtitle: subtitle.map(str::to_string),
            chosen: Box::new(move || {
                if let Some(view) = view.upgrade() {
                    view.use_passkey(id.as_deref());
                }
            }),
        }
    };
    let mut rows: Vec<Choice> = offer
        .passkeys
        .into_iter()
        .map(|p| {
            let name = if p.name.is_empty() { &p.display_name } else { &p.name };
            choice(name_of(name).to_string(), Some("Passkey"), Some(p.id.clone()))
        })
        .collect();
    let title = if rows.is_empty() { "Use a Passkey…" } else { "Use Another Passkey…" };
    rows.push(choice(title.into(), Some("From a phone, tablet or security key"), None));
    rows
}

fn show_list(view: &WebView, entries: &[Entry], origin: &str, at: Place) {
    let passwords = matching(entries, origin).into_iter().map(|entry| {
        let other = (entry.origin != origin).then(|| format!("saved for {}", host(&entry.origin)));
        let (view, entry, origin) = (view.downgrade(), entry.clone(), origin.to_string());
        Choice {
            icon: "dialog-password-symbolic",
            title: name_of(&entry.username).to_string(),
            subtitle: other,
            chosen: Box::new(move || {
                let (view, origin, username) = (view.clone(), origin.clone(), entry.username.clone());
                password_of(&entry, move |password| match (view.upgrade(), password) {
                    (Some(view), Ok(password)) => {
                        log::info!("passwords: filled in on {origin}");
                        view.fill_login(&origin, &username, &password);
                    }
                    (_, Err(e)) => {
                        log::warn!("passwords: {e}");
                        changed();
                    }
                    _ => {}
                });
            }),
        }
    });
    let mut rows: Vec<Choice> = passwords.collect();
    rows.extend(passkey_choices(view, origin));
    // (the window's action: its passwords dialog opens sites in it)
    show_choices(view, at, rows, "Manage Passwords…", |view| {
        let _ = WidgetExt::activate_action(view, "win.passwords", None);
    });
}

/// Something to fill in a page's form with.
pub(crate) struct Choice {
    pub icon: &'static str,
    pub title: String,
    pub subtitle: Option<String>,
    pub chosen: Box<dyn Fn()>,
}

/// A list under a page's field; `manage` shows them all.
pub(crate) fn show_choices(
    view: &WebView,
    at: Option<(i32, i32, i32, i32)>,
    choices: Vec<Choice>,
    manage: &str,
    on_manage: impl Fn(&WebView) + 'static,
) {
    hide_list();
    if choices.is_empty() {
        return;
    }
    let rows = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
    let popover = gtk::Popover::builder()
        .autohide(false)
        .has_arrow(false)
        .position(gtk::PositionType::Bottom)
        .halign(gtk::Align::Start)
        .css_classes(["menu", "login-list"])
        .build();
    let row = |icon: &str, title: &str, subtitle: Option<&str>| {
        let line = gtk::Box::builder().spacing(10).build();
        line.append(&gtk::Image::from_icon_name(icon));
        let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).valign(gtk::Align::Center).build();
        let label = |t: &str, classes: &[&str]| {
            gtk::Label::builder()
                .label(t)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(40)
                .css_classes(classes.to_vec())
                .build()
        };
        text.append(&label(title, &[]));
        if let Some(s) = subtitle {
            text.append(&label(s, &["dim-label", "caption"]));
        }
        line.append(&text);
        // the page keeps the keyboard: its field has to stay the active one
        gtk::Button::builder().child(&line).css_classes(["flat"]).focus_on_click(false).can_focus(false).build()
    };
    for choice in choices {
        let button = row(choice.icon, &choice.title, choice.subtitle.as_deref());
        button.connect_clicked(move |_| {
            hide_list();
            (choice.chosen)();
        });
        rows.append(&button);
    }
    rows.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    let manage = row("emblem-system-symbolic", manage, None);
    let v = view.downgrade();
    manage.connect_clicked(move |_| {
        hide_list();
        if let Some(view) = v.upgrade() {
            on_manage(&view);
        }
    });
    rows.append(&manage);
    popover.set_child(Some(&rows));
    crate::ui::hang_from(&popover, view);
    let (x, y, w, h) = at.unwrap_or((view.width() / 2 - 120, 0, 240, 1));
    // left edges aligned: the popover centers on a 1px wide spot otherwise
    popover.set_pointing_to(Some(&gdk::Rectangle::new(x, y, w.max(1), h.max(1))));
    popover.set_size_request(w.clamp(220, 420), -1);
    // the tab goes behind: the list too
    let weak = popover.downgrade();
    let unmap = view.connect_unmap(move |_| {
        if let Some(p) = weak.upgrade() {
            p.popdown();
        }
    });
    let (v, unmap) = (view.downgrade(), Cell::new(Some(unmap)));
    popover.connect_closed(move |_| {
        if let (Some(v), Some(id)) = (v.upgrade(), unmap.take()) {
            v.disconnect(id);
        }
    });
    popover.popup();
    state().list.replace(Some(popover));
}

// ---- saving ----------------------------------------------------------------

/// The sign-in sent from `view` worked: save it, if it is new.
fn signed_in(view: &WebView) {
    let Some(login) = take_sent(view) else { return };
    if login.password.is_empty() || never(&login.origin) {
        return;
    }
    let view = view.downgrade();
    with_loaded(false, move |loaded| {
        let Ok(loaded) = loaded else { return };
        let same = |e: &&Entry| e.username == login.username;
        let found = matching(&loaded.entries, &login.origin).into_iter().find(same).cloned();
        let in_file = loaded.in_file;
        match found {
            None => {
                if let Some(view) = view.upgrade() {
                    ask_to_save(&view, login, false, in_file);
                }
            }
            Some(entry) => password_of(&entry.clone(), move |old| {
                let (Some(view), Ok(old)) = (view.upgrade(), old) else { return };
                if old != login.password {
                    ask_to_save(&view, Login { origin: entry.origin, ..login }, true, in_file);
                }
            }),
        }
    });
}

fn ask_to_save(view: &WebView, login: Login, update: bool, in_file: bool) {
    if view.root().is_none() {
        return;
    }
    let site = host(&login.origin).to_string();
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let user = adw::EntryRow::builder().title("Username").text(&login.username).editable(!update).build();
    let password = adw::PasswordEntryRow::builder().title("Password").text(&login.password).build();
    list.append(&user);
    list.append(&password);
    let body = if in_file {
        "This computer has no keyring: the password is kept unencrypted in your Surf profile, where programs you run can read it."
    } else {
        "It is kept in your keyring, and Surf offers it when you sign in again."
    };
    let dialog = adw::AlertDialog::builder()
        .heading(if update { format!("Update Password for {site}?") } else { format!("Save Password for {site}?") })
        .body(body)
        .extra_child(&list)
        .build();
    if !update {
        dialog.add_response("never", "Never for This Site");
    }
    dialog.add_responses(&[("later", "Not Now"), ("save", if update { "Update" } else { "Save" })]);
    dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("save"));
    dialog.set_close_response("later");
    let v = view.downgrade();
    dialog.connect_response(None, move |_, response| match response {
        "save" => {
            let login = Login {
                origin: login.origin.clone(),
                username: user.text().trim().to_string(),
                password: password.text().to_string(),
            };
            let v = v.clone();
            change(
                move || store::save(&[login]),
                move |r| {
                    if let (Err(e), Some(view)) = (r, v.upgrade()) {
                        failed(&view, "Could Not Save the Password", &e);
                    }
                },
            );
        }
        "never" => {
            let r = db::shared().execute("INSERT OR IGNORE INTO no_passwords (origin) VALUES (?1)", [&login.origin]);
            db::check("keep the choice", r);
        }
        _ => {}
    });
    crate::prompts::when_shown(view, {
        let view = view.downgrade();
        move || {
            if let Some(view) = view.upgrade() {
                dialog.present(Some(&view));
            }
        }
    });
}

/// The user chose "Never for This Site".
fn never(origin: &str) -> bool {
    let r =
        db::shared().query_row("SELECT count(*) FROM no_passwords WHERE origin = ?1", [origin], |r| r.get::<_, i64>(0));
    db::check("read the choice", r).is_some_and(|n| n > 0)
}

fn failed(parent: &impl IsA<gtk::Widget>, heading: &str, why: &str) {
    let dialog = adw::AlertDialog::builder().heading(heading).body(format!("The keyring said: {why}.")).build();
    dialog.add_response("close", "Close");
    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites() {
        assert_eq!(site("https://login.example.co.uk"), Some("example.co.uk"));
        // everyone's pages on a shared host are sites of their own
        assert_ne!(site("https://a.github.io"), site("https://b.github.io"));
        assert_eq!(site("http://example.com"), None);
        assert_eq!(site("https://192.168.1.1"), None);
        assert_eq!(site("https://example.com:8443"), None);
        assert_eq!(host("https://www.example.com"), "example.com");
        assert_eq!(origin_of("https://Example.com/a?b").as_deref(), Some("https://example.com"));
        assert_eq!(origin_of("android://x"), None);
    }
}
