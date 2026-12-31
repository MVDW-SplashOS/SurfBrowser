//! The browser's own Settings dialog, for systems without SplashOS
//! Settings. It is built from the same declaration SplashOS Settings shows
//! (`data/settings/com.splashos.Surf.json`) and writes the same file,
//! plus the Downloads group SplashOS leaves to its Downloads app.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use serde_json::Value;

use crate::prefs::{DECLARATION, LOCAL_DECLARATION, Prefs};

/// Rows that are on only when another setting has a value.
type Conditions = Rc<RefCell<Vec<(gtk::Widget, Value)>>>;

fn enabled(prefs: &Prefs, when: &Value) -> bool {
    when.as_object().is_none_or(|w| w.iter().all(|(key, value)| prefs.get(key) == *value))
}

fn sync(prefs: &Prefs, conditions: &Conditions) {
    for (widget, when) in conditions.borrow().iter() {
        widget.set_sensitive(enabled(prefs, when));
    }
}

pub fn show(parent: &impl IsA<gtk::Widget>, prefs: &Prefs) {
    let page = adw::PreferencesPage::new();
    let conditions: Conditions = Rc::default();
    for declaration in [DECLARATION, LOCAL_DECLARATION] {
        let d: Value = serde_json::from_str(declaration).expect("the declaration is valid JSON");
        for g in d["groups"].as_array().into_iter().flatten() {
            if g["only"] == "appimage" && crate::appimage::image().is_none() {
                continue;
            }
            let group = adw::PreferencesGroup::builder().title(g["title"].as_str().unwrap_or_default()).build();
            if let Some(text) = g["description"].as_str() {
                group.set_description(Some(text));
            }
            for s in g["settings"].as_array().into_iter().flatten() {
                let Some(row) = row(prefs, s, parent.as_ref()) else { continue };
                if let Some(when) = s.get("enabled_when") {
                    conditions.borrow_mut().push((row.clone(), when.clone()));
                }
                group.add(&row);
            }
            page.add(&group);
        }
    }
    sync(prefs, &conditions);
    let dialog = adw::PreferencesDialog::builder().title("Settings").build();
    // a start as new
    let profile = adw::PreferencesGroup::builder()
        .title("Profile")
        .description("Everything Surf keeps about you, on this computer.")
        .build();
    let clear = adw::ButtonRow::builder().title("Clear Browsing Data…").build();
    let d = dialog.downgrade();
    clear.connect_activated(move |_| {
        if let Some(d) = d.upgrade() {
            crate::clear_data::show(&d);
        }
    });
    profile.add(&clear);
    let delete = adw::ButtonRow::builder().title("Delete Profile…").build();
    delete.add_css_class("destructive-action");
    let d = dialog.downgrade();
    delete.connect_activated(move |_| {
        if let Some(d) = d.upgrade() {
            crate::profile::ask_delete(&d);
        }
    });
    profile.add(&delete);
    page.add(&profile);
    dialog.add(&page);
    // other rows follow what a change turns on or off
    let (c, p) = (conditions.clone(), prefs.clone());
    let watch = Rc::new(move || sync(&p, &c));
    let w = Rc::downgrade(&watch);
    prefs.connect_changed(move |_| {
        if let Some(w) = w.upgrade() {
            w();
        }
    });
    dialog.connect_closed(move |_| {
        let _ = &watch;
    });
    dialog.present(Some(parent));
}

