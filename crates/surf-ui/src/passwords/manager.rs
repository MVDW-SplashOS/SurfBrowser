//! The Passwords window.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use super::store::{Entry, Loaded, Login};
use super::{change, csv, failed, host, name_of, password_of, state, store, with_loaded};
use crate::import::count as counted;
use crate::{favicons, ui};

/// Copies a password, marked as one: clipboard histories leave it out.
fn copy_secret(widget: &impl IsA<gtk::Widget>, text: &str) {
    let plain = gdk::ContentProvider::for_value(&text.to_value());
    let hint = gdk::ContentProvider::for_bytes("x-kde-passwordManagerHint", &glib::Bytes::from_static(b"secret"));
    let _ = widget.clipboard().set_content(Some(&gdk::ContentProvider::new_union(&[plain, hint])));
}

/// `open` opens a site (from the checkup).
pub fn show(parent: &impl IsA<gtk::Widget>, open: Rc<dyn Fn(&str)>) {
    let search = crate::ui::search_entry("Search Passwords");
    let banner = adw::Banner::builder().button_label("Unlock").build();
    // what it said when the user closed it: not again in this dialog
    let closed: Rc<RefCell<Option<glib::GString>>> = Rc::default();
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .valign(gtk::Align::Start)
        .build();
    let clamp = adw::Clamp::builder()
        .maximum_size(640)
        .child(&list)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    let scroller =
        gtk::ScrolledWindow::builder().child(&clamp).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
    let empty = adw::StatusPage::builder()
        .icon_name("dialog-password-symbolic")
        .title("No Passwords")
        .description("Surf offers to save a password when you sign in to a site")
        .build();
    let stack = gtk::Stack::new();
    stack.add_named(&scroller, Some("list"));
    stack.add_named(&empty, Some("empty"));
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&search));
    let menu = gio::Menu::new();
    menu.append(Some("Password Checkup"), Some("passwords.checkup"));
    let file = gio::Menu::new();
    file.append(Some("Import from File…"), Some("passwords.import"));
    menu.append_section(None, &file);
    let more = gtk::MenuButton::builder()
        .icon_name("view-more-symbolic")
        .tooltip_text("More Options")
        .menu_model(&menu)
        .build();
    header.pack_end(&more);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    let (b, c) = (banner.downgrade(), closed.clone());
    view.add_top_bar(&ui::closable(&banner, move || {
        c.replace(b.upgrade().map(|b| b.title()));
    }));
    view.set_content(Some(&stack));
    let dialog = adw::Dialog::builder().title("Passwords").content_width(680).content_height(600).child(&view).build();

    let fill = {
        let (list, search, stack, banner) = (list.downgrade(), search.clone(), stack.downgrade(), banner.downgrade());
        move |loaded: &Loaded| {
            let (Some(list), Some(stack), Some(banner)) = (list.upgrade(), stack.upgrade(), banner.upgrade()) else {
                return;
            };
            list.remove_all();
            let query = search.text().trim().to_lowercase();
            let found = loaded
                .entries
                .iter()
                .filter(|e| e.origin.contains(&query) || e.username.to_lowercase().contains(&query));
            for entry in found {
                list.append(&row(entry));
            }
            stack.set_visible_child_name(if list.first_child().is_some() { "list" } else { "empty" });
            banner.set_title(if loaded.locked {
                "Your keyring is locked"
            } else {
                "No keyring on this computer: passwords are kept unencrypted in your Surf profile"
            });
            banner.set_button_label(loaded.locked.then_some("Unlock"));
            let closed = closed.borrow().as_ref() == Some(&banner.title());
            banner.set_revealed((loaded.locked || loaded.in_file) && !closed);
        }
    };
    let fill = Rc::new(fill);
    let refresh: Rc<dyn Fn()> = {
        let fill = fill.clone();
        Rc::new(move || {
            let fill = fill.clone();
            with_loaded(false, move |loaded| {
                if let Ok(loaded) = loaded {
                    fill(&loaded);
                }
            });
        })
    };
    let d = dialog.downgrade();
    let unlock = {
        let fill = fill.clone();
        move || {
            let (fill, d) = (fill.clone(), d.clone());
            with_loaded(true, move |loaded| match (loaded, d.upgrade()) {
                (Ok(loaded), _) => fill(&loaded),
                (Err(e), Some(d)) => failed(&d, "Could Not Read the Passwords", &e),
                _ => {}
            });
        }
    };
    // what another program did to the keyring meanwhile shows too
    state().loaded.replace(None);
    unlock();
    banner.connect_button_clicked(move |_| unlock());
    let r = refresh.clone();
    search.connect_search_changed(move |_| r());
    state().listeners.borrow_mut().push(Rc::downgrade(&refresh));
    let actions = gio::SimpleActionGroup::new();
    let act = |name: &str, f: Box<dyn Fn()>| {
        let action = gio::SimpleAction::new(name, None);
        action.connect_activate(move |_, _| f());
        actions.add_action(&action);
    };
    let d = dialog.downgrade();
    act(
        "checkup",
        Box::new(move || {
            if let Some(d) = d.upgrade() {
                super::checkup::show(&d, open.clone());
            }
        }),
    );
    let d = dialog.downgrade();
    act(
        "import",
        Box::new(move || {
            if let Some(d) = d.upgrade() {
                import_file(&d);
            }
        }),
    );
    dialog.insert_action_group("passwords", Some(&actions));
    // (the rows follow changes as long as the dialog is there)
    dialog.connect_closed(move |_| {
        let _ = &refresh;
    });
    dialog.present(Some(parent));
    search.grab_focus();
}

