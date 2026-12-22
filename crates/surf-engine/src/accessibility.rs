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
        socket.set_accessible_parent(Some(self), None::<&gtk::Accessible>);
        self.imp().page_socket.replace(Some(socket));
        log::debug!("accessibility: browser {id} at {plug}");
    }

    pub(crate) fn unplug_page(&self) {
        let Some(socket) = self.imp().page_socket.take() else { return };
        socket.set_accessible_parent(None::<&gtk::Accessible>, None::<&gtk::Accessible>);
        if let Some(id) = self.browser_id() {
            post_host_message(&json!({"type": "accessibility_gone", "browser": id}));
        }
    }
}
