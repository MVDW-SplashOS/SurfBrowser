//! What pages ask of the user, as Chrome shows it:
//!
//! - JavaScript dialogs (`alert`, `confirm`, `prompt`, and "Leave site?"
//!   before a page with unsaved changes unloads) as dialogs over the tab,
//!   headed "example.com says". A background tab's dialog waits until the
//!   tab is in front.
//! - A server's question for a name and password (HTTP authentication), as
//!   a dialog with the saved one filled in.
//! - A server's question for a client certificate: which one, or none.
//! - A page that doesn't answer: wait, or stop it.
//! - Permission requests as a popover from the address bar: "example.com
//!   wants to: Use your camera", Block or Allow; closing it is "not now".
//!   One at a time, when the asking tab is in front.
//!
//! Chromium remembers Allow and Block for permission prompts itself.
//! Camera, microphone and screen requests it asks again each time, so the
//! answers are kept here, per site (table `site_permissions`); a private or
//! Tor window's answers last until the browser closes.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use surf_engine::{
    ClientCertificateRequest, HungPage, JsDialog, JsDialogKind, Permission, PermissionRequest, PromptEvent,
    SignInRequest, WebView,
};

use crate::db;

pub fn install() {
    load();
    surf_engine::set_prompts(|view, event| match event {
        PromptEvent::JsDialog(dialog) => match view {
            Some(view) => js_dialog(&view, dialog),
            None => dialog.cancel(),
        },
        PromptEvent::JsDialogReset => {
            if let Some(view) = view {
                close_js_dialog(&view);
            }
        }
        // dropped without a tab: cancelled
        PromptEvent::SignIn(request) => {
            if let Some(view) = view {
                sign_in(&view, request);
            }
        }
        PromptEvent::ClientCertificate(request) => {
            if let Some(view) = view {
                client_certificate(&view, request);
            }
        }
        PromptEvent::Hung(page) => match view {
            Some(view) => hung(&view, page),
            None => page.wait(),
        },
        PromptEvent::Responsive => {
            if let Some(view) = view {
                answers_again(&view);
            }
        }
        PromptEvent::Permission(request) => match view {
            Some(view) => permission(&view, request),
            None => request.dismiss(),
        },
        PromptEvent::PermissionDismissed(id) => withdrawn(id),
        PromptEvent::PageLeft => {
            if let Some(view) = view {
                close_js_dialog(&view);
                withdraw_media(&view);
                answers_again(&view);
            }
        }
    });
}

// ---- JavaScript dialogs ----

/// The open dialog of each page, to close when the page goes away.
type OpenDialog = (glib::WeakRef<WebView>, adw::AlertDialog, Rc<RefCell<Option<JsDialog>>>);

thread_local! {
    static OPEN: RefCell<Vec<OpenDialog>> = const { RefCell::new(Vec::new()) };
}

/// "example.com" of "https://example.com/a", "This page" for none.
pub(crate) fn site_name(origin: &str) -> String {
    glib::Uri::parse(origin, glib::UriFlags::NONE)
        .ok()
        .and_then(|u| u.host())
        .map(|h| h.trim_start_matches("www.").to_string())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "This page".to_string())
}

/// Runs `f` once `view` is shown (its tab in front), now if it is.
pub(crate) fn when_shown(view: &WebView, f: impl FnOnce() + 'static) {
    if view.is_mapped() {
        return f();
    }
    let f = RefCell::new(Some(f));
    let id: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::default();
    let held = id.clone();
    *id.borrow_mut() = Some(view.connect_map(move |v| {
        if let Some(f) = f.borrow_mut().take() {
            if let Some(id) = held.borrow_mut().take() {
                v.disconnect(id);
            }
            // after the tab switch has settled
            glib::idle_add_local_once(f);
        }
    }));
}

fn js_dialog(view: &WebView, dialog: JsDialog) {
    // a tab closed from behind another: the user sees what it is about
    if view.is_asked_to_close() && !view.is_mapped() {
        view.request_show();
    }
    let weak = view.downgrade();
    when_shown(view, move || {
        let Some(view) = weak.upgrade() else { return dialog.cancel() };
        present_js_dialog(&view, dialog);
    });
}

