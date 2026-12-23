//! What an app that is not Surf does with the engine: pages in profiles of
//! their own, windows it refuses, notifications that bring it back, and calls
//! at odd moments. Checks itself; tests/e2e/test_engine.py runs it.
//!
//!   embedder http://the-tests-web-server FOLDER

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};
use surf_engine::{Permission, PromptEvent, WebView};

fn settle(ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        while glib::MainContext::default().iteration(false) {}
        std::thread::sleep(Duration::from_millis(3));
    }
}

#[track_caller]
fn until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < end, "waited in vain: {what}");
        settle(20);
    }
}

fn js(view: &WebView, code: &str) -> String {
    let answer = Rc::new(RefCell::new(None));
    let a = answer.clone();
    view.evaluate(code, move |v| *a.borrow_mut() = Some(v.unwrap_or_else(|| "threw".into())));
    until(code, || answer.borrow().is_some());
    let answer = answer.take().unwrap();
    assert_ne!(answer, "threw", "{code}");
    answer
}

/// As if the user had clicked: pages may open windows then.
fn pressed(view: &WebView, code: &str) {
    let what = serde_json::json!({"expression": code, "userGesture": true});
    let (tools, done) = (view.devtools().expect("a page"), Rc::new(Cell::new(false)));
    let d = done.clone();
    tools.call("Runtime.evaluate", what, move |r| d.set(r.is_ok()));
    until(code, || done.get());
}

struct App {
    window: gtk::Window,
    pages: gtk::Stack,
    web: String,
}

impl App {
    fn show(&self, view: &WebView) {
        self.pages.add_child(view);
        self.pages.set_visible_child(view);
        view.grab_focus();
    }

    fn open(&self, view: WebView, path: &str) -> WebView {
        self.show(&view);
        view.load_uri(&format!("{}{path}", self.web));
        until("the page", || view.browser_id().is_some());
        let here = format!("location.pathname == '{path}' && document.readyState");
        until("its document", || js(&view, &here) == "complete");
        view
    }

    fn close(&self, view: WebView) {
        let closed = closed(&view);
        view.close();
        until("the page to close", || closed.get());
        self.pages.remove(&view);
    }
}

fn closed(view: &WebView) -> Rc<Cell<bool>> {
    let closed = Rc::new(Cell::new(false));
    let c = closed.clone();
    view.connect_closed(move |_| c.set(true));
    closed
}

/// The desktop's notifications: each one is pressed at once.
fn notifications() -> Rc<Cell<u32>> {
    const SERVICE: &str = "<node><interface name='org.freedesktop.Notifications'>
        <method name='GetCapabilities'><arg type='as' direction='out'/></method>
        <method name='GetServerInformation'><arg type='s' direction='out'/><arg type='s' direction='out'/><arg type='s' direction='out'/><arg type='s' direction='out'/></method>
        <method name='CloseNotification'><arg type='u' direction='in'/></method>
        <method name='Notify'><arg type='s' direction='in'/><arg type='u' direction='in'/><arg type='s' direction='in'/><arg type='s' direction='in'/><arg type='s' direction='in'/><arg type='as' direction='in'/><arg type='a{sv}' direction='in'/><arg type='i' direction='in'/><arg type='u' direction='out'/></method>
        </interface></node>";
    let shown = Rc::new(Cell::new(0));
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).expect("a bus");
    let service =
        gio::DBusNodeInfo::for_xml(SERVICE).unwrap().lookup_interface("org.freedesktop.Notifications").unwrap();
    let count = shown.clone();
    bus.register_object("/org/freedesktop/Notifications", &service)
        .method_call(move |bus, _, path, interface, method, _, call| {
            let answer = match method {
                "GetCapabilities" => (vec!["actions", "body"],).to_variant(),
                "GetServerInformation" => ("test", "test", "1", "1.2").to_variant(),
                "Notify" => {
                    count.set(count.get() + 1);
                    let id = count.get();
                    let (path, interface) = (path.to_owned(), interface.map(ToOwned::to_owned));
                    glib::timeout_add_local_once(Duration::from_millis(200), move || {
                        let pressed = (id, "default").to_variant();
                        let _ = bus.emit_signal(
                            None,
                            &path,
                            interface.as_deref().unwrap_or_default(),
                            "ActionInvoked",
                            Some(&pressed),
                        );
                    });
                    (id,).to_variant()
                }
                _ => ().to_variant(),
            };
            call.return_value(Some(&answer));
        })
        .build()
        .expect("the service");
    let own = Rc::new(Cell::new(false));
    let o = own.clone();
    gio::bus_own_name_on_connection(
        &bus,
        "org.freedesktop.Notifications",
        gio::BusNameOwnerFlags::REPLACE,
        move |_, _| o.set(true),
        |_, _| {},
    );
    until("the name", || own.get());
    shown
}

