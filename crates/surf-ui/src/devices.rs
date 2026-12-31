//! A site's request for a USB, serial, HID or Bluetooth device: the dialog
//! that lists the devices Chromium finds (surf-engine's devices.rs), as
//! Chrome's chooser does. One per request; the list follows the engine's.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use surf_engine::{DeviceChooser, WebView, device_chooser_action};

struct Prompt {
    id: i64,
    dialog: adw::Dialog,
    heading: gtk::Label,
    list: gtk::ListBox,
    stack: gtk::Stack,
    empty: adw::StatusPage,
    spinner: adw::Spinner,
    rescan: gtk::Button,
    connect: gtk::Button,
    last: RefCell<Option<DeviceChooser>>,
    /// The device rows' check buttons (several at once).
    checks: RefCell<Vec<gtk::CheckButton>>,
}

thread_local! {
    static OPEN: RefCell<Vec<Rc<Prompt>>> = const { RefCell::new(Vec::new()) };
}

pub fn install() {
    surf_engine::set_device_chooser_handler(|view, id, chooser| {
        let open = OPEN.with_borrow(|o| o.iter().find(|p| p.id == id).cloned());
        match (open, chooser) {
            (Some(prompt), Some(chooser)) => prompt.show(chooser),
            (Some(prompt), None) => close(&prompt),
            (None, Some(chooser)) => ask(view, chooser),
            (None, None) => {}
        }
    });
}

fn close(prompt: &Rc<Prompt>) {
    OPEN.with_borrow_mut(|o| o.retain(|p| !Rc::ptr_eq(p, prompt)));
    prompt.dialog.force_close();
}

/// Answers the request and closes the dialog.
fn answer(prompt: &Rc<Prompt>, action: &str, indices: &[usize]) {
    if let Some(last) = prompt.last.borrow().as_ref() {
        let names: Vec<_> = indices.iter().filter_map(|&i| last.devices.get(i)).map(|d| &d.name).collect();
        log::info!("device request {}: {action} {names:?}", prompt.id);
    }
    device_chooser_action(prompt.id, action, indices);
    close(prompt);
}

fn ask(view: &WebView, chooser: DeviceChooser) {
    let heading = gtk::Label::builder().wrap(true).justify(gtk::Justification::Center).css_classes(["title-2"]).build();
    let list = gtk::ListBox::builder().css_classes(["boxed-list"]).build();
    let scroller = gtk::ScrolledWindow::builder()
        .child(&list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .height_request(240)
        .build();
    let empty = adw::StatusPage::builder().icon_name("drive-removable-media-symbolic").css_classes(["compact"]).build();
    // (one size, whether it lists devices or not, as Chrome's)
    let stack = gtk::Stack::new();
    stack.add_named(&scroller, Some("list"));
    stack.add_named(&empty, Some("empty"));
    let spinner = adw::Spinner::builder().visible(false).build();
    let rescan = gtk::Button::builder().label("Search Again").visible(false).build();
    let cancel = gtk::Button::builder().label("Cancel").build();
    let connect = gtk::Button::builder().label("Connect").sensitive(false).css_classes(["suggested-action"]).build();
    let buttons = gtk::Box::builder().spacing(6).build();
    buttons.append(&spinner);
    buttons.append(&rescan);
    buttons.append(&gtk::Box::builder().hexpand(true).build());
    buttons.append(&cancel);
    buttons.append(&connect);
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(24)
        .margin_start(18)
        .margin_end(18)
        .build();
    content.append(&heading);
    content.append(&stack);
    content.append(&buttons);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
    toolbar.set_content(Some(&content));
    let dialog = adw::Dialog::builder().content_width(crate::ui::FORM_WIDTH).child(&toolbar).build();
    let prompt = Rc::new(Prompt {
        id: chooser.id,
        dialog,
        heading,
        list,
        stack,
        empty,
        spinner,
        rescan,
        connect,
        last: RefCell::default(),
        checks: RefCell::default(),
    });
    // closed by the user (Escape, the close button): no device
    let weak = Rc::downgrade(&prompt);
    prompt.dialog.connect_close_attempt(move |dialog| match weak.upgrade() {
        Some(prompt) => answer(&prompt, "cancel", &[]),
        None => dialog.force_close(),
    });
    prompt.dialog.set_can_close(false);
    let weak = Rc::downgrade(&prompt);
    cancel.connect_clicked(move |_| {
        if let Some(prompt) = weak.upgrade() {
            answer(&prompt, "cancel", &[]);
        }
    });
    let id = chooser.id;
    prompt.rescan.connect_clicked(move |_| device_chooser_action(id, "rescan", &[]));
    let weak = Rc::downgrade(&prompt);
    prompt.connect.connect_clicked(move |_| {
        if let Some(prompt) = weak.upgrade() {
            let picked = prompt.picked();
            if !picked.is_empty() {
                answer(&prompt, "select", &picked);
            }
        }
    });
    let weak = Rc::downgrade(&prompt);
    prompt.list.connect_selected_rows_changed(move |_| {
        if let Some(prompt) = weak.upgrade() {
            prompt.connect.set_sensitive(!prompt.picked().is_empty());
        }
    });
    // a double click (or Enter) on a device connects it
    let weak = Rc::downgrade(&prompt);
    prompt.list.connect_row_activated(move |_, row| {
        if let Some(prompt) = weak.upgrade()
            && prompt.checks.borrow().is_empty()
        {
            answer(&prompt, "select", &[row.index() as usize]);
        }
    });
    OPEN.with_borrow_mut(|o| o.push(prompt.clone()));
    prompt.show(chooser);
    prompt.dialog.present(Some(view));
}

/// A Bluetooth device's signal, as an icon.
fn signal_icon(level: u32) -> &'static str {
    match level {
        0 => "network-cellular-signal-none-symbolic",
        1 => "network-cellular-signal-weak-symbolic",
        2 => "network-cellular-signal-ok-symbolic",
        3 => "network-cellular-signal-good-symbolic",
        _ => "network-cellular-signal-excellent-symbolic",
    }
}

