//! Sites asking for a USB, serial, HID or Bluetooth device (WebUSB, Web
//! Serial, WebHID, Web Bluetooth).
//!
//! Chromium finds the devices and connects the page to the one picked, but
//! shows them in a bubble of Chrome's own, which a windowless page has no
//! place for: the request did nothing. SplashOS's CEF tells Surf instead:
//! "device_chooser" with the devices, again whenever they change, and
//! "device_chooser_gone" at the end; Surf answers with the user's choice
//! ([`device_chooser_action`]).

use std::cell::RefCell;

use gtk::glib;
use serde_json::{Value, json};

use crate::extension_tabs::post_host_message;
use crate::webview::{WebView, view_by_browser_id};

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub name: String,
    pub paired: bool,
    pub connected: bool,
    /// Bluetooth's signal strength, 0 to 4.
    pub signal: Option<u32>,
}

/// A site's request for a device.
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceChooser {
    /// Which request (several can wait at once).
    pub id: i64,
    /// Such as "example.com wants to connect to a serial port".
    pub title: String,
    /// The button that connects ("Connect").
    pub ok: String,
    /// Shown when no device is found.
    pub none: String,
    pub multiple: bool,
    /// Searching again is possible (Bluetooth).
    pub can_rescan: bool,
    pub scanning: bool,
    /// Bluetooth is off.
    pub adapter_off: bool,
    /// The system does not let the browser use Bluetooth.
    pub unauthorized: bool,
    pub devices: Vec<Device>,
}

type Handler = Box<dyn Fn(&WebView, i64, Option<DeviceChooser>)>;

thread_local! {
    static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
}

/// `f` hears a page's device requests (by id), again when their devices
/// change, and None when one ends.
pub fn set_device_chooser_handler(f: impl Fn(&WebView, i64, Option<DeviceChooser>) + 'static) {
    HANDLER.with_borrow_mut(|h| *h = Some(Box::new(f)));
}

fn chooser(m: &Value) -> Option<DeviceChooser> {
    let text = |k: &str| m[k].as_str().unwrap_or_default().to_string();
    Some(DeviceChooser {
        id: m["chooser"].as_i64()?,
        title: text("title"),
        ok: text("ok"),
        none: text("none"),
        multiple: m["multiple"] == true,
        can_rescan: m["rescan"] == true,
        scanning: m["refreshing"] == true,
        adapter_off: m["adapter_off"] == true,
        unauthorized: m["unauthorized"] == true,
        devices: m["options"]
            .as_array()
            .map(|list| {
                list.iter()
                    .map(|d| Device {
                        name: d["name"].as_str().unwrap_or_default().to_string(),
                        paired: d["paired"] == true,
                        connected: d["connected"] == true,
                        signal: d["signal"].as_u64().map(|s| s as u32),
                    })
                    .collect()
            })
            .unwrap_or_default(),
    })
}

/// "device_chooser" and "device_chooser_gone"
pub(crate) fn on_message(message: &Value) {
    let (Some(browser), Some(id)) = (message["browser"].as_i64(), message["chooser"].as_i64()) else { return };
    let chooser = if message["type"] == "device_chooser" { chooser(message) } else { None };
    log::debug!("device chooser {id}: {:?}", chooser.as_ref().map(|c| (&c.title, c.devices.len())));
    // not inside Chromium's own call
    glib::idle_add_local_once(move || {
        let handled = view_by_browser_id(browser as i32)
            .is_some_and(|view| HANDLER.with_borrow(|h| h.as_ref().map(|h| h(&view, id, chooser.clone())).is_some()));
        if !handled && chooser.is_some() {
            device_chooser_action(id, "cancel", &[]);
        }
    });
}

/// The user's answer to request `id`: "select" (with the devices'
/// indices), "cancel", or "rescan".
pub fn device_chooser_action(id: i64, action: &str, indices: &[usize]) {
    post_host_message(&json!({"type": "device_chooser_action", "chooser": id, "action": action, "indices": indices}));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_chooser() {
        let m = json!({"type": "device_chooser", "chooser": 3, "browser": 1, "title": "a wants a port",
            "ok": "Connect", "none": "No compatible devices found.", "multiple": false, "rescan": true,
            "refreshing": true, "options": [{"name": "ttyS0", "paired": false, "connected": false},
            {"name": "Keyboard", "paired": true, "connected": true, "signal": 3}]});
        let c = chooser(&m).unwrap();
        assert_eq!(
            (c.id, c.title.as_str(), c.ok.as_str(), c.can_rescan, c.scanning),
            (3, "a wants a port", "Connect", true, true)
        );
        assert_eq!(c.devices[1], Device { name: "Keyboard".into(), paired: true, connected: true, signal: Some(3) });
        assert_eq!(c.devices[0].signal, None);
    }
}
