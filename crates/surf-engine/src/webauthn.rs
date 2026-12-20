//! Passkeys and security keys (WebAuthn).
//!
//! Chromium runs the request: it talks to USB security keys, to a phone
//! (hybrid: a QR code, then Bluetooth), and to the page. What the user must
//! do it shows in a dialog of Chrome's own, which a windowless page has no
//! place for: the request waited until it timed out. SplashOS's CEF tells
//! Surf instead: "webauthn" with the step and its choices, again at each
//! change, and "webauthn_gone" at the end; Surf answers with the user's
//! choice ([`WebView::webauthn_action`]).

use std::cell::RefCell;

use gtk::glib;
use serde_json::{Value, json};

use crate::extension_tabs::post_host_message;
use crate::webview::{WebView, view_by_browser_id};

/// A way to go on: a passkey on a device, a security key, a phone.
#[derive(Clone, Debug, PartialEq)]
pub struct WebAuthnChoice {
    pub name: String,
    pub description: String,
    /// "passkey", "usb", "phone", "this-device", "password" or "other"
    pub kind: String,
}

/// An account the site has a passkey for.
#[derive(Clone, Debug, PartialEq)]
pub struct WebAuthnAccount {
    pub name: String,
    pub display_name: String,
    /// The password manager it is in, when it is in one.
    pub provider: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WebAuthnPin {
    pub min: u32,
    /// Tries left before the key locks.
    pub attempts: Option<u32>,
    /// "wrong", "short", "same", "invalid" or "locked" (fingerprint locked)
    pub error: Option<String>,
}

/// What a WebAuthn request needs from the user now.
#[derive(Clone, Debug, PartialEq)]
pub struct WebAuthnStep {
    /// Chromium's name for it, such as "MechanismSelection",
    /// "UsbInsertAndActivate", "CableV2QRCode", "ClientPinEntry",
    /// "SelectAccount", "TimedOut".
    pub step: String,
    /// Making a passkey (else signing in with one).
    pub create: bool,
    /// The site (relying party id).
    pub site: String,
    pub private: bool,
    pub choices: Vec<WebAuthnChoice>,
    /// The one choice to offer first (step "SelectPriorityMechanism").
    pub priority: Option<usize>,
    pub accounts: Vec<WebAuthnAccount>,
    /// Steps that ask for the key's PIN.
    pub pin: Option<WebAuthnPin>,
    /// For a phone to scan (FIDO:/ address).
    pub qr: Option<String>,
    pub can_retry: bool,
}

type Handler = Box<dyn Fn(&WebView, Option<WebAuthnStep>)>;

thread_local! {
    static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
}

/// `f` hears each step of a page's WebAuthn request, and None at its end.
pub fn set_webauthn_handler(f: impl Fn(&WebView, Option<WebAuthnStep>) + 'static) {
    HANDLER.with_borrow_mut(|h| *h = Some(Box::new(f)));
}

fn text(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

fn step(m: &Value) -> Option<WebAuthnStep> {
    let list = |k: &str| m[k].as_array().cloned().unwrap_or_default();
    Some(WebAuthnStep {
        step: m["step"].as_str().filter(|s| !s.is_empty())?.to_string(),
        create: m["create"] == true,
        site: text(m, "site"),
        private: m["private"] == true,
        choices: list("mechanisms")
            .iter()
            .map(|c| WebAuthnChoice {
                name: text(c, "name"),
                description: text(c, "description"),
                kind: text(c, "kind"),
            })
            .collect(),
        priority: m["priority"].as_u64().map(|p| p as usize),
        accounts: list("accounts")
            .iter()
            .map(|a| WebAuthnAccount {
                name: text(a, "name"),
                display_name: text(a, "display_name"),
                provider: a["provider"].as_str().map(str::to_string),
            })
            .collect(),
        pin: m["pin"].as_object().map(|_| WebAuthnPin {
            min: m["pin"]["min"].as_u64().unwrap_or(4) as u32,
            attempts: m["pin"]["attempts"].as_u64().map(|a| a as u32),
            error: m["pin"]["error"].as_str().map(str::to_string),
        }),
        qr: m["qr"].as_str().filter(|q| !q.is_empty()).map(str::to_string),
        can_retry: m["can_retry"] != false,
    })
}

/// "webauthn" and "webauthn_gone"
pub(crate) fn on_message(message: &Value) {
    let Some(id) = message["browser"].as_i64() else { return };
    let step = if message["type"] == "webauthn" { step(message) } else { None };
    log::debug!("webauthn: {:?}", step.as_ref().map(|s| (&s.step, s.choices.len(), s.accounts.len())));
    // not inside Chromium's own change of the model
    glib::idle_add_local_once(move || {
        let Some(view) = view_by_browser_id(id as i32) else { return };
        HANDLER.with_borrow(|h| match h {
            Some(h) => h(&view, step),
            None => view.webauthn_action("cancel", None),
        });
    });
}

impl WebView {
    /// The user's answer: "cancel", "retry", "confirm", "bluetooth" (turn
    /// it on), "mechanism" or "account" (with the index of the choice).
    pub fn webauthn_action(&self, action: &str, index: Option<usize>) {
        if let Some(id) = self.browser_id() {
            post_host_message(&json!({"type": "webauthn_action", "browser": id, "action": action, "index": index}));
        }
    }

    /// The security key's PIN.
    pub fn webauthn_pin(&self, pin: &str) {
        if let Some(id) = self.browser_id() {
            post_host_message(&json!({"type": "webauthn_action", "browser": id, "action": "pin", "pin": pin}));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps() {
        let s = step(&json!({"type": "webauthn", "browser": 1, "step": "ClientPinEntry", "create": false,
            "site": "example.com", "mechanisms": [{"name": "USB security key", "description": "", "kind": "usb"}],
            "accounts": [{"name": "max", "display_name": "Max"}], "pin": {"min": 4, "attempts": 7, "error": "wrong"},
            "can_retry": true}))
        .unwrap();
        assert_eq!((s.step.as_str(), s.site.as_str(), s.create), ("ClientPinEntry", "example.com", false));
        assert_eq!(s.choices[0].kind, "usb");
        assert_eq!(s.accounts[0].display_name, "Max");
        let pin = s.pin.unwrap();
        assert_eq!((pin.min, pin.attempts, pin.error.as_deref()), (4, Some(7), Some("wrong")));
        assert_eq!(s.qr, None);
        assert!(step(&json!({"type": "webauthn", "browser": 1})).is_none());
    }
}