/// Pages that have no browser, or no longer.
fn odd_moments(app: &App) {
    let view = WebView::new();
    let answer = Rc::new(Cell::new(None));
    let a = answer.clone();
    view.print_to_pdf("/nowhere.pdf".as_ref(), surf_engine::Paper { width: 8.0, height: 8.0 }, move |ok| {
        a.set(Some(ok))
    });
    assert_eq!(answer.get(), Some(false), "no page, no print");
    view.evaluate("1", |_| panic!("no page to ask"));
    let gone = closed(&view);
    view.close();
    assert!(gone.get(), "it never started: closed at once");
    view.close();
    view.load_uri("about:blank");
    assert!(view.browser_id().is_none());

    // closed while its browser is being made
    let view = WebView::default();
    let gone = closed(&view);
    app.show(&view);
    view.load_uri(&app.web);
    view.close();
    until("it to close", || gone.get());
    app.pages.remove(&view);

    // what is asked of a browser before there is one, and after
    let view = WebView::new();
    let ready = Rc::new(Cell::new(0));
    let r = ready.clone();
    view.on_browser_ready(move |_| r.set(r.get() + 1));
    assert_eq!(ready.get(), 0);
    let view = app.open(view, "/");
    assert_eq!(ready.get(), 1);
    let r = ready.clone();
    view.on_browser_ready(move |_| r.set(r.get() + 1));
    assert_eq!(ready.get(), 2, "at once");
    settle(300);
    assert!(view.thumbnail().is_some(), "of a page in view");

    // held open while it is asked something
    let gone = closed(&view);
    let hold = view.hold_open();
    js(&view, "setTimeout(() => window.close())");
    settle(500);
    let kept = !gone.get();
    drop(hold);
    if kept {
        view.close();
    }
    until("it to close", || gone.get());
    app.pages.remove(&view);
}

fn profiles(app: &App, folder: &std::path::Path) {
    let cookie = |v: &WebView| js(v, "document.cookie");
    let first = app.open(WebView::new_in_profile("work"), "/");
    js(&first, "document.cookie = 'who=work; max-age=9999'");
    let second = app.open(first.new_sibling(), "/two");
    assert_eq!(cookie(&second), "who=work", "a sibling is of the same account");
    let other = app.open(WebView::new_in_profile("home"), "/");
    assert_eq!(cookie(&other), "", "another account");
    let plain = app.open(WebView::new(), "/");
    assert_eq!(cookie(&plain), "", "the app's own");
    assert!(folder.join("profile/work").is_dir(), "it is kept");
    let private = WebView::new_private();
    assert!(private.new_sibling().is_private() && !private.new_sibling().is_tor());
    assert!(WebView::new_tor().new_sibling().is_tor());
    // no name that leads elsewhere, and never the app's own instead
    for name in ["../outside", "Default", ""] {
        let view = WebView::new_in_profile(name);
        if name.is_empty() {
            continue; // the app's own
        }
        let gone = closed(&view);
        app.show(&view);
        view.load_uri(&app.web);
        until("the refusal", || gone.get());
        assert!(view.browser_id().is_none());
        app.pages.remove(&view);
    }
    assert!(!folder.join("outside").exists());
    [first, second, other, plain].into_iter().for_each(|v| app.close(v));
}

