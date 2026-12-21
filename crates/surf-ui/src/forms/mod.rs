//! Addresses and payment cards: in a form that asks for one, a list of the
//! saved ones; after sending a new one, a question whether to save it; and
//! the window to add, change and delete them.
//!
//! As with passwords, a page gets nothing before the user picks an entry.
//! Cards are offered on encrypted pages only, and a card's security code is
//! neither saved nor filled in. Private windows save nothing.

mod manager;
pub mod store;

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::time::Instant;

use adw::prelude::*;
use gtk::{gio, glib};
use surf_engine::{FormEvent, FormKind, WebView};

use crate::passwords::{Choice, hide_list, show_choices};
use crate::prefs::Prefs;
use store::{Address, Card, Cards, NewCard};

pub use manager::show;

const SETTING: &str = "fill-forms";

type Place = Option<(i32, i32, i32, i32)>;

type Sent = (FormKind, BTreeMap<String, String>, Instant);

thread_local! {
    /// What was sent last of each kind, and when.
    static LAST: RefCell<Vec<Sent>> = const { RefCell::new(Vec::new()) };
    /// The question that is on the screen.
    static OPEN: RefCell<glib::WeakRef<adw::AlertDialog>> = RefCell::default();
    static CARDS: RefCell<Option<Rc<Cards>>> = const { RefCell::new(None) };
    /// A closed keyring was already asked to open (once is enough).
    static ASKED: Cell<bool> = const { Cell::new(false) };
    /// Counts the fields entered: an answer for an earlier one is late.
    static FIELD: Cell<u32> = const { Cell::new(0) };
    static LISTENERS: RefCell<Vec<Weak<dyn Fn()>>> = const { RefCell::new(Vec::new()) };
    /// Forms whose values the user did not want saved, in this run.
    static REFUSED: RefCell<Vec<BTreeMap<String, String>>> = const { RefCell::new(Vec::new()) };
}

pub fn install() {
    surf_engine::set_form_handler(|view, event| {
        // not inside CEF's callback
        let view = view.clone();
        glib::idle_add_local_once(move || on_event(&view, event));
    });
}

/// Reads the cards when they were not yet, then runs `f`.
fn with_cards(ask: bool, f: impl FnOnce(Result<Rc<Cards>, String>) + 'static) {
    if let Some(cards) = CARDS.with_borrow(Clone::clone).filter(|c| !(ask && c.locked)) {
        return f(Ok(cards));
    }
    let unlock = ask || !ASKED.replace(true);
    run(
        move || store::cards(unlock),
        |result| {
            f(result.map(|cards| {
                let cards = Rc::new(cards);
                CARDS.set(Some(cards.clone()));
                cards
            }))
        },
    );
}

/// Runs `work` off the main thread.
fn run<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
    done: impl FnOnce(Result<T, String>) + 'static,
) {
    glib::spawn_future_local(async move {
        let result = gio::spawn_blocking(work).await.unwrap_or_else(|_| Err("stopped".into()));
        if let Err(e) = &result {
            log::warn!("cards: {e}");
        }
        done(result);
    });
}

/// Something changed: read again, and tell who shows them.
fn changed() {
    CARDS.set(None);
    let listeners: Vec<_> = LISTENERS.with_borrow_mut(|l| {
        l.retain(|f| f.strong_count() > 0);
        l.iter().filter_map(Weak::upgrade).collect()
    });
    for f in listeners {
        f();
    }
}

fn change_cards(
    work: impl FnOnce() -> Result<(), String> + Send + 'static,
    done: impl FnOnce(Result<(), String>) + 'static,
) {
    run(work, |r| {
        changed();
        done(r);
    });
}

/// Every saved card goes (Delete Profile; addresses are in the profile).
pub(crate) fn delete_cards(done: impl FnOnce() + 'static) {
    change_cards(|| store::cards(true).and_then(|c| store::delete_cards(&c.cards)), |_| done());
}

