//! Passkeys and security keys: the dialog a page's WebAuthn request shows
//! while it needs the user (surf-engine's webauthn.rs). One per tab; its
//! content follows Chromium's steps.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};
use surf_engine::{WebAuthnChoice, WebAuthnStep, WebView};

struct Prompt {
    view: glib::WeakRef<WebView>,
    dialog: adw::Dialog,
    content: gtk::Box,
    last: RefCell<Option<WebAuthnStep>>,
}

thread_local! {
    static OPEN: RefCell<Vec<Rc<Prompt>>> = const { RefCell::new(Vec::new()) };
}

pub fn install() {
    surf_engine::set_webauthn_handler(|view, step| {
        let open = OPEN.with_borrow(|o| o.iter().find(|p| p.view.upgrade().as_ref() == Some(view)).cloned());
        let done = step.as_ref().is_none_or(|s| matches!(s.step.as_str(), "Closed" | "NotStarted"));
        match (open, step) {
            (Some(prompt), _) if done => close(&prompt),
            (Some(prompt), Some(step)) => prompt.show(step),
            (None, Some(step)) if !done && shows_dialog(&step.step) => ask(view, step),
            _ => {}
        }
    });
}

/// Steps Chrome shows no dialog for: passkeys offered in a form field's
/// suggestions, a passkey upgrade, waiting for Google Password Manager.
fn shows_dialog(step: &str) -> bool {
    !matches!(step, "PasskeyAutofill" | "PasskeyUpgrade" | "NotStarted" | "Closed")
}

fn close(prompt: &Rc<Prompt>) {
    OPEN.with_borrow_mut(|o| o.retain(|p| !Rc::ptr_eq(p, prompt)));
    prompt.dialog.force_close();
}

fn ask(view: &WebView, step: WebAuthnStep) {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(24)
        .margin_start(18)
        .margin_end(18)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&content));
    let dialog = adw::Dialog::builder().content_width(crate::ui::FORM_WIDTH).child(&toolbar).build();
    let prompt = Rc::new(Prompt { view: view.downgrade(), dialog, content, last: RefCell::default() });
    let weak = Rc::downgrade(&prompt);
    // closed by the user (Escape, the close button): the request ends
    prompt.dialog.connect_close_attempt(move |dialog| {
        if let Some(prompt) = weak.upgrade() {
            OPEN.with_borrow_mut(|o| o.retain(|p| !Rc::ptr_eq(p, &prompt)));
            if let Some(view) = prompt.view.upgrade() {
                view.webauthn_action("cancel", None);
            }
        }
        dialog.force_close();
    });
    prompt.dialog.set_can_close(false);
    OPEN.with_borrow_mut(|o| o.push(prompt.clone()));
    prompt.show(step);
    prompt.dialog.present(Some(view));
}