fn windows(app: &App) {
    let view = app.open(WebView::new(), "/");
    let asked = Rc::new(RefCell::new(Vec::new()));
    let opened = Rc::new(RefCell::new(None));
    let a = asked.clone();
    view.set_window_filter(move |_, uri| {
        a.borrow_mut().push(uri.to_owned());
        !uri.contains("refused")
    });
    let o = opened.clone();
    let pages = app.pages.clone();
    view.connect_page_opened(move |_, page, _| {
        pages.add_child(page);
        *o.borrow_mut() = Some(page.clone());
    });
    pressed(&view, "window.open('/refused', 'a', 'width=300,height=200'); 1");
    until("the question", || !asked.borrow().is_empty());
    settle(300);
    assert!(opened.borrow().is_none(), "it was refused");
    pressed(&view, "window.open('/two', 'b', 'width=300,height=200'); 1");
    until("the window", || opened.borrow().is_some());
    assert!(asked.borrow().iter().any(|u| u.ends_with("/two")), "{asked:?}");
    let page = opened.take().unwrap();
    assert!(page.opened_by_page());
    app.close(page);
    app.close(view);
}

fn notes(app: &App, shown: &Cell<u32>) {
    let view = app.open(WebView::new_in_profile("work"), "/");
    let asked = Rc::new(Cell::new(0));
    let a = asked.clone();
    view.connect_show_requested(move |_| a.set(a.get() + 1));
    surf_engine::set_prompts(|_, event| {
        if let PromptEvent::Permission(request) = event {
            assert_eq!(request.permissions, [Permission::Notifications]);
            request.allow();
        }
    });
    pressed(&view, "Notification.requestPermission(); 1");
    until("the permission", || js(&view, "Notification.permission") == "granted");
    // a page cannot come to the front by itself
    js(&view, "window.focus(), 1");
    settle(300);
    assert_eq!(asked.get(), 0);
    js(&view, "(window.note = new Notification('hello')).onclick = () => { window.pressed = 1; window.focus() }");
    until("the notification", || shown.get() == 1);
    until("the press", || js(&view, "window.pressed") == "1");
    until("the page to be shown", || asked.get() == 1);
    // one press, one time
    js(&view, "window.focus(), 1");
    settle(300);
    assert_eq!(asked.get(), 1);
    app.close(view);
}

fn main() {
    if let Some(code) = surf_engine::run_subprocess() {
        std::process::exit(code);
    }
    let args: Vec<String> = std::env::args().collect();
    let (web, folder) = (args[1].clone(), std::path::PathBuf::from(&args[2]));
    gtk::init().expect("a display");
    let shown = notifications();
    let mut config = surf_engine::Config::new(folder.join("profile"));
    config.ozone = std::env::var("SURF_OZONE").unwrap_or(config.ozone);
    config.no_sandbox = std::env::var_os("SURF_NO_SANDBOX").is_some();
    config.switches =
        std::env::var("SURF_CEF_FLAGS").unwrap_or_default().split_whitespace().map(String::from).collect();
    let engine = surf_engine::Runtime::start(config).expect("the engine");
    let pages = gtk::Stack::new();
    let window = gtk::Window::builder().default_width(700).default_height(500).child(&pages).build();
    window.present();
    let app = App { window, pages, web };
    let only = args.get(3).map(String::as_str);
    let run = |name: &str, f: &dyn Fn()| {
        if only.is_none_or(|o| o == name) {
            f();
            println!("ok {name}");
        }
    };
    run("odd moments", &|| odd_moments(&app));
    run("profiles", &|| profiles(&app, &folder));
    run("windows", &|| windows(&app));
    run("notes", &|| notes(&app, &shown));
    app.window.destroy();
    settle(200);
    engine.shutdown();
    println!("all done");
}
