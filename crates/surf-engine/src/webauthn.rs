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

/// A passkey a page would take, listed under its sign-in field.
#[derive(Clone, Debug, PartialEq)]
pub struct OfferedPasskey {
    pub id: String,
    pub name: String,
    pub display_name: String,
}

/// A page waits for a passkey while it shows its sign-in form (conditional
/// mediation): the known ones, and one on a phone or a key.
#[derive(Clone, Debug, PartialEq)]
pub struct PasskeyOffer {
    pub origin: String,
    pub passkeys: Vec<OfferedPasskey>,
}

type Handler = Box<dyn Fn(&WebView, Option<WebAuthnStep>)>;
type OfferHandler = Box<dyn Fn(&WebView, Option<PasskeyOffer>)>;

thread_local! {
    static OFFERS: RefCell<Option<OfferHandler>> = const { RefCell::new(None) };
    static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
}

/// `f` hears each step of a page's WebAuthn request, and None at its end.
pub fn set_webauthn_handler(f: impl Fn(&WebView, Option<WebAuthnStep>) + 'static) {
    HANDLER.with_borrow_mut(|h| *h = Some(Box::new(f)));
}

/// `f` hears that a page takes a passkey in its sign-in field, and None
/// when it no longer does.
pub fn set_passkey_offer_handler(f: impl Fn(&WebView, Option<PasskeyOffer>) + 'static) {
    OFFERS.with_borrow_mut(|h| *h = Some(Box::new(f)));
}

fn offer(m: &Value) -> Option<PasskeyOffer> {
    Some(PasskeyOffer {
        origin: m["origin"].as_str()?.to_string(),
        passkeys: m["passkeys"]
            .as_array()?
            .iter()
            .map(|p| OfferedPasskey { id: text(p, "id"), name: text(p, "name"), display_name: text(p, "display_name") })
            .filter(|p| !p.id.is_empty())
            .collect(),
    })
}

/// "passkey_offer" and "passkey_offer_gone"
pub(crate) fn on_offer(message: &Value) {
    let Some(id) = message["browser"].as_i64() else { return };
    let offer = if message["type"] == "passkey_offer" { offer(message) } else { None };
    log::debug!("passkeys offered: {:?}", offer.as_ref().map(|o| (&o.origin, o.passkeys.len())));
    glib::idle_add_local_once(move || {
        let Some(view) = view_by_browser_id(id as i32) else { return };
        OFFERS.with_borrow(|h| {
            if let Some(h) = h {
                h(&view, offer);
            }
        });
    });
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
    /// The passkey picked under the page's field; None: one on another
    /// device, which the steps of [`set_webauthn_handler`] then ask for.
    pub fn use_passkey(&self, id: Option<&str>) {
        if let Some(browser) = self.browser_id() {
            let mut message = json!({"type": "passkey_use", "browser": browser});
            if let Some(id) = id {
                message["id"] = id.into();
            }
            post_host_message(&message);
        }
    }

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
    fn offers() {
        let o =
            offer(&json!({"origin": "https://a.example", "passkeys": [{"id": "AQ==", "name": "max"}, {}]})).unwrap();
        assert_eq!((o.origin.as_str(), o.passkeys.len()), ("https://a.example", 1));
        assert_eq!((o.passkeys[0].name.as_str(), o.passkeys[0].display_name.as_str()), ("max", ""));
        assert!(offer(&json!({"type": "passkey_offer"})).is_none());
    }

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