/// What the step asks, in words: a heading and what to do.
fn words(step: &WebAuthnStep) -> (String, String) {
    let site = &step.site;
    let (heading, body) = match step.step.as_str() {
        "MechanismSelection" | "SelectPriorityMechanism" => (
            if step.create { "Create a Passkey" } else { "Sign In with a Passkey" },
            format!("Choose where the passkey for {site} is."),
        ),
        "UsbInsertAndActivate" => ("Use Your Security Key", "Insert your security key and touch it.".into()),
        "CableV2QRCode" => (
            "Use a Phone or Tablet",
            "Scan this code with the camera of the phone or tablet that has your passkey. Bluetooth must be on on \
             both."
                .into(),
        ),
        "CableV2Connecting" => ("Connecting to Your Phone…", "Keep Bluetooth on on both devices.".into()),
        "CableV2Connected" => ("Check Your Phone", "Go on on your phone or tablet.".into()),
        "CableV2Error" => ("Your Phone Could Not Be Reached", "Check that Bluetooth is on, and try again.".into()),
        "BlePowerOnAutomatic" => ("Turn On Bluetooth", "A phone or tablet is reached over Bluetooth.".into()),
        "BlePowerOnManual" => ("Turn On Bluetooth", "Turn on Bluetooth in Settings to use a phone or tablet.".into()),
        "ClientPinEntry" => ("Enter Your Security Key’s PIN", String::new()),
        "ClientPinSetup" => ("Choose a PIN for Your Security Key", "You will need it to use the key.".into()),
        "ClientPinChange" => ("Choose a New PIN", "Your security key needs a new PIN.".into()),
        "ClientPinTapAgain" => ("Touch Your Security Key Again", String::new()),
        "ClientPinErrorSoftBlock" => {
            ("Too Many Wrong PINs", "Remove your security key, insert it again, and try again.".into())
        }
        "ClientPinErrorHardBlock" => (
            "Your Security Key Is Locked",
            "It took too many wrong PINs. Reset the key to use it again; its passkeys are lost then.".into(),
        ),
        "ClientPinErrorAuthenticatorRemoved" => ("Your Security Key Was Removed", String::new()),
        "InlineBioEnrollment" => ("Add a Fingerprint", "Touch your security key’s fingerprint sensor.".into()),
        "RetryInternalUserVerification" => {
            ("Fingerprint Not Recognized", "Touch your security key’s fingerprint sensor again.".into())
        }
        "ResidentCredentialConfirmation" => {
            ("Save a Passkey on Your Security Key?", format!("{site} will keep a record of your account on the key."))
        }
        "OffTheRecordInterstitial" => (
            "Create a Passkey in a Private Window?",
            format!("The passkey for {site} stays after you close this window."),
        ),
        "SelectAccount" | "PreSelectAccount" => ("Choose an Account", format!("Sign in to {site} as:")),
        "TimedOut" => ("The Request Timed Out", "Nothing happened in time.".into()),
        "KeyNotRegistered" => ("Unknown Security Key", format!("This security key has no passkey for {site}.")),
        "KeyAlreadyRegistered" => {
            ("Security Key in Use Already", format!("This security key has a passkey for {site} already."))
        }
        "MissingCapability" => ("This Key Can’t Be Used", format!("{site} needs a feature this key lacks.")),
        "StorageFull" => ("Your Security Key Is Full", "Remove a passkey from it to save another.".into()),
        "ErrorNoAvailableTransports" => {
            ("No Way to Use a Passkey", "Insert a security key, or use a phone or tablet with Bluetooth on.".into())
        }
        "ErrorNoPasskeys" => ("No Passkeys", format!("There are no passkeys for {site} here.")),
        _ if step.step.starts_with("Error") => ("Something Went Wrong", "The request could not be completed.".into()),
        _ => (
            if step.create { "Create a Passkey" } else { "Sign In with a Passkey" },
            "Go on on your security key or phone.".into(),
        ),
    };
    (heading.to_string(), body)
}

fn is_error(step: &str) -> bool {
    step.starts_with("Error")
        || matches!(
            step,
            "TimedOut"
                | "KeyNotRegistered"
                | "KeyAlreadyRegistered"
                | "MissingCapability"
                | "StorageFull"
                | "CableV2Error"
                | "ClientPinErrorSoftBlock"
                | "ClientPinErrorHardBlock"
                | "ClientPinErrorAuthenticatorRemoved"
        )
}

fn waits(step: &str) -> bool {
    matches!(
        step,
        "UsbInsertAndActivate"
            | "CableV2Connecting"
            | "CableV2Connected"
            | "ClientPinTapAgain"
            | "InlineBioEnrollment"
            | "RetryInternalUserVerification"
    )
}

fn icon(kind: &str) -> &'static str {
    match kind {
        "usb" => "media-removable-symbolic",
        "phone" => "phone-symbolic",
        "password" => "dialog-password-symbolic",
        "this-device" => "computer-symbolic",
        _ => "dialog-password-symbolic",
    }
}

