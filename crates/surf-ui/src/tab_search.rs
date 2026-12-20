//! Search Tabs (Ctrl+Shift+A): the open tabs of every window of the
//! session, and the closed ones, by title and address.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};

use crate::history::bare;

pub struct Item {
    pub title: String,
    pub url: String,
    pub icon: Option<gdk::Paintable>,
    /// Shown at the end of the row ("Playing", a group's name).
    pub note: String,
    pub open: Box<dyn Fn()>,
    /// Closes an open tab.
    pub close: Option<Box<dyn Fn()>>,
}

/// Whether every word of `query` is in the title or the address.
fn matches(title: &str, url: &str, query: &str) -> bool {
    let text = format!("{title} {}", bare(url)).to_lowercase();
    query.to_lowercase().split_whitespace().all(|w| text.contains(w))
}

fn heading(text: &str) -> gtk::ListBoxRow {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .css_classes(["heading"])
        .margin_top(10)
        .margin_bottom(4)
        .margin_start(6)
        .build();
    gtk::ListBoxRow::builder().child(&label).activatable(false).selectable(false).can_focus(false).build()
}

type Fill = Rc<dyn Fn()>;
type Rows = Vec<(gtk::ListBoxRow, Rc<Item>)>;

/// The dialog. `items` gives the open tabs and the closed ones; it is asked
/// again after a tab was closed here.
pub fn show(parent: &impl IsA<gtk::Widget>, items: impl Fn() -> (Vec<Item>, Vec<Item>) + 'static) {
    let search = gtk::SearchEntry::builder().placeholder_text("Search Tabs").hexpand(true).build();
    let list =
        gtk::ListBox::builder().selection_mode(gtk::SelectionMode::Browse).css_classes(["navigation-sidebar"]).build();
    let scroller =
        gtk::ScrolledWindow::builder().child(&list).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
    let empty = adw::StatusPage::builder().icon_name("edit-find-symbolic").title("No Tabs Found").vexpand(true).build();
    empty.add_css_class("compact");
    let stack = gtk::Stack::new();
    stack.add_named(&scroller, Some("list"));
    stack.add_named(&empty, Some("empty"));
    let header = adw::HeaderBar::builder().title_widget(&search).build();
    let view = adw::ToolbarView::builder().content(&stack).build();
    view.add_top_bar(&header);
    let dialog =
        adw::Dialog::builder().title("Search Tabs").content_width(560).content_height(520).child(&view).build();

    // what each row opens
    let shown: Rc<RefCell<Rows>> = Rc::default();
    let all = Rc::new(RefCell::new(Vec::<Rc<Item>>::new()));
    let load = {
        let all = all.clone();
        Rc::new(move || {
            let (open, closed) = items();
            all.replace(open.into_iter().chain(closed).map(Rc::new).collect());
        })
    };
    load();
    let fill: Rc<RefCell<Option<Fill>>> = Rc::default();
    let f = {
        let (list, search, stack) = (list.clone(), search.clone(), stack.clone());
        let (shown, all, load) = (shown.clone(), all.clone(), load.clone());
        let again = Rc::downgrade(&fill);
        Rc::new(move || {
            list.remove_all();
            let query = search.text().to_string();
            let mut rows = Vec::new();
            let mut section = None;
            for item in all.borrow().iter().filter(|i| matches(&i.title, &i.url, &query)) {
                let open = item.close.is_some();
                if section != Some(open) {
                    section = Some(open);
                    list.append(&heading(if open { "Open Tabs" } else { "Recently Closed" }));
                }
                let row = row(item);
                if item.close.is_some() {
                    let close = crate::ui::icon_button("window-close-symbolic", "Close Tab");
                    close.set_valign(gtk::Align::Center);
                    let (item, load, again) = (item.clone(), load.clone(), again.clone());
                    close.connect_clicked(move |_| {
                        if let Some(close) = &item.close {
                            close();
                        }
                        // its page closes first
                        let (load, again) = (load.clone(), again.clone());
                        glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || {
                            let fill = again.upgrade().and_then(|f| f.borrow().clone());
                            if let Some(fill) = fill {
                                load();
                                fill();
                            }
                        });
                    });
                    if let Some(line) = row.child().and_downcast::<gtk::Box>() {
                        line.append(&close);
                    }
                }
                list.append(&row);
                rows.push((row, item.clone()));
            }
            stack.set_visible_child_name(if rows.is_empty() { "empty" } else { "list" });
            if let Some((row, _)) = rows.first() {
                list.select_row(Some(row));
            }
            shown.replace(rows);
        })
    };
    fill.replace(Some(f.clone()));
    f();
    search.connect_search_changed(move |_| f());

    let d = dialog.downgrade();
    let s = shown.clone();
    let open: Rc<dyn Fn(&gtk::ListBoxRow)> = Rc::new(move |row| {
        let item = s.borrow().iter().find(|(r, _)| r == row).map(|(_, i)| i.clone());
        if let (Some(d), Some(item)) = (d.upgrade(), item) {
            d.close();
            (item.open)();
        }
    });
    let o = open.clone();
    list.connect_row_activated(move |_, row| o(row));
    let l = list.clone();
    search.connect_activate(move |_| {
        if let Some(row) = l.selected_row() {
            open(&row);
        }
    });
    // the arrows move through the list while typing
    let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
    keys.connect_key_pressed(move |_, key, _, _| {
        let step: i32 = match key {
            gdk::Key::Down => 1,
            gdk::Key::Up => -1,
            _ => return glib::Propagation::Proceed,
        };
        let shown = shown.borrow();
        let at = shown.iter().position(|(r, _)| r.is_selected()).map_or(0, |i| i as i32 + step);
        if let Some((row, _)) = shown.get(at.clamp(0, shown.len().max(1) as i32 - 1) as usize) {
            list.select_row(Some(row));
            if let Some(b) = row.compute_bounds(&list) {
                let a = scroller.vadjustment();
                a.clamp_page(b.y() as f64, (b.y() + b.height()) as f64);
            }
        }
        glib::Propagation::Stop
    });
    search.add_controller(keys);
    // the list lives as long as the dialog
    dialog.connect_closed(move |_| {
        fill.take();
    });
    dialog.present(Some(parent));
    search.grab_focus();
}

fn row(item: &Item) -> gtk::ListBoxRow {
    let line = gtk::Box::builder().spacing(10).margin_start(4).build();
    let icon = match &item.icon {
        Some(p) => gtk::Image::from_paintable(Some(p)),
        None => crate::favicons::image(&item.url),
    };
    icon.set_pixel_size(16);
    line.append(&icon);
    let text = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .margin_top(4)
        .margin_bottom(4)
        .build();
    let label = |t: &str, classes: &[&str]| {
        gtk::Label::builder()
            .label(t)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(classes.to_vec())
            .build()
    };
    text.append(&label(if item.title.is_empty() { &item.url } else { &item.title }, &[]));
    if !item.url.is_empty() && item.url != "about:blank" {
        text.append(&label(bare(&item.url), &["dim-label", "caption"]));
    }
    line.append(&text);
    if !item.note.is_empty() {
        line.append(&label(&item.note, &["dim-label", "caption"]));
    }
    gtk::ListBoxRow::builder().child(&line).build()
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds() {
        let found = |q| super::matches("Surf - a browser", "https://www.example.com/surf", q);
        assert!(found(""));
        assert!(found("SURF exam"));
        assert!(!found("surf other"));
        assert!(!found("https"));
    }
}
