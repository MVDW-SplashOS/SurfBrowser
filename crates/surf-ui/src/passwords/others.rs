//! The logins of SplashOS's Passwords app, that has those of password managers
//! (Passbolt, Bitwarden, Proton Pass…): "Passwords…" in the menu of a field to
//! sign in with. It opens the app's search for that field, and the app types
//! what is chosen there; Surf hears nothing of it.

use std::cell::RefCell;

use gtk::prelude::*;
use gtk::{gio, glib};
use surf_engine::WebView;

const NAME: &str = "com.splashos.Passwords";
const PATH: &str = "/com/splashos/Passwords/Fields";
const INTERFACE: &str = "com.splashos.Passwords.Fields";

/// The site of a field, and what it asks for.
type Field = (String, String);

thread_local! {
    /// What the page told of the last right click.
    static FIELD: RefCell<Option<(glib::WeakRef<WebView>, Field)>> = const { RefCell::new(None) };
    /// The item in the menu that is open: the page may tell later than the
    /// menu opens.
    static ITEM: RefCell<Option<(glib::WeakRef<WebView>, glib::WeakRef<gio::SimpleAction>)>> = const { RefCell::new(None) };
}

fn installed() -> bool {
    std::path::Path::new("/usr/bin/splash-passwords").exists() || std::env::var_os("SURF_TEST_PASSWORDS").is_some()
}

pub(super) fn clicked(view: &WebView, origin: &str, asks: &str) {
    FIELD.set((!asks.is_empty()).then(|| (view.downgrade(), (origin.to_string(), asks.to_string()))));
    ITEM.with_borrow(|i| {
        if let Some((v, action)) = i
            && v.upgrade().as_ref() == Some(view)
            && let Some(action) = action.upgrade()
        {
            action.set_enabled(!asks.is_empty());
        }
    });
}

fn field(view: &WebView) -> Option<Field> {
    FIELD.with_borrow(|f| f.as_ref().filter(|(v, _)| v.upgrade().as_ref() == Some(view)).map(|(_, f)| f.clone()))
}

/// The item for the menu of an editable field: it only shows once the page has
/// told that somebody signs in there.
pub fn item(view: &WebView, actions: &gio::SimpleActionGroup) -> Option<gio::Menu> {
    if view.is_tor() || !installed() {
        return None;
    }
    let action = gio::SimpleAction::new("passwords", None);
    action.set_enabled(field(view).is_some());
    let v = view.downgrade();
    action.connect_activate(move |_, _| {
        if let Some(field) = v.upgrade().and_then(|v| field(&v)) {
            // (its window takes the keyboard: not while the menu has it)
            glib::timeout_add_local_once(std::time::Duration::from_millis(100), move || search(field));
        }
    });
    actions.add_action(&action);
    ITEM.set(Some((view.downgrade(), action.downgrade())));
    let section = gio::Menu::new();
    let item = gio::MenuItem::new(Some("Passwords…"), Some("ctx.passwords"));
    item.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
    section.append_item(&item);
    Some(section)
}

fn search(field: Field) {
    glib::spawn_future_local(async move {
        let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else { return };
        let call = bus.call_future(
            Some(NAME),
            PATH,
            INTERFACE,
            "Search",
            Some(&field.to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            10_000,
        );
        if let Err(e) = call.await {
            log::warn!("passwords: the Passwords app does not answer: {e}");
        }
    });
}