/// What the dialog says when the list is empty: (title, description).
fn empty_words(chooser: &DeviceChooser) -> (String, String) {
    if chooser.adapter_off {
        ("Bluetooth Is Off".into(), "Turn Bluetooth on in the system’s settings to find devices".into())
    } else if chooser.unauthorized {
        ("Bluetooth Not Allowed".into(), "The system does not let Surf use Bluetooth".into())
    } else if chooser.scanning {
        ("Searching…".into(), String::new())
    } else {
        let none = if chooser.none.is_empty() { "No compatible devices found." } else { &chooser.none };
        (none.trim_end_matches('.').to_string(), "Connect the device, then search again".into())
    }
}

impl Prompt {
    /// The indices of the devices picked.
    fn picked(&self) -> Vec<usize> {
        let checks = self.checks.borrow();
        if checks.is_empty() {
            self.list.selected_rows().iter().map(|r| r.index() as usize).collect()
        } else {
            checks.iter().enumerate().filter(|(_, c)| c.is_active()).map(|(i, _)| i).collect()
        }
    }

    fn show(self: &Rc<Self>, chooser: DeviceChooser) {
        if self.last.borrow().as_ref() == Some(&chooser) {
            return;
        }
        self.heading.set_label(&chooser.title);
        self.dialog.set_title(&chooser.title);
        if !chooser.ok.is_empty() {
            self.connect.set_label(&chooser.ok);
        }
        self.rescan.set_visible(chooser.can_rescan && !chooser.scanning);
        self.spinner.set_visible(chooser.scanning);
        // the device picked stays picked when the list changes
        let picked: Vec<String> = {
            let last = self.last.borrow();
            let names: Vec<String> =
                last.as_ref().map(|l| l.devices.iter().map(|d| d.name.clone()).collect()).unwrap_or_default();
            self.picked().into_iter().filter_map(|i| names.get(i).cloned()).collect()
        };
        while let Some(c) = self.list.first_child() {
            self.list.remove(&c);
        }
        self.checks.borrow_mut().clear();
        self.list.set_selection_mode(if chooser.multiple {
            gtk::SelectionMode::None
        } else {
            gtk::SelectionMode::Single
        });
        for device in &chooser.devices {
            let mut subtitle = Vec::new();
            if device.connected {
                subtitle.push("Connected");
            } else if device.paired {
                subtitle.push("Paired");
            }
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&device.name).as_str())
                .subtitle(subtitle.join(", "))
                .activatable(true)
                .build();
            if let Some(level) = device.signal {
                row.add_suffix(&gtk::Image::from_icon_name(signal_icon(level)));
            }
            if chooser.multiple {
                let check = gtk::CheckButton::builder().valign(gtk::Align::Center).build();
                check.set_active(picked.contains(&device.name));
                let connect = self.connect.downgrade();
                let weak = Rc::downgrade(self);
                check.connect_toggled(move |_| {
                    if let (Some(prompt), Some(connect)) = (weak.upgrade(), connect.upgrade()) {
                        connect.set_sensitive(!prompt.picked().is_empty());
                    }
                });
                row.add_prefix(&check);
                row.set_activatable_widget(Some(&check));
                self.checks.borrow_mut().push(check);
            }
            self.list.append(&row);
            if !chooser.multiple && picked.contains(&device.name) {
                self.list.select_row(Some(&row));
            }
        }
        self.connect.set_sensitive(!self.picked().is_empty());
        let (title, description) = empty_words(&chooser);
        self.empty.set_title(&title);
        self.empty.set_description(Some(&description).filter(|d| !d.is_empty()).map(String::as_str));
        self.empty.set_icon_name(Some(if chooser.adapter_off || chooser.unauthorized || chooser.can_rescan {
            "bluetooth-symbolic"
        } else {
            "drive-removable-media-symbolic"
        }));
        self.stack.set_visible_child_name(if chooser.devices.is_empty() { "empty" } else { "list" });
        *self.last.borrow_mut() = Some(chooser);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chooser() -> DeviceChooser {
        DeviceChooser {
            id: 1,
            title: "a wants to connect".into(),
            ok: "Connect".into(),
            none: "No compatible devices found.".into(),
            multiple: false,
            can_rescan: false,
            scanning: false,
            adapter_off: false,
            unauthorized: false,
            devices: vec![],
        }
    }

    #[test]
    fn empty_list_words() {
        assert_eq!(empty_words(&chooser()).0, "No compatible devices found");
        assert_eq!(empty_words(&DeviceChooser { scanning: true, ..chooser() }).0, "Searching…");
        assert_eq!(empty_words(&DeviceChooser { adapter_off: true, ..chooser() }).0, "Bluetooth Is Off");
    }

    #[test]
    fn signals() {
        let icons: std::collections::HashSet<_> = (0..6).map(signal_icon).collect();
        assert_eq!(icons.len(), 5);
        assert_eq!(empty_words(&DeviceChooser { unauthorized: true, ..chooser() }).0, "Bluetooth Not Allowed");
        assert_eq!(empty_words(&DeviceChooser { none: String::new(), ..chooser() }).0, "No compatible devices found");
    }

    #[gtk::test]
    fn picking() {
        adw::init().unwrap();
        let device = |name: &str, paired, connected| surf_engine::Device {
            name: name.into(),
            paired,
            connected,
            signal: paired.then_some(3),
        };
        let view = WebView::new();
        let window = adw::Window::builder().content(&view).build();
        window.present();
        let open = || OPEN.with_borrow(|o| o.last().cloned()).unwrap();
        let two = vec![device("One", true, false), device("Two", false, true)];
        ask(&view, DeviceChooser { devices: two.clone(), ..chooser() });
        let prompt = open();
        assert!(
            crate::test_widgets::has(&prompt.list, "Paired") && crate::test_widgets::has(&prompt.list, "Connected")
        );
        assert!(!prompt.connect.is_sensitive());
        prompt.connect.emit_clicked(); // (nothing picked: it stays)
        prompt.list.select_row(prompt.list.row_at_index(1).as_ref());
        assert!(prompt.connect.is_sensitive());
        // the same again, then one more in front: "Two" stays picked
        prompt.show(DeviceChooser { devices: two.clone(), ..chooser() });
        let mut three = two.clone();
        three.insert(0, device("New", false, false));
        prompt.show(DeviceChooser { devices: three, ..chooser() });
        assert_eq!(prompt.picked(), [2]);
        prompt.connect.emit_clicked();
        assert!(OPEN.with_borrow(|o| o.is_empty()));
        // several at once
        ask(&view, DeviceChooser { multiple: true, devices: two, ..chooser() });
        let prompt = open();
        prompt.checks.borrow()[1].set_active(true);
        assert!(prompt.connect.is_sensitive() && prompt.picked() == [1]);
        prompt.checks.borrow()[1].set_active(false);
        assert!(!prompt.connect.is_sensitive());
        prompt.dialog.close();
        assert!(OPEN.with_borrow(|o| o.is_empty()));
        window.destroy();
    }
}