fn present_js_dialog(view: &WebView, dialog: JsDialog) {
    let (heading, body) = match dialog.kind {
        JsDialogKind::BeforeUnload { reload } => (
            if reload { "Reload site?" } else { "Leave site?" }.to_string(),
            "Changes you made may not be saved.".to_string(),
        ),
        _ => {
            let name = site_name(&dialog.origin);
            let heading = if name == "This page" { "This page says".to_string() } else { format!("{name} says") };
            (heading, dialog.message.clone())
        }
    };
    let alert = adw::AlertDialog::new(Some(&heading), Some(&body));
    alert.set_body_use_markup(false);
    let kind = dialog.kind;
    let entry = (kind == JsDialogKind::Prompt).then(|| {
        let entry = gtk::Entry::builder().text(&dialog.default_text).activates_default(true).build();
        alert.set_extra_child(Some(&entry));
        entry
    });
    match kind {
        JsDialogKind::Alert => {
            alert.add_response("ok", "OK");
            alert.set_close_response("ok");
        }
        JsDialogKind::Confirm | JsDialogKind::Prompt => {
            alert.add_responses(&[("cancel", "Cancel"), ("ok", "OK")]);
            alert.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
            alert.set_close_response("cancel");
        }
        JsDialogKind::BeforeUnload { reload } => {
            let label = if reload { "Reload" } else { "Leave" };
            alert.add_responses(&[("cancel", "Cancel"), ("ok", label)]);
            alert.set_response_appearance("ok", adw::ResponseAppearance::Destructive);
            alert.set_close_response("cancel");
        }
    }
    alert.set_default_response(Some("ok"));
    let pending = Rc::new(RefCell::new(Some(dialog)));
    OPEN.with_borrow_mut(|o| {
        o.retain(|(v, ..)| v.upgrade().is_some());
        o.push((view.downgrade(), alert.clone(), pending.clone()));
    });
    let held = pending.clone();
    alert.connect_response(None, move |a, response| {
        OPEN.with_borrow_mut(|o| o.retain(|(_, d, _)| d != a));
        let Some(dialog) = held.borrow_mut().take() else { return };
        if response == "ok" {
            let text = entry.as_ref().map(|e| e.text().to_string());
            dialog.accept(text.as_deref());
        } else {
            dialog.cancel();
        }
    });
    alert.present(Some(view));
    if let Some(e) = alert.extra_child().and_downcast::<gtk::Entry>() {
        e.grab_focus();
        e.select_region(0, -1);
    }
}

/// The page went away: its dialog is answered by nobody.
fn close_js_dialog(view: &WebView) {
    let open: Vec<OpenDialog> = OPEN.with_borrow_mut(|o| {
        let (mine, rest) = o.drain(..).partition(|(v, ..)| v.upgrade().as_ref() == Some(view));
        *o = rest;
        mine
    });
    for (_, alert, pending) in open {
        // dropped unanswered: CEF has let go of it
        pending.borrow_mut().take();
        alert.force_close();
    }
}

// ---- HTTP authentication ----

/// A sign-in dialog of a page and the requests it answers.
struct SignIn {
    view: glib::WeakRef<WebView>,
    origin: String,
    realm: String,
    waiting: Rc<RefCell<Vec<SignInRequest>>>,
}

thread_local! {
    static SIGN_INS: RefCell<Vec<SignIn>> = const { RefCell::new(Vec::new()) };
}

fn sign_in(view: &WebView, request: SignInRequest) {
    // a page's parts ask for the same at once: one dialog for all
    let same = SIGN_INS.with_borrow(|l| {
        l.iter()
            .find(|s| s.view.upgrade().as_ref() == Some(view) && s.origin == request.origin && s.realm == request.realm)
            .map(|s| s.waiting.clone())
    });
    if let Some(waiting) = same {
        waiting.borrow_mut().push(request);
        return;
    }
    let (origin, realm, proxy) = (request.origin.clone(), request.realm.clone(), request.proxy);
    let again = crate::passwords::refused(view, &origin);
    let waiting = Rc::new(RefCell::new(vec![request]));
    SIGN_INS.with_borrow_mut(|l| {
        l.push(SignIn { view: view.downgrade(), origin: origin.clone(), realm, waiting: waiting.clone() });
    });
    let weak = view.downgrade();
    // (never shown: `waiting` goes with the closure, which cancels them)
    when_shown(view, move || {
        if let Some(view) = weak.upgrade() {
            present_sign_in(&view, origin, proxy, again, waiting);
        }
    });
}

