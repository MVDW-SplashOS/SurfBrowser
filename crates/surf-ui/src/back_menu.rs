//! The menu of the Back and Forward buttons (right click): the pages the tab
//! was on, the nearest first, as in Chrome.

use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use surf_engine::{HistoryPage, WebView};

use crate::bookmarks::{Open, Target, icon_label};
use crate::{extensions, favicons, ui};

/// Most pages in the menu; the History window has the others.
const MOST: usize = 15;

/// `view` is asked for the tab in front; `full`: with Show Full History.
pub(crate) fn attach(button: &gtk::Button, back: bool, full: bool, view: Rc<dyn Fn() -> Option<WebView>>, open: Open) {
    let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
    click.connect_pressed(move |g, _, _, _| {
        g.set_state(gtk::EventSequenceState::Claimed);
        let (Some(button), Some(view)) = (g.widget(), view()) else { return };
        let (button, weak, open) = (button.downgrade(), view.downgrade(), open.clone());
        view.pages_to_go(back, move |pages| {
            // (the window may be gone, or the button hidden, by the answer)
            let Some(button) = button.upgrade().filter(|b| b.is_mapped()) else { return };
            if !pages.is_empty() {
                show(&button, &pages, full, weak, open);
            }
        });
    });
    button.add_controller(click);
}

fn show(button: &gtk::Widget, pages: &[HistoryPage], full: bool, view: glib::WeakRef<WebView>, open: Open) {
    let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).width_request(240).build();
    let popover = gtk::Popover::builder()
        .child(&list)
        .has_arrow(false)
        .halign(gtk::Align::Start)
        .position(gtk::PositionType::Bottom)
        .css_classes(["menu", "pages"])
        .build();
    let close = {
        let popover = popover.downgrade();
        move || {
            if let Some(p) = popover.upgrade() {
                p.popdown();
            }
        }
    };
    for page in pages.iter().take(MOST) {
        let label = icon_label(&favicons::image(&page.url), &name(page));
        label.set_halign(gtk::Align::Start);
        let row = gtk::Button::builder().child(&label).tooltip_text(&page.url).css_classes(["flat"]).build();
        let (v, id, c) = (view.clone(), page.id, close.clone());
        row.connect_clicked(move |_| {
            c();
            if let Some(view) = v.upgrade() {
                view.go_to_page(id);
                view.grab_focus();
            }
        });
        // middle click: the page in a new tab
        let (o, url, c) = (open.clone(), page.url.clone(), close.clone());
        ui::on_middle_click(&row, move || {
            c();
            o(&url, Target::NewTab);
        });
        list.append(&row);
    }
    if full {
        list.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let label = gtk::Label::builder().label("Show Full History").halign(gtk::Align::Start).build();
        let row = gtk::Button::builder().child(&label).css_classes(["flat"]).build();
        row.connect_clicked(move |row| {
            let _ = row.activate_action("win.history", None);
            close();
        });
        list.append(&row);
    }
    ui::hang_from(&popover, button);
    popover.popup();
}

fn name(page: &HistoryPage) -> String {
    let new_tab = page.url == "about:blank" || extensions::new_tab_page().is_some_and(|url| url == page.url);
    if new_tab {
        "New Tab".into()
    } else if page.title.trim().is_empty() {
        page.url.clone()
    } else {
        page.title.trim().into()
    }
}