impl Prompt {
    fn show(self: &Rc<Self>, step: WebAuthnStep) {
        if self.last.borrow().as_ref() == Some(&step) {
            return;
        }
        while let Some(child) = self.content.first_child() {
            self.content.remove(&child);
        }
        self.dialog.set_title(if step.create { "Create a Passkey" } else { "Sign In" });
        let (heading, body) = words(&step);
        let title = gtk::Label::builder().label(&heading).wrap(true).css_classes(["title-2"]).build();
        if waits(&step.step) {
            let spinner = adw::Spinner::builder().width_request(32).height_request(32).build();
            self.content.append(&spinner);
        }
        self.content.append(&title);
        if !body.is_empty() {
            let label = gtk::Label::builder()
                .label(&body)
                .wrap(true)
                .justify(gtk::Justification::Center)
                .max_width_chars(40)
                .build();
            self.content.append(&label);
        }
        let site = gtk::Label::builder().label(&step.site).css_classes(["dim-label", "caption"]).build();
        self.content.append(&site);

        match step.step.as_str() {
            "CableV2QRCode" => {
                if let Some(qr) = step.qr.as_deref().and_then(qr_texture) {
                    let picture = gtk::Picture::builder()
                        .paintable(&qr)
                        .can_shrink(false)
                        .halign(gtk::Align::Center)
                        .css_classes(["card"])
                        .build();
                    self.content.append(&picture);
                }
                // a security key instead (the phone's own choice is this one)
                let others: Vec<_> = step.choices.iter().enumerate().filter(|(_, c)| c.kind != "phone").collect();
                self.add_choices(&others);
            }
            "ClientPinEntry" | "ClientPinSetup" | "ClientPinChange" => self.add_pin(&step),
            "SelectAccount" | "PreSelectAccount" => self.add_accounts(&step),
            "MechanismSelection" => {
                let all: Vec<_> = step.choices.iter().enumerate().collect();
                self.add_choices(&all);
            }
            "SelectPriorityMechanism" => {
                if let Some(c) = step.priority.and_then(|i| step.choices.get(i)) {
                    let label = gtk::Label::builder().label(&c.name).css_classes(["heading"]).build();
                    self.content.append(&label);
                }
            }
            _ => {}
        }
        self.add_buttons(&step);
        self.last.replace(Some(step));
    }

    fn act(&self, action: &str, index: Option<usize>) {
        if let Some(view) = self.view.upgrade() {
            view.webauthn_action(action, index);
        }
    }

    fn add_choices(self: &Rc<Self>, choices: &[(usize, &WebAuthnChoice)]) {
        if choices.is_empty() {
            return;
        }
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        for (index, choice) in choices {
            let row = adw::ActionRow::builder().title(&choice.name).activatable(true).build();
            if !choice.description.is_empty() {
                row.set_subtitle(&choice.description);
            }
            row.add_prefix(&gtk::Image::from_icon_name(icon(&choice.kind)));
            row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            let weak = Rc::downgrade(self);
            let index = *index;
            row.connect_activated(move |_| {
                if let Some(prompt) = weak.upgrade() {
                    prompt.act("mechanism", Some(index));
                }
            });
            list.append(&row);
        }
        self.content.append(&list);
    }

    fn add_accounts(self: &Rc<Self>, step: &WebAuthnStep) {
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        for (index, account) in step.accounts.iter().enumerate() {
            let (title, subtitle) = match (account.display_name.is_empty(), account.name.is_empty()) {
                (false, false) if account.display_name != account.name => (&account.display_name, &account.name),
                (false, _) => (&account.display_name, &String::new()),
                _ => (&account.name, &String::new()),
            };
            let row = adw::ActionRow::builder().title(glib::markup_escape_text(title)).activatable(true).build();
            let subtitle = match &account.provider {
                Some(p) if subtitle.is_empty() => p.clone(),
                Some(p) => format!("{subtitle} · {p}"),
                None => subtitle.clone(),
            };
            if !subtitle.is_empty() {
                row.set_subtitle(&glib::markup_escape_text(&subtitle));
            }
            row.add_prefix(&gtk::Image::from_icon_name("avatar-default-symbolic"));
            let weak = Rc::downgrade(self);
            row.connect_activated(move |_| {
                if let Some(prompt) = weak.upgrade() {
                    prompt.act("account", Some(index));
                }
            });
            list.append(&row);
        }
        self.content.append(&list);
    }