fn present_sign_in(view: &WebView, origin: String, proxy: bool, again: bool, waiting: Rc<RefCell<Vec<SignInRequest>>>) {
    let name = origin.split_once("://").map_or(origin.as_str(), |(_, h)| h);
    let mut body = if proxy {
        format!("The proxy {name} asks for a user name and password.")
    } else {
        format!("{origin} asks for a user name and password.")
    };
    if !proxy && origin.starts_with("http://") {
        body.push_str(" The connection is not secure: others on the network can see what you enter.");
    }
    if again {
        body = format!("The user name or password was not right. {body}");
    }
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let user = adw::EntryRow::builder().title("Username").activates_default(true).build();
    let password = adw::PasswordEntryRow::builder().title("Password").activates_default(true).build();
    list.append(&user);
    list.append(&password);
    let alert = adw::AlertDialog::builder()
        .heading(format!("Sign In to {name}"))
        .body(&body)
        .body_use_markup(false)
        .extra_child(&list)
        .build();
    alert.add_responses(&[("cancel", "Cancel"), ("ok", "Sign In")]);
    alert.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    alert.set_default_response(Some("ok"));
    alert.set_close_response("cancel");
    if !proxy && !view.is_tor() {
        let (u, p) = (user.downgrade(), password.downgrade());
        crate::passwords::saved_for(&origin, move |name, secret| {
            if let (Some(u), Some(p)) = (u.upgrade(), p.upgrade())
                && u.text().is_empty()
                && p.text().is_empty()
            {
                u.set_text(name);
                p.set_text(secret);
            }
        });
    }
    let handlers: Rc<RefCell<Vec<glib::SignalHandlerId>>> = Rc::default();
    let ids = handlers.clone();
    let v = view.downgrade();
    let all = waiting.clone();
    let finish = Rc::new(RefCell::new(Some(move |answer: Option<(String, String)>| {
        SIGN_INS.with_borrow_mut(|l| l.retain(|s| !Rc::ptr_eq(&s.waiting, &all)));
        let view = v.upgrade();
        if let Some(view) = &view {
            for id in ids.take() {
                view.disconnect(id);
            }
        }
        // dropped, they are cancelled
        let requests = all.take();
        let Some((name, secret)) = answer else { return };
        if let Some(view) = view.filter(|v| !proxy && !v.is_private()) {
            crate::passwords::answered(&view, &origin, &name, &secret);
        }
        for request in requests {
            request.answer(&name, &secret);
        }
    })));
    let (f, u, p) = (finish.clone(), user.clone(), password.clone());
    alert.connect_response(None, move |_, response| {
        if let Some(finish) = f.take() {
            finish((response == "ok").then(|| (u.text().to_string(), p.text().to_string())));
        }
    });
    // the page went elsewhere or away: nothing waits for an answer
    let a = alert.downgrade();
    let close = move || {
        // (not from inside the signal that finish() disconnects)
        let (a, finish) = (a.clone(), finish.clone());
        glib::idle_add_local_once(move || {
            if let Some(finish) = finish.take() {
                finish(None);
                if let Some(a) = a.upgrade() {
                    a.force_close();
                }
            }
        });
    };
    let c = close.clone();
    handlers.borrow_mut().extend([view.connect_uri_notify(move |_| c()), view.connect_closed(move |_| close())]);
    alert.present(Some(view));
    user.grab_focus();
}

// ---- client certificates ----

fn client_certificate(view: &WebView, request: ClientCertificateRequest) {
    let weak = view.downgrade();
    when_shown(view, move || {
        if let Some(view) = weak.upgrade() {
            present_client_certificate(&view, request);
        }
    });
}

