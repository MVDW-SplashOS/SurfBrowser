//! Profiles in the window: the Profiles menu (each profile, a guest
//! window, adding and managing them), and the toolbar's button with the
//! profile's name once there is more than one (as Chrome's).

use std::cell::RefCell;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::profiles::{self, Profile};

thread_local! {
    static MENU: RefCell<Option<gio::Menu>> = const { RefCell::new(None) };
    static BUTTONS: RefCell<Vec<glib::WeakRef<gtk::MenuButton>>> = const { RefCell::new(Vec::new()) };
}

/// The menu's target for a profile: "" for the first.
fn target(p: &Profile) -> String {
    p.id.clone().unwrap_or_default()
}

/// The Profiles menu, the same in every window of this Surf.
pub fn menu() -> gio::Menu {
    MENU.with_borrow_mut(|m| {
        m.get_or_insert_with(|| {
            let m = gio::Menu::new();
            fill(&m);
            m
        })
        .clone()
    })
}

fn fill(menu: &gio::Menu) {
    menu.remove_all();
    let people = gio::Menu::new();
    for p in profiles::list() {
        let label = if p.id.as_deref() == profiles::current() && !profiles::is_guest() {
            format!("{} (This Window)", p.name)
        } else {
            p.name.clone()
        };
        let item = gio::MenuItem::new(Some(&label), None);
        item.set_action_and_target_value(Some("app.open-profile"), Some(&target(&p).to_variant()));
        people.append_item(&item);
    }
    let guest = gio::MenuItem::new(Some("Guest Window"), None);
    guest.set_action_and_target_value(Some("app.open-profile"), Some(&"guest".to_variant()));
    people.append_item(&guest);
    menu.append_section(None, &people);
    let manage = gio::Menu::new();
    manage.append(Some("Add Profile…"), Some("app.add-profile"));
    manage.append(Some("Manage Profiles…"), Some("app.manage-profiles"));
    menu.append_section(None, &manage);
}

/// The profiles changed (here, or in another profile's Surf): the menu and
/// the buttons again.
pub fn refresh() {
    MENU.with_borrow(|m| m.as_ref().map(fill));
    let shown = shows_button();
    BUTTONS.with_borrow_mut(|b| {
        b.retain(|w| w.upgrade().is_some());
        for button in b.iter().filter_map(|w| w.upgrade()) {
            button.set_visible(shown);
            button.set_label(&profiles::current_name());
        }
    });
}

fn shows_button() -> bool {
    profiles::current().is_some() || profiles::list().len() > 1
}

/// The toolbar's button: the profile's name, and the Profiles menu.
pub fn button() -> gtk::MenuButton {
    let button = gtk::MenuButton::builder()
        .label(profiles::current_name())
        .always_show_arrow(false)
        .menu_model(&menu())
        .tooltip_text("Profiles")
        .visible(shows_button())
        .css_classes(["profile-button"])
        .build();
    if profiles::is_guest() {
        button.add_css_class("accent");
    }
    button.connect_active_notify(|b| {
        if b.is_active() {
            refresh();
        }
    });
    BUTTONS.with_borrow_mut(|b| b.push(button.downgrade()));
    button
}

/// The application's actions: app.open-profile (id, "" for the first,
/// "guest"), app.add-profile, app.manage-profiles.
pub fn install(app: &adw::Application) {
    let open = gio::SimpleAction::new("open-profile", Some(glib::VariantTy::STRING));
    open.connect_activate(|_, target| {
        let id = target.and_then(|t| t.get::<String>()).unwrap_or_default();
        profiles::open(Some(id.as_str()).filter(|id| !id.is_empty()));
    });
    app.add_action(&open);
    let a = app.clone();
    let add = gio::SimpleAction::new("add-profile", None);
    add.connect_activate(move |_, _| {
        if let Some(w) = a.active_window() {
            ask_add(&w);
        }
    });
    app.add_action(&add);
    let a = app.clone();
    let manage = gio::SimpleAction::new("manage-profiles", None);
    manage.connect_activate(move |_, _| {
        if let Some(w) = a.active_window() {
            show_manager(&w);
        }
    });
    app.add_action(&manage);
}

fn ask_add(parent: &impl IsA<gtk::Widget>) {
    let entry = adw::EntryRow::builder().title("Name").build();
    let list = gtk::ListBox::builder().css_classes(["boxed-list"]).build();
    list.append(&entry);
    let dialog = adw::AlertDialog::builder()
        .heading("Add a Profile")
        .body("A profile has its own bookmarks, history, passwords, sign-ins, extensions and settings. It opens in a window of its own.")
        .extra_child(&list)
        .default_response("add")
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("add", "Add")]);
    dialog.set_response_appearance("add", adw::ResponseAppearance::Suggested);
    dialog.set_response_enabled("add", false);
    let d = dialog.downgrade();
    entry.connect_changed(move |e| {
        if let Some(d) = d.upgrade() {
            d.set_response_enabled("add", !e.text().trim().is_empty());
        }
    });
    let d = dialog.downgrade();
    entry.connect_entry_activated(move |_| {
        if let Some(d) = d.upgrade().filter(|d| d.is_response_enabled("add")) {
            d.emit_by_name::<()>("response", &[&"add"]);
            d.close();
        }
    });
    let parent_widget = parent.as_ref().clone();
    dialog.connect_response(None, move |_, response| {
        if response != "add" {
            return;
        }
        match profiles::add(&entry.text()) {
            Ok(id) => {
                refresh();
                profiles::open(Some(&id));
            }
            Err(e) => error(&parent_widget, "Could Not Add the Profile", &e),
        }
    });
    dialog.present(Some(parent));
}