    fn add_pin(self: &Rc<Self>, step: &WebAuthnStep) {
        let Some(pin) = &step.pin else { return };
        let new = step.step != "ClientPinEntry";
        let group =
            gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        let first = adw::PasswordEntryRow::builder().title(if new { "New PIN" } else { "PIN" }).build();
        group.append(&first);
        let second = adw::PasswordEntryRow::builder().title("Repeat the PIN").build();
        if new {
            group.append(&second);
        }
        self.content.append(&group);
        let error = gtk::Label::builder().wrap(true).css_classes(["error"]).build();
        let told = match pin.error.as_deref() {
            Some("wrong") => "Wrong PIN.".to_string(),
            Some("short") => format!("The PIN needs at least {} characters.", pin.min),
            Some("same") => "The new PIN must differ from the old one.".into(),
            Some("invalid") => "The PIN has characters a security key does not take.".into(),
            Some("locked") => "Fingerprints are locked: enter the PIN instead.".into(),
            _ => String::new(),
        };
        let attempts = match pin.attempts {
            Some(n) if n <= 3 => format!(" {n} tries left before the key locks."),
            _ => String::new(),
        };
        error.set_label(format!("{told}{attempts}").trim());
        error.set_visible(!error.label().is_empty());
        self.content.append(&error);
        let ok = gtk::Button::builder()
            .label("Continue")
            .css_classes(["suggested-action", "pill"])
            .halign(gtk::Align::Center)
            .sensitive(false)
            .build();
        let min = pin.min as usize;
        let check = {
            let (first, second, ok) = (first.downgrade(), second.downgrade(), ok.downgrade());
            move || {
                let (Some(first), Some(ok)) = (first.upgrade(), ok.upgrade()) else { return };
                let long = first.text().chars().count() >= min;
                // (the second row is only there, and only lives, for a new PIN)
                ok.set_sensitive(long && (!new || second.upgrade().is_some_and(|s| s.text() == first.text())));
            }
        };
        first.connect_changed(glib::clone!(
            #[strong]
            check,
            move |_| check()
        ));
        second.connect_changed(glib::clone!(
            #[strong]
            check,
            move |_| check()
        ));
        let view = self.view.clone();
        let send = glib::clone!(
            #[weak]
            first,
            #[weak]
            ok,
            move || {
                if !ok.is_sensitive() {
                    return;
                }
                ok.set_sensitive(false);
                if let Some(view) = view.upgrade() {
                    view.webauthn_pin(&first.text());
                }
            }
        );
        ok.connect_clicked(glib::clone!(
            #[strong]
            send,
            move |_| send()
        ));
        first.connect_entry_activated(glib::clone!(
            #[strong]
            send,
            move |_| send()
        ));
        second.connect_entry_activated(move |_| send());
        self.content.append(&ok);
        first.grab_focus();
    }

    fn add_buttons(self: &Rc<Self>, step: &WebAuthnStep) {
        let row = gtk::Box::builder().spacing(12).halign(gtk::Align::Center).margin_top(6).build();
        let button = |label: &str, action: &'static str, suggested: bool| {
            let b = gtk::Button::builder().label(label).css_classes(["pill"]).build();
            if suggested {
                b.add_css_class("suggested-action");
            }
            let weak = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                if let Some(prompt) = weak.upgrade() {
                    prompt.act(action, None);
                }
            });
            b
        };
        let error = is_error(&step.step);
        row.append(&button(if error { "Close" } else { "Cancel" }, "cancel", false));
        match step.step.as_str() {
            "SelectPriorityMechanism" | "ResidentCredentialConfirmation" | "OffTheRecordInterstitial" => {
                row.append(&button("Continue", "confirm", true));
            }
            "BlePowerOnAutomatic" => row.append(&button("Turn On Bluetooth", "bluetooth", true)),
            _ if error && step.can_retry && step.step != "ClientPinErrorHardBlock" => {
                row.append(&button("Try Again", "retry", true));
            }
            _ => {}
        }
        self.content.append(&row);
    }
}