fn present_client_certificate(view: &WebView, request: ClientCertificateRequest) {
    let who = if request.proxy { "The proxy" } else { "The site" };
    let alert = adw::AlertDialog::builder()
        .heading("Identify Yourself with a Certificate?")
        .body(format!(
            "{who} {} asks for a certificate that says who you are. It then learns the name in it.",
            request.host
        ))
        .body_use_markup(false)
        .build();
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let mut group: Option<gtk::CheckButton> = None;
    let mut checks = Vec::new();
    for c in &request.certificates {
        let check = gtk::CheckButton::builder().valign(gtk::Align::Center).build();
        check.set_group(group.as_ref());
        check.set_active(group.is_none());
        group.get_or_insert(check.clone());
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&c.name)
            .subtitle(format!("From {}\nSerial number {}", c.issuer, c.serial))
            .activatable_widget(&check)
            .build();
        row.add_prefix(&check);
        list.append(&row);
        checks.push(check);
    }
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(280)
        .child(&list)
        .build();
    alert.set_extra_child(Some(&scrolled));
    alert.add_responses(&[("none", "Continue Without"), ("use", "Use Certificate")]);
    alert.set_response_appearance("use", adw::ResponseAppearance::Suggested);
    alert.set_default_response(Some("use"));
    alert.set_close_response("none");
    let request = Rc::new(RefCell::new(Some(request)));
    let r = request.clone();
    alert.connect_response(None, move |_, response| {
        // (dropped: none)
        let Some(request) = r.take() else { return };
        if let Some(i) = checks.iter().position(|c| c.is_active()).filter(|_| response == "use") {
            request.answer(i);
        }
    });
    let (a, id) = (alert.downgrade(), Rc::new(RefCell::new(None)));
    let held = id.clone();
    *id.borrow_mut() = Some(view.connect_closed(move |view| {
        let (a, r) = (a.clone(), request.clone());
        if let Some(id) = held.take() {
            view.disconnect(id);
        }
        glib::idle_add_local_once(move || {
            drop(r.take());
            if let Some(a) = a.upgrade() {
                a.force_close();
            }
        });
    }));
    alert.present(Some(view));
}

// ---- pages that don't answer ----

type HungDialog = (glib::WeakRef<WebView>, adw::AlertDialog, Rc<RefCell<Option<HungPage>>>);

thread_local! {
    static HUNG: RefCell<Vec<HungDialog>> = const { RefCell::new(Vec::new()) };
}

fn hung(view: &WebView, page: HungPage) {
    answers_again(view);
    let title = view.title();
    let name = if title.is_empty() { site_name(&view.uri()) } else { title.to_string() };
    let alert = adw::AlertDialog::new(
        Some("Page Not Responding"),
        Some(&format!(
            "“{name}” does not react. You can wait for it, or stop it; what you entered there is then lost."
        )),
    );
    alert.set_body_use_markup(false);
    alert.add_responses(&[("wait", "Wait"), ("stop", "Stop Page")]);
    alert.set_response_appearance("stop", adw::ResponseAppearance::Destructive);
    alert.set_default_response(Some("wait"));
    alert.set_close_response("wait");
    let page = Rc::new(RefCell::new(Some(page)));
    HUNG.with_borrow_mut(|l| l.push((view.downgrade(), alert.clone(), page.clone())));
    alert.connect_response(None, move |a, response| {
        HUNG.with_borrow_mut(|l| l.retain(|(_, d, _)| d != a));
        let Some(page) = page.take() else { return };
        if response == "stop" {
            page.stop();
        } else {
            page.wait();
        }
    });
    let weak = view.downgrade();
    when_shown(view, move || {
        // (it may have come back before its tab was shown)
        let open = HUNG.with_borrow(|l| l.iter().any(|(_, d, _)| *d == alert));
        if let (true, Some(view)) = (open, weak.upgrade()) {
            alert.present(Some(&view));
        }
    });
}

fn answers_again(view: &WebView) {
    let open: Vec<HungDialog> = HUNG.with_borrow_mut(|l| {
        let (mine, rest) = l.drain(..).partition(|(v, ..)| v.upgrade().as_ref() == Some(view));
        *l = rest;
        mine
    });
    for (_, alert, page) in open {
        page.take();
        alert.force_close();
    }
}

// ---- permissions ----

