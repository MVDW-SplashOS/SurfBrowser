//! The Addresses and Cards window.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use super::store::{self, Address, Card, Cards, NewCard};
use super::{CARDS, LISTENERS, change_cards, changed, failed, run, with_cards};
use crate::ui;

pub fn show(parent: &impl IsA<gtk::Widget>) {
    let page = adw::PreferencesPage::new();
    let banner = adw::Banner::builder().button_label("Unlock").build();
    // what it said when the user closed it: not again in this dialog
    let closed: Rc<RefCell<Option<glib::GString>>> = Rc::default();
    let view = adw::ToolbarView::builder().content(&page).build();
    view.add_top_bar(&adw::HeaderBar::new());
    let (b, c) = (banner.downgrade(), closed.clone());
    view.add_top_bar(&ui::closable(&banner, move || {
        c.replace(b.upgrade().map(|b| b.title()));
    }));
    let (width, height) = ui::LIST_DIALOG;
    let dialog = adw::Dialog::builder()
        .title("Addresses and Cards")
        .content_width(width)
        .content_height(height)
        .child(&view)
        .build();

    let group = |title: &str, tip: &str| {
        let group = adw::PreferencesGroup::builder().title(title).build();
        let add = ui::icon_button("list-add-symbolic", tip);
        add.add_css_class("flat");
        group.set_header_suffix(Some(&add));
        page.add(&group);
        (group, add)
    };
    let (places, add_place) = group("Addresses", "Add an Address");
    let (wallet, add_card) = group("Payment Cards", "Add a Card");
    wallet.set_description(Some("Their security codes are never saved."));
    let d = dialog.downgrade();
    add_place.connect_clicked(move |_| {
        if let Some(d) = d.upgrade() {
            edit_address(&d, None);
        }
    });
    let d = dialog.downgrade();
    add_card.connect_clicked(move |_| {
        if let Some(d) = d.upgrade() {
            edit_card(&d, None);
        }
    });

    let shown: Rc<RefCell<Vec<(adw::PreferencesGroup, gtk::Widget)>>> = Rc::default();
    let fill = {
        let (places, wallet, banner, d) =
            (places.downgrade(), wallet.downgrade(), banner.downgrade(), dialog.downgrade());
        move |cards: &Cards| {
            let (Some(places), Some(wallet), Some(banner), Some(d)) =
                (places.upgrade(), wallet.upgrade(), banner.upgrade(), d.upgrade())
            else {
                return;
            };
            for (group, row) in shown.take() {
                group.remove(&row);
            }
            let put = |group: &adw::PreferencesGroup, row: gtk::Widget| {
                group.add(&row);
                shown.borrow_mut().push((group.clone(), row));
            };
            let none = |text: &str| -> gtk::Widget { ui::none_row(text).upcast() };
            let addresses = store::addresses();
            for a in &addresses {
                let (title, subtitle) = a.lines();
                let (d, address) = (d.downgrade(), a.clone());
                put(
                    &places,
                    row(&title, &subtitle, move || {
                        if let Some(d) = d.upgrade() {
                            edit_address(&d, Some(&address));
                        }
                    }),
                );
            }
            if addresses.is_empty() {
                put(&places, none("No Addresses"));
            }
            for c in &cards.cards {
                let (d, card) = (d.downgrade(), c.clone());
                let subtitle = format!("{}, {}", c.expires(), c.holder);
                put(
                    &wallet,
                    row(&c.title(), subtitle.trim_end_matches(", "), move || {
                        if let Some(d) = d.upgrade() {
                            edit_card(&d, Some(&card));
                        }
                    }),
                );
            }
            if cards.cards.is_empty() {
                put(&wallet, none("No Cards"));
            }
            banner.set_title(if cards.locked {
                "Your keyring is locked"
            } else {
                "No keyring on this computer: cards are kept unencrypted in your Surf profile"
            });
            banner.set_button_label(cards.locked.then_some("Unlock"));
            let closed = closed.borrow().as_ref() == Some(&banner.title());
            banner.set_revealed((cards.locked || cards.in_file) && !closed);
        }
    };
    let fill = Rc::new(fill);
    let d = dialog.downgrade();
    let f = fill.clone();
    let read = move |ask: bool| {
        let (fill, d) = (f.clone(), d.clone());
        with_cards(ask, move |cards| match cards {
            Ok(cards) => fill(&cards),
            Err(e) => {
                fill(&Cards::default());
                if let Some(d) = d.upgrade() {
                    failed(&d, "Could Not Read the Cards", &e);
                }
            }
        });
    };
    let refresh: Rc<dyn Fn()> = {
        let read = read.clone();
        Rc::new(move || read(false))
    };
    // what another program did to the keyring meanwhile shows too
    CARDS.set(None);
    read(true);
    banner.connect_button_clicked(move |_| read(true));
    LISTENERS.with_borrow_mut(|l| l.push(Rc::downgrade(&refresh)));
    // (the rows follow changes as long as the dialog is there)
    dialog.connect_closed(move |_| {
        let _ = &refresh;
    });
    dialog.present(Some(parent));
}

