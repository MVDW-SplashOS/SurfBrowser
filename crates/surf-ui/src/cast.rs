//! "Cast to a Device": where a page's video or presentation goes, asked when
//! its cast button is clicked, and where this tab or the screen goes, from
//! the menu (surf-engine's cast.rs).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use surf_engine::{CastDevice, CastMode, CastState, WebView};

/// After this long without a device, what may be the matter.
const SLOW: Duration = Duration::from_secs(6);

struct Picker {
    view: glib::WeakRef<WebView>,
    dialog: adw::Dialog,
    list: gtk::ListBox,
    searching: gtk::Box,
    /// What goes there, when there is a choice.
    what: adw::ComboRow,
    what_box: gtk::ListBox,
    modes: RefCell<Vec<CastMode>>,
    devices: RefCell<Vec<CastDevice>>,
    /// The one picked here: once it is connected, the dialog is done.
    picked: RefCell<Option<String>>,
    done: Cell<bool>,
}

thread_local! {
    static OPEN: RefCell<Vec<Rc<Picker>>> = const { RefCell::new(Vec::new()) };
}

pub fn install() {
    surf_engine::set_cast_handler(|view, devices| {
        let open = OPEN.with_borrow(|o| o.iter().find(|p| p.view.upgrade().as_ref() == Some(view)).cloned());
        match (open, devices) {
            (Some(picker), Some(devices)) => picker.show(devices),
            (Some(picker), None) => {
                picker.dialog.force_close();
            }
            (None, Some(devices)) => ask(view, devices),
            (None, None) => {}
        }
    });
}

/// The menu's "Cast…", where this engine or page cannot.
pub(crate) fn unavailable(view: &WebView) {
    let alert = adw::AlertDialog::new(
        Some("Cannot Cast from Here"),
        Some("Casting needs an open page, and SplashOS’s build of the web engine."),
    );
    alert.add_response("close", "Close");
    alert.present(Some(view));
}

fn ask(view: &WebView, devices: Vec<CastDevice>) {
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let spinner = adw::Spinner::builder().width_request(32).height_request(32).build();
    let label = gtk::Label::builder().label("Looking for devices…").css_classes(["heading"]).build();
    let hint = gtk::Label::builder()
        .label("Turn the TV or speaker on, and connect it to the same network as this computer.")
        .wrap(true)
        .justify(gtk::Justification::Center)
        .max_width_chars(34)
        .css_classes(["dim-label"])
        .opacity(0.0)
        .build();
    let searching = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(18)
        .margin_bottom(18)
        .valign(gtk::Align::Center)
        .vexpand(true)
        .build();
    searching.append(&spinner);
    searching.append(&label);
    searching.append(&hint);
    glib::timeout_add_local_once(
        SLOW,
        glib::clone!(
            #[weak]
            hint,
            move || hint.set_opacity(1.0)
        ),
    );
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .margin_top(6)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .build();
    let what = adw::ComboRow::builder().title("Show").build();
    let what_box = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .margin_bottom(12)
        .visible(false)
        .build();
    what_box.append(&what);
    content.append(&what_box);
    content.append(&searching);
    content.append(&list);
    let scrolled = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&content).build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&scrolled));
    let dialog = adw::Dialog::builder()
        // (of one size: devices come and go while it is open)
        .title("Cast to a Device")
        .content_width(380)
        .content_height(300)
        .child(&toolbar)
        .build();
    let picker = Rc::new(Picker {
        view: view.downgrade(),
        dialog,
        list,
        searching,
        what,
        what_box,
        modes: RefCell::default(),
        devices: RefCell::default(),
        picked: RefCell::default(),
        done: Cell::new(false),
    });
    let weak = Rc::downgrade(&picker);
    picker.what.connect_selected_notify(move |_| {
        if let Some(picker) = weak.upgrade() {
            picker.rows(&picker.devices.borrow());
        }
    });
    let weak = Rc::downgrade(&picker);
    picker.dialog.connect_closed(move |_| {
        let Some(picker) = weak.upgrade() else { return };
        OPEN.with_borrow_mut(|o| o.retain(|p| !Rc::ptr_eq(p, &picker)));
        if let Some(view) = picker.view.upgrade() {
            view.close_cast();
        }
    });
    OPEN.with_borrow_mut(|o| o.push(picker.clone()));
    picker.fill(&devices);
    picker.devices.replace(devices);
    picker.dialog.present(Some(view));
}