/// What the prompt says a permission is for.
pub(crate) fn describe(p: Permission) -> (&'static str, &'static str) {
    use Permission::*;
    match p {
        Camera => ("camera-web-symbolic", "Use your camera"),
        Microphone => ("audio-input-microphone-symbolic", "Use your microphone"),
        ScreenVideo => ("video-display-symbolic", "See your screen"),
        ScreenAudio => ("audio-speakers-symbolic", "Hear your computer’s sound"),
        Location => ("find-location-symbolic", "Know your location"),
        Notifications => ("preferences-system-notifications-symbolic", "Show notifications"),
        Clipboard => ("edit-paste-symbolic", "See text and images you copy"),
        Midi => ("audio-x-generic-symbolic", "Use your MIDI devices"),
        StorageAccess => ("dialog-information-symbolic", "Use its cookies and data here"),
        WindowManagement => ("video-display-symbolic", "Manage windows on all your displays"),
        LocalFonts => ("font-x-generic-symbolic", "Use the fonts on your computer"),
        IdleDetection => ("preferences-desktop-screensaver-symbolic", "Know when you’re using your device"),
        ProtectedMedia => ("media-playback-start-symbolic", "Play protected content"),
        PointerLock => ("input-mouse-symbolic", "Lock and use your mouse"),
        KeyboardLock => ("input-keyboard-symbolic", "Lock and use your keyboard"),
        MultipleDownloads => ("folder-download-symbolic", "Download multiple files"),
        VirtualReality => ("dialog-information-symbolic", "Use your virtual reality devices"),
        AugmentedReality => ("dialog-information-symbolic", "Map the space around you"),
        HandTracking => ("dialog-information-symbolic", "Track your hands"),
        CameraPanTiltZoom => ("camera-web-symbolic", "Move your camera"),
        FileSystem => ("folder-symbolic", "Edit files on your computer"),
        ProtocolHandler => ("emblem-default-symbolic", "Open links of a kind"),
        LocalNetwork => ("network-wired-symbolic", "Connect to devices on your network"),
        Other => ("dialog-question-symbolic", "Use a feature of your browser"),
    }
}

/// The request on screen: its id, dialog (none while it waits for its tab
/// to show), and the request until answered.
type Shown = (u64, Option<adw::AlertDialog>, Rc<RefCell<Option<PermissionRequest>>>);

/// Remembered camera, microphone and screen answers: (origin, permission
/// key) → allowed; private sessions apart and never written down.
type Answers = HashMap<(String, String), bool>;

thread_local! {
    static ANSWERS: RefCell<Answers> = RefCell::default();
    static PRIVATE_ANSWERS: RefCell<Answers> = RefCell::default();
    /// Requests waiting for the one on screen.
    static QUEUE: RefCell<VecDeque<(glib::WeakRef<WebView>, PermissionRequest)>> = RefCell::default();
    /// The one on screen: its id and popover.
    static SHOWN: RefCell<Option<Shown>> = RefCell::default();
    static SHOWN_FOR: RefCell<glib::WeakRef<WebView>> = RefCell::default();
}

fn load() {
    let conn = db::shared();
    let read = || -> rusqlite::Result<Vec<(String, String, bool)>> {
        let mut st = conn.prepare("SELECT origin, permission, allowed FROM site_permissions")?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect()
    };
    let rows = db::check("read the site permissions", read()).unwrap_or_default();
    ANSWERS.with_borrow_mut(|a| *a = rows.into_iter().map(|(o, p, v)| ((o, p), v)).collect());
}

fn answers(private: bool) -> &'static std::thread::LocalKey<RefCell<Answers>> {
    if private { &PRIVATE_ANSWERS } else { &ANSWERS }
}

/// The remembered answers of a request, if there is one for each.
fn remembered(view: &WebView, request: &PermissionRequest) -> Option<Vec<Permission>> {
    answers(view.is_private()).with_borrow(|a| {
        let mut allowed = Vec::new();
        for p in &request.permissions {
            if *a.get(&(request.origin.clone(), p.key().to_string()))? {
                allowed.push(*p);
            }
        }
        Some(allowed)
    })
}

fn remember(view: &WebView, origin: &str, permissions: &[Permission], allowed: bool) {
    let keys: Vec<&str> = permissions.iter().map(|p| p.key()).collect();
    keep(view.is_private(), origin, &keys, allowed);
}

fn keep(private: bool, origin: &str, keys: &[&str], allowed: bool) {
    answers(private).with_borrow_mut(|a| {
        for key in keys {
            a.insert((origin.to_string(), key.to_string()), allowed);
        }
    });
    if private {
        return;
    }
    let conn = db::shared();
    for key in keys {
        let r = conn.execute(
            "INSERT INTO site_permissions (origin, permission, allowed) VALUES (?1, ?2, ?3)
             ON CONFLICT (origin, permission) DO UPDATE SET allowed = ?3",
            rusqlite::params![origin, key, allowed],
        );
        db::check("save a site permission", r);
    }
}

/// In the table: `app:` and the kind of link (app_links.rs).
const APP: &str = "app:";

/// May `origin` open `scheme:` links in their app without asking?
pub(crate) fn app_allowed(view: &WebView, origin: &str, scheme: &str) -> bool {
    apps_of(view.is_private(), origin).iter().any(|(s, allowed)| *allowed && s == scheme)
}