/// The code as black squares on white, a few pixels each, with the quiet
/// zone around it that scanners need.
fn qr_texture(text: &str) -> Option<gdk::Texture> {
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    let modules = code.width();
    let dark: Vec<bool> = code.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect();
    const SCALE: usize = 5;
    const QUIET: usize = 4;
    let side = (modules + 2 * QUIET) * SCALE;
    let mut pixels = vec![255u8; side * side];
    for y in 0..modules {
        for x in 0..modules {
            if !dark[y * modules + x] {
                continue;
            }
            for dy in 0..SCALE {
                let row = ((y + QUIET) * SCALE + dy) * side + (x + QUIET) * SCALE;
                pixels[row..row + SCALE].fill(0);
            }
        }
    }
    let bytes = glib::Bytes::from_owned(pixels);
    Some(gdk::MemoryTexture::new(side as i32, side as i32, gdk::MemoryFormat::G8, &bytes, side).upcast())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_codes() {
        let texture = qr_texture("FIDO:/1234567890123456789012345678901234567890").unwrap();
        assert_eq!(texture.width(), texture.height());
        assert!(texture.width() > 100);
    }

    #[test]
    fn every_step_has_words() {
        let mut seen = std::collections::HashMap::new();
        for name in [
            "MechanismSelection",
            "SelectPriorityMechanism",
            "UsbInsertAndActivate",
            "CableV2QRCode",
            "CableV2Connecting",
            "CableV2Connected",
            "CableV2Error",
            "BlePowerOnAutomatic",
            "BlePowerOnManual",
            "ClientPinEntry",
            "ClientPinSetup",
            "ClientPinChange",
            "ClientPinTapAgain",
            "ClientPinErrorSoftBlock",
            "ClientPinErrorHardBlock",
            "ClientPinErrorAuthenticatorRemoved",
            "InlineBioEnrollment",
            "RetryInternalUserVerification",
            "ResidentCredentialConfirmation",
            "OffTheRecordInterstitial",
            "SelectAccount",
            "PreSelectAccount",
            "TimedOut",
            "KeyNotRegistered",
            "KeyAlreadyRegistered",
            "MissingCapability",
            "StorageFull",
            "ErrorNoAvailableTransports",
            "ErrorNoPasskeys",
        ] {
            let step = WebAuthnStep {
                step: name.into(),
                create: true,
                site: "example.com".into(),
                private: false,
                choices: vec![],
                priority: None,
                accounts: vec![],
                pin: None,
                qr: None,
                can_retry: false,
            };
            let (heading, body) = words(&step);
            assert!(!heading.is_empty() && !heading.contains(name), "{name}: {heading}");
            seen.entry((heading, body)).or_insert_with(Vec::new).push(name);
        }
        // only these ask the same
        for same in seen.values().filter(|names| names.len() > 1) {
            assert!(same.iter().all(|n| n.contains("Mechanism") || n.contains("SelectAccount")), "{same:?}");
        }
    }

    #[test]
    fn steps_in_words() {
        let mut step = WebAuthnStep {
            step: "KeyNotRegistered".into(),
            create: false,
            site: "example.com".into(),
            private: false,
            choices: vec![],
            priority: None,
            accounts: vec![],
            pin: None,
            qr: None,
            can_retry: true,
        };
        assert!(words(&step).1.contains("example.com"));
        assert!(is_error(&step.step));
        step.step = "ErrorSomethingNew".into();
        assert_eq!(words(&step).0, "Something Went Wrong");
        step.step = "UsbInsertAndActivate".into();
        assert!(waits(&step.step) && !is_error(&step.step));
        assert!(!shows_dialog("PasskeyAutofill"));
    }

    fn step(name: &str) -> WebAuthnStep {
        WebAuthnStep {
            step: name.into(),
            create: false,
            site: "example.com".into(),
            private: false,
            choices: vec![],
            priority: None,
            accounts: vec![],
            pin: None,
            qr: None,
            can_retry: true,
        }
    }

    fn prompt() -> Rc<Prompt> {
        adw::init().unwrap();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let view = glib::WeakRef::new();
        Rc::new(Prompt { view, dialog: adw::Dialog::new(), content, last: RefCell::default() })
    }

    fn choice(kind: &str, description: &str) -> WebAuthnChoice {
        WebAuthnChoice { name: format!("on {kind}"), description: description.into(), kind: kind.into() }
    }

    #[gtk::test]
    fn choices_and_accounts() {
        use crate::test_widgets::*;
        let p = prompt();
        let kinds = ["usb", "phone", "password", "this-device", "other"];
        let choices: Vec<_> = kinds.iter().map(|k| choice(k, if *k == "usb" { "a key" } else { "" })).collect();
        p.show(WebAuthnStep { choices: choices.clone(), ..step("MechanismSelection") });
        let rows = all::<adw::ActionRow>(&p.content);
        assert_eq!(rows.iter().map(|r| r.title().to_string()).collect::<Vec<_>>(), kinds.map(|k| format!("on {k}")));
        assert_eq!(rows[0].subtitle().as_deref(), Some("a key"));
        rows[0].emit_by_name::<()>("activated", &[]);
        // the same again changes nothing
        p.show(WebAuthnStep { choices: choices.clone(), ..step("MechanismSelection") });
        assert_eq!(all::<adw::ActionRow>(&p.content)[0], rows[0]);
        p.show(WebAuthnStep { choices: choices.clone(), priority: Some(1), ..step("SelectPriorityMechanism") });
        assert!(has(&p.content, "on phone"));
        button(&p.content, "Continue").emit_clicked();
        // a code to scan, or anything that is not the phone
        p.show(WebAuthnStep { choices, qr: Some("FIDO:/1".into()), ..step("CableV2QRCode") });
        assert_eq!(all::<gtk::Picture>(&p.content).len(), 1);
        assert_eq!(all::<adw::ActionRow>(&p.content).len(), 4);
        p.show(step("CableV2QRCode"));
        assert!(all::<gtk::Picture>(&p.content).is_empty() && all::<adw::ActionRow>(&p.content).is_empty());

        let account = |name: &str, display_name: &str, provider: Option<&str>| surf_engine::WebAuthnAccount {
            name: name.into(),
            display_name: display_name.into(),
            provider: provider.map(str::to_string),
        };
        let accounts = vec![
            account("ann@a", "Ann", Some("Keys")),
            account("ann@a", "Ann", None),
            account("", "Ann <3", None),
            account("bo", "", Some("Keys")),
            account("cy", "cy", None),
        ];
        p.show(WebAuthnStep { accounts, ..step("SelectAccount") });
        let rows = all::<adw::ActionRow>(&p.content);
        let shown: Vec<_> = rows.iter().map(|r| (r.title(), r.subtitle().unwrap_or_default())).collect();
        let shown: Vec<_> = shown.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        assert_eq!(shown, [("Ann", "ann@a · Keys"), ("Ann", "ann@a"), ("Ann &lt;3", ""), ("bo", "Keys"), ("cy", "")]);
        rows[1].emit_by_name::<()>("activated", &[]);
    }

    #[gtk::test]
    fn a_pin() {
        use crate::test_widgets::*;
        let p = prompt();
        let pin = |error: Option<&str>, attempts| {
            Some(surf_engine::WebAuthnPin { min: 4, attempts, error: error.map(str::to_string) })
        };
        for (error, attempts, says) in [
            (Some("wrong"), Some(2), "Wrong PIN. 2 tries left before the key locks."),
            (Some("short"), Some(8), "The PIN needs at least 4 characters."),
            (Some("same"), None, "The new PIN must differ"),
            (Some("invalid"), None, "characters a security key does not take"),
            (Some("locked"), None, "Fingerprints are locked"),
            (None, Some(3), "3 tries left"),
        ] {
            p.show(WebAuthnStep { pin: pin(error, attempts), ..step("ClientPinEntry") });
            assert!(has(&p.content, says), "{says}: {:?}", texts(&p.content));
        }
        let ok = button(&p.content, "Continue");
        let fields = all::<adw::PasswordEntryRow>(&p.content);
        assert_eq!(fields.len(), 1);
        fields[0].set_text("123");
        assert!(!ok.is_sensitive());
        fields[0].emit_by_name::<()>("entry-activated", &[]); // (too short: not sent)
        fields[0].set_text("1234");
        assert!(ok.is_sensitive());
        ok.emit_clicked();
        assert!(!ok.is_sensitive()); // once
        // a new one is typed twice
        p.show(WebAuthnStep { pin: pin(None, None), ..step("ClientPinSetup") });
        let (ok, fields) = (button(&p.content, "Continue"), all::<adw::PasswordEntryRow>(&p.content));
        fields[0].set_text("1234");
        assert!(!ok.is_sensitive());
        fields[1].set_text("1234");
        assert!(ok.is_sensitive());
        fields[1].emit_by_name::<()>("entry-activated", &[]);
        assert!(!ok.is_sensitive());
        p.show(step("ClientPinEntry")); // (no PIN asked after all)
        assert!(all::<adw::PasswordEntryRow>(&p.content).is_empty());
    }

    #[gtk::test]
    fn ways_out() {
        use crate::test_widgets::*;
        let p = prompt();
        p.show(step("TimedOut"));
        button(&p.content, "Close").emit_clicked();
        button(&p.content, "Try Again").emit_clicked();
        p.show(step("ClientPinErrorHardBlock"));
        assert!(!has(&p.content, "Try Again"));
        p.show(step("BlePowerOnAutomatic"));
        button(&p.content, "Turn On Bluetooth").emit_clicked();
        p.show(step("UsbInsertAndActivate"));
        assert_eq!(all::<adw::Spinner>(&p.content).len(), 1);
        button(&p.content, "Cancel");
    }
}
