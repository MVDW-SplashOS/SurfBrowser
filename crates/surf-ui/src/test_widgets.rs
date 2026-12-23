//! For tests of dialogs without a browser: their widgets.

use adw::prelude::*;
use gtk::glib;

/// All widgets of one type under `top`, in order, the shown ones.
pub(crate) fn all<T: IsA<gtk::Widget>>(top: &impl IsA<gtk::Widget>) -> Vec<T> {
    let mut found = Vec::new();
    let mut child = top.as_ref().first_child();
    while let Some(c) = child {
        if c.get_visible() {
            found.extend(c.downcast_ref::<T>().cloned());
            found.extend(all::<T>(&c));
        }
        child = c.next_sibling();
    }
    found
}

pub(crate) fn button(top: &impl IsA<gtk::Widget>, label: &str) -> gtk::Button {
    let buttons = all::<gtk::Button>(top);
    let named = |b: &&gtk::Button| b.label().as_deref() == Some(label);
    buttons.iter().find(named).unwrap_or_else(|| panic!("no button {label}")).clone()
}

/// The text of every label.
pub(crate) fn texts(top: &impl IsA<gtk::Widget>) -> Vec<glib::GString> {
    all::<gtk::Label>(top).iter().map(|l| l.label()).filter(|t| !t.is_empty()).collect()
}

pub(crate) fn has(top: &impl IsA<gtk::Widget>, text: &str) -> bool {
    texts(top).iter().any(|t| t.contains(text))
}
