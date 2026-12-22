//! Casting a page's video or presentation to a TV or speaker.
//!
//! Chromium finds the devices and talks to them; which one, it asks in a
//! popup of Chrome's own toolbar, which a windowless page has no place for
//! (it floated over the tabs, and took Surf down on some computers).
//! SplashOS's CEF asks Surf instead: "cast_devices" with the devices, again
//! whenever they change, until [`WebView::close_cast`].

use std::cell::RefCell;

use gtk::glib;
use serde_json::{Value, json};

use crate::extension_tabs::post_host_message;
use crate::webview::{WebView, view_by_browser_id};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CastState {
    Available,
    Connecting,
    Connected,
    Disconnecting,
    Unavailable,
}

/// What goes to a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CastMode {
    /// What the page wants shown there: its video, its slides.
    Page,
    /// The whole tab as it looks here.
    Tab,
    Screen,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CastDevice {
    pub id: String,
    pub name: String,
    pub state: CastState,
    /// What it can show.
    pub modes: Vec<CastMode>,
    /// A speaker, or a group of them.
    pub audio: bool,
    /// What it shows now, for [`WebView::stop_casting`].
    pub route: Option<String>,
    /// That in words.
    pub playing: Option<String>,
    /// What went wrong.
    pub issue: Option<String>,
}

type Handler = Box<dyn Fn(&WebView, Option<Vec<CastDevice>>)>;

thread_local! {
    static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
}

/// `f` hears that a page wants to cast, with the devices; again when they
/// change; and None when the page is gone.
pub fn set_cast_handler(f: impl Fn(&WebView, Option<Vec<CastDevice>>) + 'static) {
    HANDLER.with_borrow_mut(|h| *h = Some(Box::new(f)));
}

fn device(v: &Value) -> Option<CastDevice> {
    let text = |k: &str| v[k].as_str().filter(|t| !t.is_empty()).map(str::to_string);
    Some(CastDevice {
        id: text("id")?,
        name: text("name").unwrap_or_else(|| "Unnamed Device".into()),
        state: match v["state"].as_str()? {
            "available" => CastState::Available,
            "connecting" => CastState::Connecting,
            "connected" => CastState::Connected,
            "disconnecting" => CastState::Disconnecting,
            _ => CastState::Unavailable,
        },
        modes: match v["modes"].as_array() {
            Some(modes) => modes
                .iter()
                .filter_map(|m| match m.as_str()? {
                    "page" => Some(CastMode::Page),
                    "tab" => Some(CastMode::Tab),
                    "screen" => Some(CastMode::Screen),
                    _ => None,
                })
                .collect(),
            // (a CEF before 158.0.7.18)
            None => vec![CastMode::Page],
        },
        audio: v["audio"] == true,
        route: text("route"),
        playing: text("playing"),
        issue: text("issue"),
    })
}

/// "cast_devices" and "cast_gone"
pub(crate) fn on_message(message: &Value) {
    let Some(id) = message["browser"].as_i64() else { return };
    let devices = message["devices"].as_array().map(|d| d.iter().filter_map(device).collect::<Vec<_>>());
    // not inside Chromium's own update of them
    glib::idle_add_local_once(move || {
        let Some(view) = view_by_browser_id(id as i32) else { return };
        // a device on the local network tells who a Tor user is
        if view.is_tor() && devices.is_some() {
            return view.close_cast();
        }
        HANDLER.with_borrow(|h| match h {
            Some(h) => h(&view, devices),
            None => view.close_cast(),
        });
    });
}

impl WebView {
    fn cast(&self, kind: &str, key: &str, value: &str) {
        if let Some(id) = self.browser_id() {
            post_host_message(&json!({"type": kind, "browser": id, key: value}));
        }
    }

    /// Asks for a device for this tab or the screen, without the page having
    /// asked; the handler hears of them. False when this CEF cannot.
    pub fn open_cast(&self) -> bool {
        !self.is_tor()
            && self.browser_id().is_some_and(|id| post_host_message(&json!({"type": "cast_open", "browser": id})))
    }

    /// Shows `mode` on this device.
    pub fn cast_to(&self, device: &str, mode: CastMode) {
        let mode = match mode {
            CastMode::Page => "page",
            CastMode::Tab => "tab",
            CastMode::Screen => "screen",
        };
        if let Some(id) = self.browser_id() {
            post_host_message(&json!({"type": "cast_start", "browser": id, "device": device, "mode": mode}));
        }
    }

    pub fn stop_casting(&self, route: &str) {
        self.cast("cast_stop", "route", route);
    }

    /// No (other) device is picked. What is being cast goes on.
    pub fn close_cast(&self) {
        self.cast("cast_close", "", "");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices() {
        let d = device(&json!({"id": "cast:1", "name": "TV", "state": "connected", "audio": false, "route": "r",
            "playing": ""}))
        .unwrap();
        assert_eq!((d.name.as_str(), d.state, d.route.as_deref()), ("TV", CastState::Connected, Some("r")));
        assert_eq!((d.playing, d.issue, d.modes), (None, None, vec![CastMode::Page]));
        let d = device(&json!({"id": "1", "state": "available", "modes": ["tab", "screen", "?"]})).unwrap();
        assert_eq!(d.modes, [CastMode::Tab, CastMode::Screen]);
        assert!(device(&json!({"name": "TV"})).is_none());
        for (name, state) in [
            ("available", CastState::Available),
            ("connecting", CastState::Connecting),
            ("disconnecting", CastState::Disconnecting),
            ("gone", CastState::Unavailable),
        ] {
            let d = device(&json!({"id": "1", "state": name})).unwrap();
            assert_eq!((d.state, d.name.as_str()), (state, "Unnamed Device"));
        }
    }
}