fn row(title: &str, subtitle: &str, open: impl Fn() + 'static) -> gtk::Widget {
    let row = adw::ActionRow::builder()
        .title(glib::markup_escape_text(title))
        .subtitle(glib::markup_escape_text(subtitle))
        .activatable(true)
        .build();
    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    row.connect_activated(move |_| open());
    row.upcast()
}

/// A dialog of entry rows, with Save, and Delete for something saved.
/// `save` says what is wrong with the entries, or nothing.
fn editor(
    parent: &adw::Dialog,
    title: &str,
    rows: &[gtk::Widget],
    save: impl Fn() -> Result<(), &'static str> + 'static,
    delete: Option<Box<dyn Fn()>>,
) {
    let group = adw::PreferencesGroup::new();
    for r in rows {
        group.add(r);
    }
    let page = adw::PreferencesPage::new();
    page.add(&group);
    let wrong = adw::Banner::new("");
    let header = adw::HeaderBar::builder().show_end_title_buttons(false).show_start_title_buttons(false).build();
    let cancel = gtk::Button::with_label("Cancel");
    let ok = gtk::Button::builder().label("Save").css_classes(["suggested-action"]).build();
    header.pack_start(&cancel);
    header.pack_end(&ok);
    let view = adw::ToolbarView::builder().content(&page).build();
    view.add_top_bar(&header);
    view.add_top_bar(&ui::closable(&wrong, || {}));
    let dialog = adw::Dialog::builder().title(title).content_width(ui::FORM_WIDTH).child(&view).build();
    if let Some(delete) = delete {
        let button = adw::ButtonRow::builder().title("Delete").build();
        button.add_css_class("destructive-action");
        let d = dialog.downgrade();
        button.connect_activated(move |_| {
            delete();
            if let Some(d) = d.upgrade() {
                d.close();
            }
        });
        let group = adw::PreferencesGroup::new();
        group.add(&button);
        page.add(&group);
    }
    let d = dialog.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(d) = d.upgrade() {
            d.close();
        }
    });
    let d = dialog.downgrade();
    ok.connect_clicked(move |_| match save() {
        Ok(()) => {
            if let Some(d) = d.upgrade() {
                d.close();
            }
        }
        Err(text) => {
            wrong.set_title(text);
            wrong.set_revealed(true);
        }
    });
    dialog.set_default_widget(Some(&ok));
    dialog.present(Some(parent));
}

fn entry(title: &str, text: &str) -> adw::EntryRow {
    adw::EntryRow::builder().title(title).text(text).activates_default(true).build()
}