impl Picker {
    fn show(self: &Rc<Self>, devices: Vec<CastDevice>) {
        if *self.devices.borrow() == devices {
            return;
        }
        self.fill(&devices);
        let picked = self.picked.borrow().clone();
        let connected = devices.iter().any(|d| Some(&d.id) == picked.as_ref() && d.state == CastState::Connected);
        if connected && !self.done.replace(true) {
            // (long enough to see that it worked)
            let dialog = self.dialog.downgrade();
            glib::timeout_add_local_once(Duration::from_millis(900), move || {
                if let Some(dialog) = dialog.upgrade() {
                    dialog.close();
                }
            });
        }
        self.devices.replace(devices);
    }

    fn fill(self: &Rc<Self>, devices: &[CastDevice]) {
        let modes: Vec<CastMode> = [CastMode::Page, CastMode::Tab, CastMode::Screen]
            .into_iter()
            .filter(|m| devices.iter().any(|d| d.modes.contains(m)))
            .collect();
        if *self.modes.borrow() != modes {
            let now = self.mode();
            let names: Vec<&str> = modes
                .iter()
                .map(|m| match m {
                    CastMode::Page => "What the Page Offers",
                    CastMode::Tab => "This Tab",
                    CastMode::Screen => "The Whole Screen",
                })
                .collect();
            let at = modes.iter().position(|m| *m == now).unwrap_or(0);
            self.modes.replace(modes);
            self.what.set_model(Some(&gtk::StringList::new(&names)));
            self.what.set_selected(at as u32);
        }
        self.what_box.set_visible(self.modes.borrow().len() > 1);
        self.rows(devices);
    }

    fn mode(&self) -> CastMode {
        self.modes.borrow().get(self.what.selected() as usize).copied().unwrap_or(CastMode::Page)
    }

    fn rows(self: &Rc<Self>, devices: &[CastDevice]) {
        self.list.remove_all();
        self.list.set_visible(!devices.is_empty());
        self.searching.set_visible(devices.is_empty());
        for device in devices {
            self.list.append(&self.row(device));
        }
    }

    fn row(self: &Rc<Self>, device: &CastDevice) -> adw::ActionRow {
        let row = adw::ActionRow::builder().title(glib::markup_escape_text(&device.name)).build();
        row.add_prefix(&gtk::Image::from_icon_name(if device.audio {
            "audio-speakers-symbolic"
        } else {
            "video-display-symbolic"
        }));
        let state = match device.state {
            CastState::Available => None,
            CastState::Connecting => Some("Connecting…"),
            CastState::Connected => Some(device.playing.as_deref().unwrap_or("Connected")),
            CastState::Disconnecting => Some("Stopping…"),
            CastState::Unavailable => Some("Not available now"),
        };
        if let Some(text) = device.issue.as_deref().or(state) {
            row.set_subtitle(&glib::markup_escape_text(text));
        }
        match device.state {
            CastState::Connecting | CastState::Disconnecting => row.add_suffix(&adw::Spinner::new()),
            CastState::Connected => {
                if let Some(route) = device.route.clone() {
                    let stop = gtk::Button::builder().label("Stop").valign(gtk::Align::Center).build();
                    let view = self.view.clone();
                    stop.connect_clicked(move |_| {
                        if let Some(view) = view.upgrade() {
                            view.stop_casting(&route);
                        }
                    });
                    row.add_suffix(&stop);
                }
            }
            CastState::Available => {
                row.set_activatable(true);
                row.set_sensitive(device.modes.contains(&self.mode()));
                let (this, id) = (Rc::downgrade(self), device.id.clone());
                row.connect_activated(move |_| {
                    let Some(this) = this.upgrade() else { return };
                    this.picked.replace(Some(id.clone()));
                    if let Some(view) = this.view.upgrade() {
                        view.cast_to(&id, this.mode());
                    }
                });
            }
            CastState::Unavailable => row.set_sensitive(false),
        }
        row
    }
}