fn on_event(view: &WebView, event: FormEvent) {
    let on = Prefs::load().get(SETTING).as_bool() != Some(false) && !crate::profiles::is_guest();
    let field = FIELD.get().wrapping_add(1);
    match event {
        FormEvent::Field { origin, kind, at } if on => {
            FIELD.set(field);
            match kind {
                FormKind::Address => offer_addresses(view, &origin, at),
                FormKind::Card if private_connection(&origin) => {
                    let view = view.downgrade();
                    with_cards(false, move |cards| {
                        let (Some(view), Ok(cards)) = (view.upgrade(), cards) else { return };
                        if FIELD.get() == field && view.is_mapped() {
                            offer_cards(&view, &cards.cards, &origin, at);
                        }
                    });
                }
                FormKind::Card => {}
            }
        }
        FormEvent::Field { .. } => {}
        FormEvent::Left => {
            FIELD.set(field);
            hide_list();
        }
        FormEvent::Submitted { origin, kind, values } => {
            hide_list();
            if !on || view.is_private() || REFUSED.with_borrow(|r| r.contains(&values)) {
                return;
            }
            // (the button and the form both tell)
            let now = Instant::now();
            let again = LAST.with_borrow_mut(|l| {
                let same = |(k, v, at): &Sent| *k == kind && *v == values && now.duration_since(*at).as_secs() < 10;
                let again = l.iter().any(same);
                l.retain(|(k, ..)| *k != kind);
                l.push((kind, values.clone(), now));
                again
            });
            if again {
                return;
            }
            match kind {
                FormKind::Address => new_address(view, values),
                FormKind::Card if private_connection(&origin) => new_card(view, values),
                FormKind::Card => {}
            }
        }
    }
}

/// Encrypted, or this computer.
fn private_connection(origin: &str) -> bool {
    let local = |h: &str| h == "localhost" || h == "127.0.0.1" || h == "[::1]";
    let host =
        origin.strip_prefix("http://").map(|h| if h.starts_with('[') { h } else { h.split(':').next().unwrap() });
    origin.starts_with("https://") || host.is_some_and(local)
}

fn offer_addresses(view: &WebView, origin: &str, at: Place) {
    let choices = store::addresses().into_iter().map(|address| {
        let (title, subtitle) = address.lines();
        let (view, origin) = (view.downgrade(), origin.to_string());
        Choice {
            icon: "mark-location-symbolic",
            title,
            subtitle: Some(subtitle).filter(|s| !s.is_empty()),
            chosen: Box::new(move || {
                if let Some(view) = view.upgrade() {
                    view.fill_form(&origin, &address.values());
                }
            }),
        }
    });
    show_choices(view, at, choices.collect(), "Manage Addresses…", show);
}

fn offer_cards(view: &WebView, cards: &[Card], origin: &str, at: Place) {
    let choices = cards.iter().map(|card| {
        let (view, origin, card) = (view.downgrade(), origin.to_string(), card.clone());
        Choice {
            icon: "auth-smartcard-symbolic",
            title: card.title(),
            subtitle: Some(format!("{}, {}", card.expires(), card.holder).trim_end_matches(", ").to_string()),
            chosen: Box::new(move || {
                let (view, origin, c) = (view.clone(), origin.clone(), card.clone());
                let card = card.clone();
                run(
                    move || store::number(&c),
                    move |number| match (view.upgrade(), number) {
                        (Some(view), Ok(number)) => view.fill_form(&origin, &card.values(&number)),
                        (_, Err(_)) => changed(),
                        _ => {}
                    },
                );
            }),
        }
    });
    show_choices(view, at, choices.collect(), "Manage Cards…", show);
}

fn new_address(view: &WebView, values: BTreeMap<String, String>) {
    let address = Address::from_values(&values);
    if address.name.is_empty() || address.street.is_empty() || (address.city.is_empty() && address.postcode.is_empty())
    {
        return;
    }
    if store::addresses().iter().any(|a| a.same_place(&address)) {
        return;
    }
    let (title, subtitle) = address.lines();
    let row = adw::ActionRow::builder().title(glib::markup_escape_text(&title)).build();
    row.set_subtitle(&glib::markup_escape_text(&subtitle));
    ask(view, "Save This Address?", "Surf offers it in other forms that ask for one.", row, values, move |view| {
        let mut all = store::addresses();
        all.push(address.clone());
        let saved = store::save_addresses(&all);
        changed();
        if let (Err(e), Some(view)) = (saved, view) {
            failed(view, "Could Not Save the Address", &e);
        }
    });
}