fn show_manager(parent: &impl IsA<gtk::Widget>) {
    let page = adw::PreferencesPage::new();
    let group = adw::PreferencesGroup::builder()
        .description("Each profile opens in windows of its own. Deleting one deletes its bookmarks, history, passwords, sign-ins, extensions and settings.")
        .build();
    page.add(&group);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&page));
    let dialog = adw::Dialog::builder().title("Profiles").content_width(480).content_height(420).child(&view).build();
    let rows: RefCell<Vec<gtk::Widget>> = RefCell::default();
    let fill_rows = std::rc::Rc::new(RefCell::new(None::<Box<dyn Fn()>>));
    let f = fill_rows.clone();
    let g = group.clone();
    let d = dialog.downgrade();
    *fill_rows.borrow_mut() = Some(Box::new(move || {
        for r in rows.borrow_mut().drain(..) {
            g.remove(&r);
        }
        for p in profiles::list() {
            let row = adw::EntryRow::builder().title("Name").text(&p.name).show_apply_button(true).build();
            let id = p.id.clone();
            row.connect_apply(move |r| {
                if !r.text().trim().is_empty() && profiles::rename(id.as_deref(), &r.text()).is_ok() {
                    refresh();
                }
            });
            if let Some(id) = p.id.clone().filter(|id| Some(id.as_str()) != profiles::current()) {
                let delete = gtk::Button::builder()
                    .icon_name("user-trash-symbolic")
                    .tooltip_text("Delete This Profile…")
                    .valign(gtk::Align::Center)
                    .css_classes(["flat"])
                    .build();
                let (f, d) = (f.clone(), d.clone());
                delete.connect_clicked(move |_| {
                    let Some(dialog) = d.upgrade() else { return };
                    // (it may have been renamed here)
                    let name = profiles::list().into_iter().find(|p| p.id.as_ref() == Some(&id)).map(|p| p.name);
                    let name = name.unwrap_or_default();
                    let (f, id) = (f.clone(), id.clone());
                    ask_delete(&dialog, &name, move |dialog| {
                        // its passwords and cards in the keyring go too
                        let removed = delete_keyring_items(&id).and_then(|()| profiles::remove(&id));
                        match removed {
                            Ok(()) => {
                                refresh();
                                if let Some(fill) = f.borrow().as_ref() {
                                    fill();
                                }
                            }
                            Err(e) => error(dialog, "Could Not Delete the Profile", &e),
                        }
                    });
                });
                row.add_suffix(&delete);
            }
            g.add(&row);
            rows.borrow_mut().push(row.upcast());
        }
    }));
    if let Some(fill) = fill_rows.borrow().as_ref() {
        fill();
    }
    dialog.connect_closed(move |_| {
        // (the rows' closures hold the filler: let it go)
        fill_rows.borrow_mut().take();
    });
    dialog.present(Some(parent));
}

fn ask_delete(parent: &adw::Dialog, name: &str, delete: impl Fn(&adw::Dialog) + 'static) {
    let dialog = adw::AlertDialog::builder()
        .heading(format!("Delete “{name}”?"))
        .body("Its bookmarks, history, passwords, addresses and cards, sign-ins, site data, extensions and settings are deleted. Downloaded files stay.")
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("delete", "Delete")]);
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    let p = parent.downgrade();
    dialog.connect_response(Some("delete"), move |_, _| {
        if let Some(p) = p.upgrade() {
            delete(&p);
        }
    });
    dialog.present(Some(parent));
}

/// A deleted profile's passwords and cards.
fn delete_keyring_items(id: &str) -> Result<(), String> {
    if profiles::running(Some(id)) {
        return Err("Close its windows first".into());
    }
    let deleted = crate::keyring::with(|k| {
        for schema in ["com.splashos.Surf.Password", "com.splashos.Surf.Card"] {
            let found = k.search(&[("xdg:schema", schema), ("surf-profile", id)])?;
            for item in found.open.iter().chain(&found.locked) {
                k.delete(item)?;
            }
        }
        Ok(())
    });
    match deleted {
        Err(e) if crate::keyring::missing(&e) => Ok(()),
        other => other,
    }
}

fn error(parent: &impl IsA<gtk::Widget>, heading: &str, why: &str) {
    log::warn!("profiles: {why}");
    let dialog = adw::AlertDialog::builder().heading(heading).body(why).build();
    dialog.add_response("close", "Close");
    dialog.present(Some(parent));
}

/// On Wayland the window's application id is the profile's Surf's; the
/// desktop knows Surf's icon and name by Surf's own.
pub fn name_window(window: &gtk::Window) {
    if profiles::current().is_none() {
        return;
    }
    window.connect_realize(|w| {
        if let Some(t) = w.surface().and_downcast::<gdk4_wayland::WaylandToplevel>() {
            t.set_application_id(crate::APP_ID);
        }
    });
}