fn row(prefs: &Prefs, s: &Value, parent: &gtk::Widget) -> Option<gtk::Widget> {
    let key = s["key"].as_str()?.to_string();
    let title = s["title"].as_str().unwrap_or(&key).to_string();
    let subtitle = s["subtitle"].as_str().unwrap_or_default();
    let p = prefs.clone();
    let widget: gtk::Widget = match s["type"].as_str()? {
        "switch" => {
            let row = adw::SwitchRow::builder().title(&title).subtitle(subtitle).build();
            row.set_active(prefs.get(&key).as_bool().unwrap_or(false));
            row.connect_active_notify(move |r| p.set(&key, Value::Bool(r.is_active())));
            row.upcast()
        }
        "choice" => {
            let choices: Vec<(String, String)> = s["choices"]
                .as_array()?
                .iter()
                .filter_map(|c| Some((c["value"].as_str()?.into(), c["title"].as_str()?.into())))
                .collect();
            let titles: Vec<&str> = choices.iter().map(|(_, t)| t.as_str()).collect();
            let row =
                adw::ComboRow::builder().title(&title).subtitle(subtitle).model(&gtk::StringList::new(&titles)).build();
            let current = prefs.get(&key);
            if let Some(i) = choices.iter().position(|(v, _)| current.as_str() == Some(v)) {
                row.set_selected(i as u32);
            }
            row.connect_selected_notify(move |r| {
                if let Some((value, _)) = choices.get(r.selected() as usize) {
                    p.set(&key, Value::String(value.clone()));
                }
            });
            row.upcast()
        }
        "text" => {
            let row = adw::EntryRow::builder().title(&title).show_apply_button(true).build();
            row.set_text(prefs.get(&key).as_str().unwrap_or_default());
            row.connect_apply(move |r| p.set(&key, Value::String(r.text().trim().to_string())));
            row.upcast()
        }
        "lines" => lines(prefs, s, key, &title, subtitle),
        "folder" => folder(prefs, key, &title, parent),
        other => {
            log::warn!("settings: no row for the type {other} of {key}");
            return None;
        }
    };
    Some(widget)
}

/// Text of many lines (the custom filter rules): saved a moment after
/// typing stops.
fn lines(prefs: &Prefs, s: &Value, key: String, title: &str, subtitle: &str) -> gtk::Widget {
    let view = gtk::TextView::builder()
        .monospace(s["monospace"].as_bool().unwrap_or(false))
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(12)
        .bottom_margin(12)
        .left_margin(12)
        .right_margin(12)
        .build();
    view.buffer().set_text(prefs.get(&key).as_str().unwrap_or_default());
    let scroller = gtk::ScrolledWindow::builder()
        .child(&view)
        .min_content_height(144)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .css_classes(["card"])
        .build();
    let header = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(3).build();
    header.append(&gtk::Label::builder().label(title).xalign(0.0).css_classes(["heading"]).build());
    for text in [subtitle, s["placeholder"].as_str().unwrap_or_default()] {
        if !text.is_empty() {
            header.append(
                &gtk::Label::builder().label(text).xalign(0.0).wrap(true).css_classes(["dim-label", "caption"]).build(),
            );
        }
    }
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    content.append(&header);
    content.append(&scroller);
    let pending: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
    let p = prefs.clone();
    view.buffer().connect_changed(move |buffer| {
        if let Some(id) = pending.borrow_mut().take() {
            id.remove();
        }
        let (p, key, buffer, pending2) = (p.clone(), key.clone(), buffer.clone(), pending.clone());
        let id = glib::timeout_add_local_once(Duration::from_millis(600), move || {
            pending2.borrow_mut().take();
            let (start, end) = buffer.bounds();
            p.set(&key, Value::String(buffer.text(&start, &end, false).to_string()));
        });
        *pending.borrow_mut() = Some(id);
    });
    gtk::ListBoxRow::builder().child(&content).activatable(false).selectable(false).build().upcast()
}

/// A folder, chosen in the file chooser.
fn folder(prefs: &Prefs, key: String, title: &str, parent: &gtk::Widget) -> gtk::Widget {
    let row = adw::ActionRow::builder().title(title).activatable(true).build();
    let show = {
        let (row, p) = (row.clone(), prefs.clone());
        move || row.set_subtitle(&glib::markup_escape_text(&p.download_folder().display().to_string()))
    };
    show();
    row.add_suffix(&gtk::Image::from_icon_name("folder-open-symbolic"));
    let p = prefs.clone();
    let parent = parent.downgrade();
    row.connect_activated(move |_| {
        let dialog = gtk::FileDialog::builder().title("Save Files To").modal(true).build();
        dialog.set_initial_folder(Some(&gio::File::for_path(p.download_folder())));
        let window = parent.upgrade().and_then(|w| w.root()).and_downcast::<gtk::Window>();
        let (p, key, show) = (p.clone(), key.clone(), show.clone());
        dialog.select_folder(window.as_ref(), None::<&gio::Cancellable>, move |r| {
            let Some(path) = r.ok().and_then(|f| f.path()) else { return };
            p.set(&key, Value::String(path.display().to_string()));
            show();
        });
    });
    row.upcast()
}
