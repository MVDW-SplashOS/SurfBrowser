//! Pages for screen readers.
//!
//! Chromium has a whole accessibility tree for Linux: texts, headings,
//! links, tables, form fields and what can be done with them, over AT-SPI.
//! It hangs from the browser's native window, which a windowless page has
//! not. SplashOS's CEF gives each page's tree a plug instead, and GTK has the
//! socket for it (as WebKitGTK does it): to a screen reader the page is a
//! part of Surf's window.
//!
//! Making the trees costs time and memory in every page: only while
//! something on the desktop reads them (org.a11y.Status: a screen reader, or
//! accessibility turned on). `SURF_ACCESSIBILITY=0` or `1` decides instead.

use std::cell::Cell;
use std::ffi::{CString, c_char};

use gtk::glib::translate::*;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};
use serde_json::json;

use crate::extension_tabs::{post_host_message, query_host};
use crate::webview::{WebView, each_view};

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
}

const STATUS: &str = "org.a11y.Status";

unsafe extern "C" {
    /// GTK 4.14, on Linux only; not in the Rust bindings.
    fn gtk_at_spi_socket_new(
        bus_name: *const c_char,
        object_path: *const c_char,
        error: *mut *mut glib::ffi::GError,
    ) -> *mut gtk::ffi::GtkAccessible;
}

fn socket(plug: &str) -> Option<gtk::Accessible> {
    // ":1.7:/org/a11y/atspi/accessible/3"
    let (bus, path) = plug.split_once(":/")?;
    let (bus, path) = (CString::new(bus).ok()?, CString::new(format!("/{path}")).ok()?);
    let mut error = std::ptr::null_mut();
    // SAFETY: two strings that live for the call; the object is ours
    unsafe {
        let socket = gtk_at_spi_socket_new(bus.as_ptr(), path.as_ptr(), &mut error);
        if !error.is_null() {
            let error: glib::Error = from_glib_full(error);
            log::warn!("accessibility: {error}");
        }
        from_glib_full::<_, Option<gtk::Accessible>>(socket)
    }
}

/// Watches whether anything reads the screen.
pub(crate) fn start() {
    match std::env::var("SURF_ACCESSIBILITY").as_deref() {
        Ok("0") => return,
        Ok("1") => return set(true),
        _ => {}
    }
    gio::DBusProxy::for_bus(
        gio::BusType::Session,
        gio::DBusProxyFlags::NONE,
        None,
        "org.a11y.Bus",
        "/org/a11y/bus",
        STATUS,
        None::<&gio::Cancellable>,
        |proxy| {
            let Ok(proxy) = proxy else { return };
            let read = |proxy: &gio::DBusProxy| {
                ["ScreenReaderEnabled", "IsEnabled"]
                    .iter()
                    .any(|p| proxy.cached_property(p).and_then(|v| v.get::<bool>()) == Some(true))
            };
            set(read(&proxy));
            proxy.connect_local("g-properties-changed", false, move |args| {
                if let Some(proxy) = args.first().and_then(|a| a.get::<gio::DBusProxy>().ok()) {
                    set(read(&proxy));
                }
                None
            });
            // for as long as Surf runs
            std::mem::forget(proxy);
        },
    );
}

fn set(on: bool) {
    if ON.get() == on || !post_host_message(&json!({"type": "accessibility", "on": on})) {
        return;
    }
    ON.set(on);
    log::info!("pages for screen readers: {}", if on { "on" } else { "off" });
    each_view(|view| if on { view.plug_in_page() } else { view.unplug_page() });
}

impl WebView {
    pub(crate) fn plug_in_page(&self) {
        let Some(id) = self.browser_id().filter(|_| ON.get()) else { return };
        if self.imp().page_socket.borrow().is_some() {
            return;
        }
        let plug = query_host(&json!({"type": "accessibility_plug", "browser": id}));
        let plug = plug.as_ref().and_then(|p| p["plug"].as_str()).unwrap_or_default();
        let Some(socket) = socket(plug) else {
            log::warn!("accessibility: no tree for browser {id} ({plug})");
            return;
        };
        // The page, then the view's own children: menus and bubbles over the
        // page hang from it (what the page is drawn in is nothing to read).
        let drawn = self.first_child();
        if let Some(drawn) = &drawn {
            drawn.update_state(&[gtk::accessible::State::Hidden(true)]);
        }
        socket.set_accessible_parent(Some(self), drawn.as_ref());
        self.imp().page_socket.replace(Some(socket));
        log::debug!("accessibility: browser {id} at {plug}");
    }

    /// Tells SplashOS's shell each step of scrolling, for its points at the ends
    /// of selected text: Chromium tells the accessibility bus where things are
    /// only a few times a second, and not that it scrolls.
    pub(crate) fn scrolled_to(&self, x: f64, y: f64) {
        let (old_x, old_y) = self.imp().scrolled.replace((x, y));
        if !ON.get() || !self.has_focus() || !self.is_mapped() {
            return;
        }
        let Some(bus) = gio::Application::default().and_then(|app| app.dbus_connection()) else { return };
        let step = (std::process::id(), x - old_x, y - old_y).to_variant();
        let _ = bus.emit_signal(None, "/com/splashos/Surf/Page", "com.splashos.Surf.Page", "Scrolled", Some(&step));
    }

    pub(crate) fn unplug_page(&self) {
        let Some(socket) = self.imp().page_socket.take() else { return };
        socket.set_accessible_parent(None::<&gtk::Accessible>, None::<&gtk::Accessible>);
        if let Some(id) = self.browser_id() {
            post_host_message(&json!({"type": "accessibility_gone", "browser": id}));
        }
    }
}

/// Takes Chromium's helper window off GTK's list of windows.
///
/// Chromium keeps a window it never shows (`CreateDummyWindow` in
/// ui/gtk/gtk_util.cc, for sizes and key events). GTK (up to 4.20 at least)
/// crashes the app when a screen reader asks for a window past the last one
/// while a hidden one is listed (`GetChildAtIndex` in gtkatspiroot.c): what
/// happens when it counts the windows just before one closes.
pub(crate) fn unlist_helper_windows() {
    let windows = gtk::Window::toplevels();
    let unlist = |windows: &gio::ListModel| {
        let Some(list) = windows.downcast_ref::<gio::ListStore>() else { return };
        for i in (0..list.n_items()).rev() {
            let Some(window) = list.item(i).and_downcast::<gtk::Window>() else { continue };
            if window.type_() == gtk::Window::static_type()
                && window.is_realized()
                && !window.is_visible()
                && window.child().is_none()
                && window.application().is_none()
            {
                list.remove(i);
                log::debug!("accessibility: a helper window is off the list");
                // Chromium's for as long as it runs
                std::mem::forget(window);
            }
        }
    };
    unlist(&windows);
    // (it realizes the window just after making it)
    windows.connect_items_changed(move |windows, _, _, added| {
        if added > 0 {
            let windows = windows.clone();
            glib::idle_add_local_full(glib::Priority::HIGH, move || {
                unlist(&windows);
                glib::ControlFlow::Break
            });
        }
    });
}