fn new_card(view: &WebView, values: BTreeMap<String, String>) {
    let Some(card) = NewCard::from_values(&values) else { return };
    let weak = view.downgrade();
    with_cards(false, move |cards| {
        let (Some(view), Ok(cards)) = (weak.upgrade(), cards) else { return };
        let old = cards.cards.iter().find(|c| c.same(&card)).cloned();
        if old.as_ref().is_some_and(|o| o.month == card.month && o.year == card.year) {
            return;
        }
        let last4 = &card.number[card.number.len() - 4..];
        let row = adw::ActionRow::builder().title(format!("{} •••• {last4}", store::brand(&card.number))).build();
        row.set_subtitle(&format!("{}/{}", card.month, card.year));
        let body = if cards.in_file {
            "This computer has no keyring: the card is kept unencrypted in your Surf profile, where programs you run can read it."
        } else {
            "It is kept in your keyring, without its security code, and Surf offers it when you pay."
        };
        let heading = if old.is_some() { "Update This Payment Card?" } else { "Save This Payment Card?" };
        ask(&view, heading, body, row, values, move |view| {
            let (card, old, view) = (card.clone(), old.clone(), view.map(|v| v.downgrade()));
            change_cards(
                move || store::save_card(&card, old.as_ref()),
                move |r| {
                    if let (Err(e), Some(view)) = (r, view.and_then(|v| v.upgrade())) {
                        failed(&view, "Could Not Save the Card", &e);
                    }
                },
            );
        });
    });
}

/// Asks once the tab is shown and its next page has settled.
fn ask(
    view: &WebView,
    heading: &str,
    body: &str,
    row: adw::ActionRow,
    values: BTreeMap<String, String>,
    save: impl Fn(Option<&WebView>) + 'static,
) {
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    list.append(&row);
    let dialog = adw::AlertDialog::builder().heading(heading).body(body).extra_child(&list).build();
    dialog.add_responses(&[("later", "Not Now"), ("save", "Save")]);
    dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("save"));
    dialog.set_close_response("later");
    let weak = view.downgrade();
    dialog.connect_response(None, move |_, response| match response {
        "save" => save(weak.upgrade().as_ref()),
        _ => REFUSED.with_borrow_mut(|r| r.push(values.clone())),
    });
    let weak = view.downgrade();
    glib::timeout_add_local_once(std::time::Duration::from_millis(800), move || {
        let Some(view) = weak.upgrade().filter(|v| v.root().is_some()) else { return };
        crate::prompts::when_shown(&view, move || {
            if let Some(view) = weak.upgrade() {
                present_after_others(&view, dialog);
            }
        });
    });
}

/// One question at a time: a shop's form has both an address and a card.
fn present_after_others(view: &WebView, dialog: adw::AlertDialog) {
    let open = OPEN.with_borrow(|o| o.upgrade()).filter(|d| d.root().is_some());
    if let Some(open) = open {
        let view = view.downgrade();
        let waiting = RefCell::new(Some(dialog));
        open.connect_closed(move |_| {
            let (view, dialog) = (view.clone(), waiting.take());
            glib::idle_add_local_once(move || {
                if let (Some(view), Some(dialog)) = (view.upgrade(), dialog) {
                    present_after_others(&view, dialog);
                }
            });
        });
        return;
    }
    OPEN.with_borrow(|o| o.set(Some(&dialog)));
    dialog.connect_closed(|_| OPEN.with_borrow(|o| o.set(None)));
    dialog.present(Some(view));
}

fn failed(parent: &impl IsA<gtk::Widget>, heading: &str, why: &str) {
    let dialog = adw::AlertDialog::builder().heading(heading).body(why).build();
    dialog.add_response("close", "Close");
    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    #[test]
    fn cards_need_encryption() {
        for (origin, ok) in [
            ("https://shop.example", true),
            ("http://shop.example", false),
            ("http://localhost:8080", true),
            ("http://localhost.example", false),
            ("http://[::1]", true),
        ] {
            assert_eq!(super::private_connection(origin), ok, "{origin}");
        }
    }
}
