//! Find in page (Ctrl+F): a bar over the top right corner of the page.
//! Typing goes to the first match; Enter, F3 and Ctrl+G to the next, with
//! Shift to the one before; Escape closes it, with the match selected.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use surf_engine::WebView;

use crate::ui;

pub struct FindBar {
    pub root: gtk::Revealer,
    entry: gtk::Entry,
    count: gtk::Label,
    previous: gtk::Button,
    next: gtk::Button,
    /// The page being searched.
    view: RefCell<Option<(glib::WeakRef<WebView>, Vec<glib::SignalHandlerId>)>>,
    /// The next search is the first of its text in this page.
    fresh: Cell<bool>,
    /// Chromium only highlights on a first search: then go to a match.
    go: Cell<bool>,
}

fn label(count: i32, active: i32) -> String {
    match count {
        0 => "No matches".into(),
        n => format!("{active} of {n}"),
    }
}

impl FindBar {
    pub fn new() -> Rc<Self> {
        let entry = gtk::Entry::builder().placeholder_text("Find in Page").width_chars(24).build();
        entry.update_property(&[gtk::accessible::Property::Label("Find in Page")]);
        let count = gtk::Label::builder().css_classes(["dim-label", "numeric"]).width_chars(10).xalign(1.0).build();
        let previous = ui::icon_button("go-up-symbolic", "Previous Match (Shift+Enter)");
        let next = ui::icon_button("go-down-symbolic", "Next Match (Enter)");
        let close = ui::icon_button("window-close-symbolic", "Close (Esc)");
        let row = gtk::Box::builder().spacing(6).css_classes(["find-bar"]).build();
        row.append(&entry);
        row.append(&count);
        for b in [&previous, &next, &close] {
            b.add_css_class("flat");
            row.append(b);
        }
        let root = gtk::Revealer::builder()
            .child(&row)
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .visible(false)
            .build();
        let bar = Rc::new(Self {
            root,
            entry,
            count,
            previous,
            next,
            view: RefCell::default(),
            fresh: Cell::new(true),
            go: Cell::new(false),
        });
        bar.set_count(None);

        // hidden once it slid away (an empty revealer still takes clicks)
        bar.root.connect_child_revealed_notify(|r| {
            if !r.reveals_child() {
                r.set_visible(false);
            }
        });
        let weak = Rc::downgrade(&bar);
        bar.entry.connect_changed(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.fresh.set(true);
                bar.step(true);
            }
        });
        for (button, forward) in [(&bar.previous, false), (&bar.next, true)] {
            let weak = Rc::downgrade(&bar);
            button.connect_clicked(move |_| {
                if let Some(bar) = weak.upgrade() {
                    bar.step(forward);
                }
            });
        }
        let weak = Rc::downgrade(&bar);
        close.connect_clicked(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.close();
            }
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(&bar);
        keys.connect_key_pressed(move |_, key, _, state| {
            let Some(bar) = weak.upgrade() else { return glib::Propagation::Proceed };
            match key {
                gdk::Key::Escape => bar.close(),
                gdk::Key::Return | gdk::Key::KP_Enter
                    if bar.entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN) =>
                {
                    bar.step(!state.contains(gdk::ModifierType::SHIFT_MASK))
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        bar.root.add_controller(keys);
        bar
    }

    fn is_open(&self) -> bool {
        self.root.reveals_child()
    }

    fn page(&self) -> Option<WebView> {
        self.view.borrow().as_ref().and_then(|(v, _)| v.upgrade())
    }

    fn set_count(&self, result: Option<(i32, i32)>) {
        let text = result.map(|(count, active)| label(count, active)).unwrap_or_default();
        self.count.set_label(&text);
        let none = result.is_some_and(|(count, _)| count == 0);
        if none {
            self.entry.add_css_class("error");
        } else {
            self.entry.remove_css_class("error");
        }
        let some = result.is_some_and(|(count, _)| count > 0);
        self.previous.set_sensitive(some);
        self.next.set_sensitive(some);
    }

    /// Ctrl+F: opens for `view`, with the last words selected.
    pub fn open(self: &Rc<Self>, view: &WebView) {
        self.attach(view);
        self.root.set_visible(true);
        self.root.set_reveal_child(true);
        self.entry.grab_focus();
        self.entry.select_region(0, -1);
        if self.fresh.get() {
            self.step(true);
        }
    }

    /// F3, Ctrl+G: the next match (or the one before), opening the bar.
    pub fn again(self: &Rc<Self>, view: &WebView, forward: bool) {
        if self.is_open() && !self.entry.text().is_empty() {
            self.step(forward);
        } else {
            self.open(view);
        }
    }

    fn attach(self: &Rc<Self>, view: &WebView) {
        if self.page().as_ref() == Some(view) {
            return;
        }
        self.detach(false);
        let weak = Rc::downgrade(self);
        let result = view.connect_find_result(move |_, count, active, last| {
            // not yet final: only good news, else "No matches" flashes
            if let Some(bar) = weak.upgrade().filter(|_| last || count > 0) {
                if last && count > 0 && bar.go.take() && active < 1 {
                    return bar.step(true);
                }
                if active > 0 || count == 0 {
                    bar.set_count(Some((count, active)));
                }
            }
        });
        // another page: its own search
        let weak = Rc::downgrade(self);
        let loading = view.connect_is_loading_notify(move |view| {
            if let Some(bar) = weak.upgrade() {
                bar.fresh.set(true);
                if !view.is_loading() && bar.is_open() {
                    bar.step(true);
                }
            }
        });
        self.fresh.set(true);
        *self.view.borrow_mut() = Some((view.downgrade(), vec![result, loading]));
    }

    fn detach(&self, keep: bool) {
        let Some((view, handlers)) = self.view.take() else { return };
        if let Some(view) = view.upgrade() {
            for id in handlers {
                view.disconnect(id);
            }
            view.stop_finding(keep);
        }
    }

    fn step(&self, forward: bool) {
        let Some(view) = self.page() else { return };
        let text = self.entry.text();
        if text.is_empty() {
            view.stop_finding(false);
            self.fresh.set(true);
            self.set_count(None);
            return;
        }
        let fresh = self.fresh.replace(false);
        self.go.set(fresh);
        view.find(&text, forward, fresh);
    }

    /// The bar goes, and the page has the keyboard again.
    pub fn close(&self) {
        let view = self.page();
        self.hide(true);
        if let Some(view) = view {
            view.grab_focus();
        }
    }

    /// Another tab came in front.
    pub fn hide(&self, keep: bool) {
        self.detach(keep);
        self.root.set_reveal_child(false);
        self.set_count(None);
        self.fresh.set(true);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn counts() {
        assert_eq!(super::label(0, 0), "No matches");
        assert_eq!(super::label(12, 3), "3 of 12");
    }
}