pub(crate) fn allow_app(view: &WebView, origin: &str, scheme: &str, allowed: bool) {
    keep(view.is_private(), origin, &[&format!("{APP}{scheme}")], allowed);
}

/// The kinds of links `origin` was allowed to open (switched off: it asks).
pub(crate) fn apps_of(private: bool, origin: &str) -> Vec<(String, bool)> {
    let mut list: Vec<(String, bool)> = answers(private).with_borrow(|a| {
        a.iter()
            .filter(|((o, _), _)| o == origin)
            .filter_map(|((_, key), allowed)| Some((key.strip_prefix(APP)?.to_string(), *allowed)))
            .collect()
    });
    list.sort();
    list
}

/// The camera, microphone and screen answers kept for `origin`.
pub(crate) fn remembered_for(private: bool, origin: &str) -> Vec<(Permission, bool)> {
    use Permission::*;
    answers(private).with_borrow(|a| {
        [Camera, Microphone, ScreenVideo, ScreenAudio]
            .into_iter()
            .filter_map(|p| a.get(&(origin.to_string(), p.key().to_string())).map(|v| (p, *v)))
            .collect()
    })
}

/// Everything the page's site was allowed or refused: Chromium's answers
/// and the camera, microphone and screen answers the browser keeps.
pub(crate) fn site_answers(view: &WebView) -> Vec<(Permission, bool)> {
    let origin = crate::site_info::origin_of(&view.uri());
    let mut list = surf_engine::site_permissions(view);
    for (p, allowed) in remembered_for(view.is_private(), &origin) {
        list.retain(|(q, _)| *q != p);
        list.push((p, allowed));
    }
    list
}

/// Allows or blocks one of them.
pub(crate) fn set_answer(view: &WebView, p: Permission, allowed: bool) {
    if !surf_engine::set_site_permission(view, p, allowed) {
        remember(view, &crate::site_info::origin_of(&view.uri()), &[p], allowed);
    }
}

/// Forgets all of them: the site asks again.
pub(crate) fn reset_answers(view: &WebView) {
    surf_engine::reset_site_permissions(view);
    forget_site(view.is_private(), &crate::site_info::origin_of(&view.uri()));
}

/// Forgets them: the site asks again.
pub(crate) fn forget_site(private: bool, origin: &str) {
    answers(private).with_borrow_mut(|a| a.retain(|(o, _), _| o != origin));
    if !private {
        let r = db::shared().execute("DELETE FROM site_permissions WHERE origin = ?1", [origin]);
        db::check("forget the site permissions", r);
    }
}

fn permission(view: &WebView, request: PermissionRequest) {
    if request.is_media()
        && let Some(allowed) = remembered(view, &request)
    {
        log::info!("{}: remembered {:?} of {:?}", request.origin, allowed, request.permissions);
        return request.answer(&allowed);
    }
    QUEUE.with_borrow_mut(|q| q.push_back((view.downgrade(), request)));
    next();
}

/// Shows the next waiting request, when nothing is on screen.
fn next() {
    if SHOWN.with_borrow(|s| s.is_some()) {
        return;
    }
    let Some((weak, request)) = QUEUE.with_borrow_mut(|q| q.pop_front()) else { return };
    let Some(view) = weak.upgrade() else {
        request.dismiss();
        return next();
    };
    let held = Rc::new(RefCell::new(Some(request)));
    // reserved meanwhile, so nothing else comes first
    let id = held.borrow().as_ref().map(|r| r.id).unwrap_or_default();
    SHOWN.with_borrow_mut(|s| *s = Some((id, None, held.clone())));
    SHOWN_FOR.with_borrow_mut(|v| *v = view.downgrade());
    let w = view.downgrade();
    let h = held.clone();
    when_shown(&view, move || match (w.upgrade(), h.borrow().is_some()) {
        (Some(view), true) => show_prompt(&view, h.clone()),
        _ => {
            if let Some(r) = h.borrow_mut().take() {
                r.dismiss();
            }
            off_screen(id);
        }
    });
}

/// The request `id` is no longer on screen: on to the next.
fn off_screen(id: u64) {
    SHOWN.with_borrow_mut(|s| {
        if s.as_ref().is_some_and(|(i, ..)| *i == id) {
            *s = None;
        }
    });
    glib::idle_add_local_once(next);
}

