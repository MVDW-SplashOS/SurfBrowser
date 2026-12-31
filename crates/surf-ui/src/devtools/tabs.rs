//! The names of the panels, in the panel's header. There are more of them
//! than a view switcher has room for (it cut their names off): each has its
//! icon, and the one that shows its name beside it.

use adw::prelude::*;
use gtk::glib;

/// The tabs of `stack`; they follow the pages that come and go (those of
/// extensions).
pub fn new(stack: &adw::ViewStack) -> gtk::Box {
    let tabs = gtk::Box::builder().accessible_role(gtk::AccessibleRole::TabList).build();
    tabs.update_property(&[gtk::accessible::Property::Label("Developer Tools")]);
    let pages = stack.pages();
    let fill = {
        let (tabs, stack) = (tabs.downgrade(), stack.downgrade());
        move |pages: &gtk::SelectionModel| {
            let (Some(tabs), Some(stack)) = (tabs.upgrade(), stack.upgrade()) else { return };
            while let Some(tab) = tabs.first_child() {
                tabs.remove(&tab);
            }
            for page in (0..pages.n_items()).filter_map(|i| pages.item(i).and_downcast::<adw::ViewStackPage>()) {
                tabs.append(&tab(&stack, &page));
            }
        }
    };
    fill(&pages);
    pages.connect_items_changed(move |pages, _, _, _| fill(pages));
    // (the stack's list of pages goes when nobody has it)
    let kept = std::cell::Cell::new(Some(pages));
    tabs.connect_destroy(move |_| drop(kept.take()));
    tabs
}

/// Scrolls the row to `tab`, once it has its place there: with panels of
/// extensions they do not all fit.
fn in_sight(tab: &gtk::ToggleButton) {
    let tab = tab.downgrade();
    glib::idle_add_local_once(move || {
        let Some(tab) = tab.upgrade() else { return };
        if let Some(row) = tab.ancestor(gtk::Viewport::static_type()).and_downcast::<gtk::Viewport>() {
            row.scroll_to(&tab, None);
        }
    });
}

fn tab(stack: &adw::ViewStack, page: &adw::ViewStackPage) -> gtk::ToggleButton {
    let title = page.title().unwrap_or_default();
    let label = gtk::Label::new(Some(&title));
    let content = gtk::Box::builder().spacing(6).build();
    // (an extension's page has no icon)
    let icon = page.icon_name();
    if let Some(icon) = &icon {
        content.append(&gtk::Image::from_icon_name(icon));
    }
    content.append(&label);
    let tab = gtk::ToggleButton::builder()
        .child(&content)
        .tooltip_text(title.as_str())
        .accessible_role(gtk::AccessibleRole::Tab)
        .css_classes(["flat", "devtools-tab"])
        .build();
    tab.update_property(&[gtk::accessible::Property::Label(&title)]);
    let show = {
        let (tab, child) = (tab.downgrade(), page.child());
        move |stack: &adw::ViewStack| {
            let Some(tab) = tab.upgrade() else { return };
            let shown = stack.visible_child().as_ref() == Some(&child);
            tab.set_active(shown);
            tab.update_state(&[gtk::accessible::State::Selected(Some(shown))]);
            label.set_visible(shown || icon.is_none());
            if shown {
                in_sight(&tab);
            }
        }
    };
    show(stack);
    let handler = stack.connect_visible_child_notify(show);
    let (s, handler) = (stack.downgrade(), std::cell::Cell::new(Some(handler)));
    tab.connect_destroy(move |_| {
        if let (Some(stack), Some(handler)) = (s.upgrade(), handler.take()) {
            stack.disconnect(handler);
        }
    });
    let (s, child) = (stack.downgrade(), page.child());
    tab.connect_clicked(move |tab| {
        let Some(stack) = s.upgrade() else { return };
        stack.set_visible_child(&child);
        // (a click on the one that shows leaves it so)
        tab.set_active(true);
    });
    tab
}