/// A site's sign-in: open it to see, copy, change or delete it.
fn row(entry: &Entry) -> adw::ExpanderRow {
    let row = adw::ExpanderRow::builder()
        .title(glib::markup_escape_text(host(&entry.origin)).as_str())
        .subtitle(glib::markup_escape_text(name_of(&entry.username)).as_str())
        .build();
    row.add_prefix(&favicons::image(&entry.origin));
    let copy_button = |tip: &str| {
        let b = ui::icon_button("edit-copy-symbolic", tip);
        b.add_css_class("flat");
        b.set_valign(gtk::Align::Center);
        b
    };
    let user = adw::ActionRow::builder()
        .title("Username")
        .subtitle(glib::markup_escape_text(name_of(&entry.username)).as_str())
        .css_classes(["property"])
        .build();
    let copy = copy_button("Copy Username");
    let name = entry.username.clone();
    copy.connect_clicked(move |b| b.clipboard().set_text(&name));
    user.add_suffix(&copy);
    let password = adw::PasswordEntryRow::builder().title("Password").show_apply_button(true).sensitive(false).build();
    let copy = copy_button("Copy Password");
    let p = password.downgrade();
    copy.connect_clicked(move |b| {
        if let Some(p) = p.upgrade() {
            copy_secret(b, &p.text());
        }
    });
    password.add_suffix(&copy);
    let delete = adw::ButtonRow::builder().title("Delete…").build();
    delete.add_css_class("destructive-action");
    row.add_row(&user);
    row.add_row(&password);
    row.add_row(&delete);

    // read only when the row is opened
    let (p, e) = (password.downgrade(), entry.clone());
    row.connect_expanded_notify(move |row| {
        let Some(p) = p.upgrade() else { return };
        if !row.is_expanded() {
            p.set_show_apply_button(false);
            p.set_text("");
            p.set_sensitive(false);
            return;
        }
        let (p, row) = (p.downgrade(), row.downgrade());
        password_of(&e, move |text| {
            let (Some(p), Some(row)) = (p.upgrade(), row.upgrade()) else { return };
            match text {
                Ok(text) if row.is_expanded() => {
                    p.set_text(&text);
                    p.set_show_apply_button(true);
                    p.set_sensitive(true);
                }
                Ok(_) => {}
                Err(e) => failed(&row, "Could Not Read the Password", &e),
            }
        });
    });
    let e = entry.clone();
    password.connect_apply(move |p| {
        let login = Login { origin: e.origin.clone(), username: e.username.clone(), password: p.text().to_string() };
        let p = p.downgrade();
        change(
            move || store::save(&[login]),
            move |r| {
                if let (Err(e), Some(p)) = (r, p.upgrade()) {
                    failed(&p, "Could Not Save the Password", &e);
                }
            },
        );
    });
    let e = entry.clone();
    delete.connect_activated(move |b| ask_delete(b, &e));
    row
}

fn ask_delete(parent: &adw::ButtonRow, entry: &Entry) {
    let dialog = adw::AlertDialog::builder()
        .heading("Delete This Password?")
        .body(format!("{} on {}. Your account on the site stays.", name_of(&entry.username), host(&entry.origin)))
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("delete", "Delete")]);
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    dialog.set_close_response("cancel");
    let (entry, root) = (entry.clone(), parent.root());
    dialog.connect_response(Some("delete"), move |_, _| {
        let (entry, root) = (entry.clone(), root.clone());
        change(
            move || store::delete(&[entry]),
            move |r| {
                if let (Err(e), Some(root)) = (r, root) {
                    failed(&root, "Could Not Delete the Password", &e);
                }
            },
        );
    });
    dialog.present(Some(parent));
}

fn import_file(dialog: &adw::Dialog) {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("CSV files"));
    filter.add_suffix("csv");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    let chooser = gtk::FileDialog::builder().title("Import Passwords").filters(&filters).build();
    let window = dialog.root().and_downcast::<gtk::Window>();
    let d = dialog.downgrade();
    chooser.open(window.as_ref(), gio::Cancellable::NONE, move |file| {
        let (Some(dialog), Some(path)) = (d.upgrade(), file.ok().and_then(|f| f.path())) else { return };
        let say = |heading: &str, body: &str| {
            let a = adw::AlertDialog::builder().heading(heading).body(body).build();
            a.add_response("close", "Close");
            a.present(Some(&dialog));
        };
        let text = match std::fs::read(&path) {
            Ok(data) => String::from_utf8_lossy(&data).into_owned(),
            Err(e) => return say("Could Not Open the File", &e.to_string()),
        };
        let (logins, skipped) = match csv::read(&text) {
            Ok(read) => read,
            Err(e) => return say("No Passwords in This File", &e),
        };
        let count = logins.len();
        let d = dialog.downgrade();
        super::import(logins, true, move |r| {
            let Some(dialog) = d.upgrade() else { return };
            let (heading, body) = match r {
                Ok(()) => {
                    let mut body = format!("{} imported.", counted(count, "password", "passwords"));
                    if skipped > 0 {
                        body += &format!(" {} not for a website.", counted(skipped, "row was", "rows were"));
                    }
                    body += " The file itself is not encrypted: delete it if you no longer need it.";
                    ("Passwords Imported", body)
                }
                Err(e) => ("Could Not Import the Passwords", e),
            };
            let a = adw::AlertDialog::builder().heading(heading).body(body).build();
            a.add_response("close", "Close");
            a.present(Some(&dialog));
        });
    });
}