/// Asks in a dialog over the page's window, as adding an extension does.
fn show_prompt(view: &WebView, held: Rc<RefCell<Option<PermissionRequest>>>) {
    if view.root().is_none() {
        if let Some(r) = held.borrow_mut().take() {
            r.dismiss();
        }
        SHOWN.with_borrow_mut(|s| *s = None);
        return next();
    }
    let (origin, permissions, id) = {
        let r = held.borrow();
        let r = r.as_ref().expect("request");
        (r.origin.clone(), r.permissions.clone(), r.id)
    };
    let site = site_name(&origin);
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    for p in &permissions {
        let (icon, text) = describe(*p);
        let row = adw::ActionRow::builder().title(text).build();
        row.add_prefix(&gtk::Image::from_icon_name(icon));
        list.append(&row);
    }
    let dialog = adw::AlertDialog::builder()
        .heading(format!("Allow {site}?"))
        .body(format!("{site} wants to:"))
        .extra_child(&list)
        .build();
    dialog.add_responses(&[("block", "Block"), ("allow", "Allow")]);
    dialog.set_response_appearance("allow", adw::ResponseAppearance::Suggested);
    // (a page can ask while the user types)
    dialog.set_default_response(Some("block"));
    // Escape: not now (the site may ask again)
    dialog.set_close_response("dismiss");
    SHOWN.with_borrow_mut(|s| *s = Some((id, Some(dialog.clone()), held.clone())));
    let view_weak = view.downgrade();
    dialog.connect_response(None, move |_, response| {
        if let Some(request) = held.borrow_mut().take() {
            match response {
                "allow" | "block" => {
                    let allowed = response == "allow";
                    if let Some(view) = view_weak.upgrade()
                        && request.is_media()
                    {
                        remember(&view, &origin, &permissions, allowed);
                    }
                    log::info!("{origin}: {} {:?}", if allowed { "allowed" } else { "blocked" }, permissions);
                    if allowed { request.allow() } else { request.block() }
                }
                _ => request.dismiss(),
            }
        }
    });
    // however it closes (answered, Escape, the page took it back)
    dialog.connect_closed(move |_| {
        off_screen(id);
    });
    dialog.present(Some(view));
}

/// The page left: what it asked of the camera, the microphone or the screen
/// would be answered with another page in view.
fn withdraw_media(view: &WebView) {
    let is_media = |r: &PermissionRequest| r.is_media();
    let mut ids: Vec<u64> = QUEUE.with_borrow(|q| {
        q.iter().filter(|(v, r)| v.upgrade().as_ref() == Some(view) && is_media(r)).map(|(_, r)| r.id).collect()
    });
    if SHOWN_FOR.with_borrow(|v| v.upgrade().as_ref() == Some(view)) {
        ids.extend(SHOWN.with_borrow(|s| {
            s.as_ref().filter(|(_, _, held)| held.borrow().as_ref().is_some_and(is_media)).map(|(id, ..)| *id)
        }));
    }
    ids.into_iter().for_each(withdrawn);
}

/// Nobody answers it any more.
fn let_go(request: PermissionRequest) {
    // (Chromium has let go of its own; the others wait for an answer)
    if request.is_media() { request.dismiss() } else { request.forget() }
}

/// Chromium took a prompt back (the page left).
fn withdrawn(id: u64) {
    let queued = QUEUE.with_borrow_mut(|q| q.iter().position(|(_, r)| r.id == id).and_then(|i| q.remove(i)));
    if let Some((_, r)) = queued {
        return let_go(r);
    }
    let shown = SHOWN.with_borrow(|s| s.as_ref().filter(|(i, ..)| *i == id).map(|(_, d, h)| (d.clone(), h.clone())));
    if let Some((dialog, held)) = shown {
        if let Some(r) = held.borrow_mut().take() {
            let_go(r);
        }
        match dialog {
            Some(dialog) => dialog.force_close(),
            // it waited for its tab to show, which may never happen
            None => off_screen(id),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn permissions_have_words() {
        use surf_engine::Permission::*;
        let mut seen = std::collections::HashSet::new();
        for p in [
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
        ] {
            let (icon, words) = super::describe(p);
            assert!(icon.ends_with("-symbolic") && seen.insert(words), "{words}");
        }
    }

    #[test]
    fn site_names() {
        assert_eq!(super::site_name("https://www.example.com/a"), "example.com");
        assert_eq!(super::site_name("https://mail.example.com"), "mail.example.com");
        assert_eq!(super::site_name(""), "This page");
    }
}