fn edit_address(parent: &adw::Dialog, old: Option<&Address>) {
    let a = old.cloned().unwrap_or_default();
    let (first, second) = a.street.split_once('\n').unwrap_or((&a.street, ""));
    let name = entry("Name", &a.name);
    let organization = entry("Company", &a.organization);
    let street = entry("Street and House Number", first);
    let more = entry("Address, Second Line", &second.replace('\n', ", "));
    let postcode = entry("Postal Code", &a.postcode);
    let city = entry("City", &a.city);
    let state = entry("State or Province", &a.state);
    let email = entry("Email", &a.email);
    let phone = entry("Phone", &a.phone);
    let countries = store::countries();
    let names: Vec<&str> = std::iter::once("None").chain(countries.iter().map(|(_, n)| *n)).collect();
    let country = adw::ComboRow::builder()
        .title("Country")
        .model(&gtk::StringList::new(&names))
        .expression(gtk::PropertyExpression::new(gtk::StringObject::static_type(), gtk::Expression::NONE, "string"))
        .enable_search(true)
        .build();
    country.set_selected(countries.iter().position(|(c, _)| *c == a.country).map_or(0, |i| i as u32 + 1));
    let rows = [&name, &organization, &street, &more, &postcode, &city, &state].map(|r| r.clone().upcast());
    let rows: Vec<gtk::Widget> =
        rows.into_iter().chain([country.clone().upcast(), email.clone().upcast(), phone.clone().upcast()]).collect();
    let replaced = old.cloned();
    let p = parent.downgrade();
    let save = move || {
        let text = |r: &adw::EntryRow| r.text().trim().to_string();
        let (first, second) = (text(&street), text(&more));
        let new = Address {
            name: text(&name),
            organization: text(&organization),
            street: if second.is_empty() { first } else { format!("{first}\n{second}") },
            postcode: text(&postcode),
            city: text(&city),
            state: text(&state),
            country: match country.selected() {
                0 | gtk::INVALID_LIST_POSITION => String::new(),
                i => countries[i as usize - 1].0.to_string(),
            },
            email: text(&email),
            phone: text(&phone),
        };
        if new == (Address { country: new.country.clone(), ..Default::default() }) {
            return Err("Fill in something first");
        }
        let mut all = store::addresses();
        match all.iter_mut().find(|a| Some(&**a) == replaced.as_ref()) {
            Some(a) => *a = new,
            None => all.push(new),
        }
        if let (Err(e), Some(p)) = (store::save_addresses(&all), p.upgrade()) {
            failed(&p, "Could Not Save the Address", &e);
        }
        changed();
        Ok(())
    };
    let delete = old.cloned().map(|old| -> Box<dyn Fn()> {
        Box::new(move || {
            let mut all = store::addresses();
            all.retain(|a| *a != old);
            if let Err(e) = store::save_addresses(&all) {
                log::warn!("addresses: {e}");
            }
            changed();
        })
    });
    editor(parent, if old.is_some() { "Edit Address" } else { "Add Address" }, &rows, save, delete);
}

fn edit_card(parent: &adw::Dialog, old: Option<&Card>) {
    let number = entry("Card Number", "");
    number.set_input_purpose(gtk::InputPurpose::Digits);
    let holder = entry("Name on the Card", old.map_or("", |c| &c.holder));
    let expires = entry("Expires (MM/YY)", &old.map_or_else(String::new, Card::expires));
    if let Some(card) = old {
        number.set_sensitive(false);
        let (n, card) = (number.downgrade(), card.clone());
        run(
            move || store::number(&card),
            move |text| {
                if let (Some(n), Ok(text)) = (n.upgrade(), text) {
                    n.set_text(&text);
                    n.set_sensitive(true);
                }
            },
        );
    }
    let rows = [&number, &holder, &expires].map(|r| r.clone().upcast());
    let (replaced, p) = (old.cloned(), parent.downgrade());
    let save = move || {
        let digits = store::digits(&number.text());
        if !store::valid_number(&digits) {
            return Err("This is not a card number");
        }
        let (month, year) = store::expiry(&expires.text()).ok_or("Enter the month and year, as 04/28")?;
        let card = NewCard { holder: holder.text().trim().to_string(), number: digits, month, year };
        let (old, p) = (replaced.clone(), p.clone());
        change_cards(
            move || store::save_card(&card, old.as_ref()),
            move |r| {
                if let (Err(e), Some(p)) = (r, p.upgrade()) {
                    failed(&p, "Could Not Save the Card", &e);
                }
            },
        );
        Ok(())
    };
    let delete = old.cloned().map(|old| -> Box<dyn Fn()> {
        Box::new(move || {
            let old = old.clone();
            change_cards(move || store::delete_cards(&[old]), |_| {});
        })
    });
    editor(parent, if old.is_some() { "Edit Card" } else { "Add Card" }, &rows, save, delete);
}
