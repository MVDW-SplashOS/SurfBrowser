//! The Device panel: the page as a phone or tablet shows it (its size,
//! touch, what it says it is), and as other people have it: a dark desktop,
//! no motion, a slow computer, another place, colours they cannot tell
//! apart. All of it goes back when the tools close.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use gtk::subclass::prelude::ObjectSubclassIsExt;
use serde_json::{Value, json};
use surf_engine::WebView;

use super::page::{Frame, Page};

#[derive(Clone, Copy, PartialEq)]
enum Agent {
    Own,
    IPhone,
    IPad,
    Android,
}

struct Device {
    name: &'static str,
    size: (i32, i32),
    /// Its pixels for each of the page's.
    ratio: f64,
    agent: Agent,
}

const fn device(name: &'static str, size: (i32, i32), ratio: f64, agent: Agent) -> Device {
    Device { name, size, ratio, agent }
}

/// The first two: the window as it is, and any size.
const DEVICES: [Device; 11] = [
    device("This Window", (0, 0), 0.0, Agent::Own),
    device("Any Size", (400, 700), 0.0, Agent::Own),
    device("iPhone SE", (375, 667), 2.0, Agent::IPhone),
    device("iPhone 15 Pro", (393, 852), 3.0, Agent::IPhone),
    device("iPhone 15 Pro Max", (430, 932), 3.0, Agent::IPhone),
    device("Pixel 8", (412, 915), 2.625, Agent::Android),
    device("Galaxy S24", (360, 780), 3.0, Agent::Android),
    device("iPad Mini", (768, 1024), 2.0, Agent::IPad),
    device("iPad Pro 12.9″", (1024, 1366), 2.0, Agent::IPad),
    device("Galaxy Tab S9", (800, 1280), 2.0, Agent::Android),
    device("Small Laptop", (1366, 768), 1.0, Agent::Own),
];
const ANY: u32 = 1;

const VISION: [(&str, &str); 7] = [
    ("As It Is", "none"),
    ("Blurred", "blurredVision"),
    ("Less Contrast", "reducedContrast"),
    ("No Red (Protanopia)", "protanopia"),
    ("No Green (Deuteranopia)", "deuteranopia"),
    ("No Blue (Tritanopia)", "tritanopia"),
    ("No Colours (Achromatopsia)", "achromatopsia"),
];
const PROCESSORS: [(&str, f64); 5] = [
    ("As Fast as It Is", 1.0),
    ("2 Times Slower", 2.0),
    ("4 Times Slower", 4.0),
    ("6 Times Slower", 6.0),
    ("20 Times Slower", 20.0),
];
const PLACES: [(&str, Option<(f64, f64)>); 8] = [
    ("Where It Is", None),
    ("Not Known", None),
    ("Amsterdam", Some((52.37, 4.9))),
    ("London", Some((51.51, -0.13))),
    ("New York", Some((40.71, -74.01))),
    ("San Francisco", Some((37.77, -122.42))),
    ("São Paulo", Some((-23.55, -46.63))),
    ("Tokyo", Some((35.69, 139.69))),
];
/// What shows how the page is drawn.
const SHOWN: [(&str, &str); 5] = [
    ("Show What Is Painted", "Overlay.setShowPaintRects"),
    ("Show What Moves", "Overlay.setShowLayoutShiftRegions"),
    ("Show Layers", "Overlay.setShowDebugBorders"),
    ("Show Slow Scrolling", "Overlay.setShowScrollBottleneckRects"),
    ("Show Frames per Second", "Overlay.setShowFPSCounter"),
];

type Change = (&'static str, Value);
type OnChange = Box<dyn Fn(&Rc<Emulation>)>;

pub(crate) struct Emulation {
    pub root: gtk::Box,
    page: Rc<Page>,
    view: glib::WeakRef<WebView>,
    device: adw::ComboRow,
    width: adw::SpinRow,
    height: adw::SpinRow,
    touch: adw::SwitchRow,
    /// What is changed now, and what undoes it.
    changes: RefCell<BTreeMap<&'static str, (Change, Change)>>,
    /// How large the page is drawn (1: as it is), when it has a size.
    scale: Cell<f64>,
    fits: RefCell<Option<glib::SourceId>>,
    /// The room there was when it was last made to fit.
    room: Cell<(i32, i32)>,
    /// Chromium's version, for what a phone's says.
    version: RefCell<String>,
    note: gtk::Label,
}

fn group(title: &str, rows: &[&gtk::Widget]) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(title).build();
    rows.iter().for_each(|r| group.add(*r));
    group
}

fn choice(title: &str, names: &[&str]) -> adw::ComboRow {
    adw::ComboRow::builder().title(title).model(&gtk::StringList::new(names)).build()
}

/// What a device's browser says it is, for the page and for servers.
fn agent(agent: Agent, name: &str, version: &str) -> Option<Value> {
    let apple = |system: &str, device: &str| {
        format!(
            "Mozilla/5.0 ({device}; CPU {system} 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) \
             Version/17.5 Mobile/15E148 Safari/604.1"
        )
    };
    match agent {
        Agent::Own => None,
        Agent::IPhone => Some(json!({ "userAgent": apple("iPhone OS", "iPhone"), "platform": "iPhone" })),
        Agent::IPad => Some(json!({ "userAgent": apple("OS", "iPad"), "platform": "iPad" })),
        Agent::Android => {
            let major = version.split('.').next().unwrap_or("");
            let mobile = !name.contains("Tab");
            let kind = if mobile { " Mobile" } else { "" };
            let text = format!(
                "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) \
                 Chrome/{major}.0.0.0{kind} Safari/537.36"
            );
            let brand = |name: &str, version: &str| json!({ "brand": name, "version": version });
            Some(json!({ "userAgent": text, "platform": "Linux armv81", "userAgentMetadata": {
                "brands": [brand("Not_A Brand", "24"), brand("Chromium", major), brand("Google Chrome", major)],
                "platform": "Android", "platformVersion": "14.0.0", "architecture": "", "model": name, "mobile": mobile,
            } }))
        }
    }
}

/// How large a page of that size can be drawn in the room there is.
fn fitting((width, height): (i32, i32), (room_width, room_height): (i32, i32)) -> f64 {
    if room_width <= 0 || room_height <= 0 {
        return 1.0;
    }
    let least = (room_width as f64 / width.max(1) as f64).min(room_height as f64 / height.max(1) as f64);
    least.clamp(0.1, 1.0)
}

mod layout {
    use std::cell::Cell;

    use gtk::glib;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    #[derive(Default)]
    pub struct Sized {
        pub(super) size: Cell<(i32, i32)>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Sized {
        const NAME: &'static str = "SurfDevToolsSized";
        type Type = super::Sized;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for Sized {}

    impl LayoutManagerImpl for Sized {
        fn measure(&self, widget: &gtk::Widget, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            // (GTK warns of children that were not asked)
            if let Some(child) = widget.first_child() {
                child.measure(orientation, -1);
            }
            let (width, height) = self.size.get();
            (0, if orientation == gtk::Orientation::Horizontal { width } else { height }, -1, -1)
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, height: i32, baseline: i32) {
            if let Some(child) = widget.first_child() {
                child.allocate(width, height, baseline, None);
            }
        }
    }
}

glib::wrapper! {
    /// Its widget is of this size where there is room; the window can still
    /// be made smaller.
    pub struct Sized(ObjectSubclass<layout::Sized>) @extends gtk::LayoutManager;
}

fn sized(width: i32, height: i32) -> Sized {
    let layout: Sized = glib::Object::new();
    layout.imp().size.set((width, height));
    layout
}

impl Emulation {
    pub fn new(page: Rc<Page>, view: Option<&WebView>, reload_page: impl Fn() + 'static) -> Rc<Self> {
        let names: Vec<&str> = DEVICES.iter().map(|d| d.name).collect();
        let device = choice("Device", &names);
        let size = |title: &str| {
            let row = adw::SpinRow::with_range(50.0, 9999.0, 1.0);
            row.set_title(title);
            row.set_visible(false);
            row
        };
        let (width, height) = (size("Width"), size("Height"));
        let turn = adw::ButtonRow::builder().title("Turn It").start_icon_name("object-rotate-right-symbolic").build();
        turn.set_visible(false);
        let touch = adw::SwitchRow::builder().title("Touch").visible(false).build();
        let reload = adw::ButtonRow::builder().title("Reload Page").start_icon_name("view-refresh-symbolic").build();
        reload.connect_activated(move |_| reload_page());
        let note = gtk::Label::builder()
            .label("Many pages ask what they are shown on only when they load.")
            .wrap(true)
            .xalign(0.0)
            .css_classes(["dim-label", "caption"])
            .build();

        let colours = choice("Colours", &["As the System's", "Light", "Dark"]);
        let motion = adw::SwitchRow::builder().title("Reduced Motion").build();
        let contrast = adw::SwitchRow::builder().title("More Contrast").build();
        let print = adw::SwitchRow::builder().title("As Printed").build();
        let vision = choice("Eyesight", &VISION.map(|v| v.0));
        let shown: Vec<adw::SwitchRow> =
            SHOWN.iter().map(|(title, _)| adw::SwitchRow::builder().title(*title).build()).collect();
        let processor = choice("Processor", &PROCESSORS.map(|p| p.0));
        let place = choice("Place", &PLACES.map(|p| p.0));
        let entry = |title: &str| adw::EntryRow::builder().title(title).show_apply_button(true).build();
        let zone = entry("Time Zone (Asia/Tokyo)");
        let language = entry("Language (nl-NL)");
        let scripts = adw::SwitchRow::builder().title("JavaScript").active(true).build();

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .margin_start(12)
            .margin_end(12)
            .margin_top(12)
            .margin_bottom(12)
            .build();
        content.append(&group(
            "Size",
            &[
                device.upcast_ref(),
                width.upcast_ref(),
                height.upcast_ref(),
                turn.upcast_ref(),
                touch.upcast_ref(),
                reload.upcast_ref(),
            ],
        ));
        content.append(&note);
        let mut look: Vec<&gtk::Widget> = vec![
            colours.upcast_ref(),
            motion.upcast_ref(),
            contrast.upcast_ref(),
            print.upcast_ref(),
            vision.upcast_ref(),
        ];
        look.extend(shown.iter().map(|s| s.upcast_ref::<gtk::Widget>()));
        content.append(&group("Drawing", &look));
        content.append(&group(
            "Surroundings",
            &[
                processor.upcast_ref(),
                place.upcast_ref(),
                zone.upcast_ref(),
                language.upcast_ref(),
                scripts.upcast_ref(),
            ],
        ));
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        let scroller = gtk::ScrolledWindow::builder().child(&content).vexpand(true);
        root.append(&scroller.hscrollbar_policy(gtk::PolicyType::Never).build());

        let emulation = Rc::new(Self {
            root,
            page,
            view: glib::WeakRef::new(),
            device,
            width,
            height,
            touch,
            changes: RefCell::default(),
            scale: Cell::new(1.0),
            fits: RefCell::default(),
            room: Cell::new((0, 0)),
            version: RefCell::default(),
            note,
        });
        emulation.view.set(view);
        let weak = Rc::downgrade(&emulation);
        emulation.page.session.call("Browser.getVersion", json!({}), move |r| {
            if let (Some(e), Ok(r)) = (weak.upgrade(), r) {
                let version = r["product"].as_str().and_then(|p| p.split_once('/')).map_or("", |p| p.1);
                *e.version.borrow_mut() = version.to_string();
            }
        });
        let on = |f: OnChange| {
            let weak = Rc::downgrade(&emulation);
            move || {
                if let Some(e) = weak.upgrade() {
                    f(&e);
                }
            }
        };
        let rows: Vec<gtk::Widget> = vec![
            emulation.width.clone().upcast(),
            emulation.height.clone().upcast(),
            turn.clone().upcast(),
            emulation.touch.clone().upcast(),
        ];
        let f = on(Box::new(move |e| {
            let device = &DEVICES[(e.device.selected() as usize).min(DEVICES.len() - 1)];
            rows.iter().for_each(|r| r.set_visible(device.size.0 > 0));
            if device.size.0 > 0 {
                e.width.set_value(device.size.0 as f64);
                e.height.set_value(device.size.1 as f64);
                e.touch.set_active(device.agent != Agent::Own);
            }
            e.show_device();
        }));
        emulation.device.connect_selected_notify(move |_| f());
        for row in [&emulation.width, &emulation.height] {
            let f = on(Box::new(|e| e.show_device()));
            row.connect_value_notify(move |_| f());
        }
        let f = on(Box::new(|e| {
            let (width, height) = (e.width.value(), e.height.value());
            e.width.set_value(height);
            e.height.set_value(width);
        }));
        turn.connect_activated(move |_| f());
        let f = on(Box::new(|e| e.show_device()));
        emulation.touch.connect_active_notify(move |_| f());

        let (c, m, k, p) = (colours.clone(), motion.clone(), contrast.clone(), print.clone());
        let media = Rc::new(on(Box::new(move |e| {
            let mut features = Vec::new();
            let mut add = |name: &str, value: &str| features.push(json!({ "name": name, "value": value }));
            match c.selected() {
                1 => add("prefers-color-scheme", "light"),
                2 => add("prefers-color-scheme", "dark"),
                _ => {}
            }
            if m.is_active() {
                add("prefers-reduced-motion", "reduce");
            }
            if k.is_active() {
                add("prefers-contrast", "more");
            }
            let medium = if p.is_active() { "print" } else { "" };
            let on = !features.is_empty() || p.is_active();
            let method = "Emulation.setEmulatedMedia";
            let change = (method, json!({ "media": medium, "features": features }));
            e.set("media", on.then_some(change), (method, json!({ "media": "", "features": [] })));
        })));
        let f = media.clone();
        colours.connect_selected_notify(move |_| f());
        for row in [&motion, &contrast, &print] {
            let f = media.clone();
            row.connect_active_notify(move |_| f());
        }
        let v = vision.clone();
        let f = on(Box::new(move |e| {
            let method = "Emulation.setEmulatedVisionDeficiency";
            let of = |at: usize| (method, json!({ "type": VISION[at].1 }));
            let at = (v.selected() as usize).min(VISION.len() - 1);
            e.set("vision", (at > 0).then(|| of(at)), of(0));
        }));
        vision.connect_selected_notify(move |_| f());
        for (row, (_, method)) in shown.iter().zip(SHOWN) {
            let r = row.clone();
            let f = on(Box::new(move |e| {
                // (each calls it differently)
                let of = |on: bool| (method, json!({ "result": on, "show": on }));
                e.set(method, r.is_active().then(|| of(true)), of(false));
            }));
            row.connect_active_notify(move |_| f());
        }
        let p = processor.clone();
        let f = on(Box::new(move |e| {
            let of = |rate: f64| ("Emulation.setCPUThrottlingRate", json!({ "rate": rate }));
            let rate = PROCESSORS[(p.selected() as usize).min(PROCESSORS.len() - 1)].1;
            e.set("processor", (rate > 1.0).then(|| of(rate)), of(1.0));
        }));
        processor.connect_selected_notify(move |_| f());
        let p = place.clone();
        let f = on(Box::new(move |e| {
            let at = (p.selected() as usize).min(PLACES.len() - 1);
            // (without a place: there is none to be had)
            let there = PLACES[at].1.map_or(
                json!({}),
                |(latitude, longitude)| json!({ "latitude": latitude, "longitude": longitude, "accuracy": 10 }),
            );
            let change = (at > 0).then_some(("Emulation.setGeolocationOverride", there));
            e.set("place", change, ("Emulation.clearGeolocationOverride", json!({})));
        }));
        place.connect_selected_notify(move |_| f());
        for (row, name, method, key) in [
            (&zone, "zone", "Emulation.setTimezoneOverride", "timezoneId"),
            (&language, "language", "Emulation.setLocaleOverride", "locale"),
        ] {
            let weak = Rc::downgrade(&emulation);
            row.connect_apply(move |row| {
                let Some(e) = weak.upgrade() else { return };
                let text = row.text().trim().to_string();
                let of = |text: &str| (method, json!({ key: text }));
                row.remove_css_class("error");
                let row = row.downgrade();
                let refused = move |_: String| {
                    if let Some(row) = row.upgrade() {
                        row.add_css_class("error");
                    }
                };
                e.set_or(name, (!text.is_empty()).then(|| of(&text)), of(""), refused);
            });
        }
        let s = scripts.clone();
        let f = on(Box::new(move |e| {
            let of = |off: bool| ("Emulation.setScriptExecutionDisabled", json!({ "value": off }));
            e.set("scripts", (!s.is_active()).then(|| of(true)), of(false));
        }));
        scripts.connect_active_notify(move |_| f());
        emulation
    }

    /// Changes something, or puts it back as it was.
    fn set(&self, what: &'static str, change: Option<Change>, back: Change) {
        self.set_or(what, change, back, |_| {});
    }

    fn set_or(&self, what: &'static str, change: Option<Change>, back: Change, refused: impl Fn(String) + 'static) {
        let was = match &change {
            Some(change) => self.changes.borrow_mut().insert(what, (change.clone(), back.clone())),
            None => self.changes.borrow_mut().remove(what),
        };
        if change.is_none() && was.is_none() {
            return;
        }
        let (method, params) = change.unwrap_or(back);
        self.page.session.call(method, params.clone(), move |r| {
            if let Err(e) = r {
                refused(e);
            }
        });
        // (the size is the whole page's)
        if what != "size" && what != "emit" {
            for session in self.page.documents().iter().skip(1) {
                session.send(method, params.clone());
            }
        }
    }

    /// A frame of another site that came sees the same.
    pub fn attached(&self, frame: &Frame) {
        let changes = self.changes.borrow();
        for (what, ((method, params), _)) in &*changes {
            if !frame.worker && *what != "size" && *what != "emit" {
                frame.session.send(method, params.clone());
            }
        }
    }

    /// Puts all of it back.
    pub fn forget(&self) {
        for (_, (method, params)) in self.changes.take().into_values() {
            self.page.documents().iter().for_each(|s| s.send(method, params.clone()));
        }
        self.free_view();
    }

    /// Whether the page is a phone's or tablet's now.
    pub fn is_mobile(&self) -> bool {
        DEVICES.get(self.device.selected() as usize).is_some_and(|d| d.agent != Agent::Own)
    }

    /// How large the page is drawn.
    pub fn scale(&self) -> f64 {
        self.scale.get()
    }

    fn free_view(&self) {
        if let Some(timer) = self.fits.take() {
            timer.remove();
        }
        self.scale.set(1.0);
        if let Some(view) = self.view.upgrade() {
            view.set_layout_manager(Some(gtk::BinLayout::new()));
            view.set_halign(gtk::Align::Fill);
            view.set_valign(gtk::Align::Fill);
        }
    }

    fn show_device(self: &Rc<Self>) {
        let at = self.device.selected();
        let device = &DEVICES[(at as usize).min(DEVICES.len() - 1)];
        let agent = agent(device.agent, device.name, &self.version.borrow());
        self.note.set_visible(at != ANY);
        let method = "Emulation.setUserAgentOverride";
        self.set("agent", agent.map(|a| (method, a)), (method, json!({ "userAgent": "" })));
        let touch = device.size.0 > 0 && self.touch.is_active();
        let method = "Emulation.setTouchEmulationEnabled";
        let on = json!({ "enabled": true, "maxTouchPoints": 5 });
        self.set("touch", touch.then_some((method, on)), (method, json!({ "enabled": false })));
        let method = "Emulation.setEmitTouchEventsForMouse";
        let on = json!({ "enabled": true, "configuration": "mobile" });
        self.set("emit", touch.then_some((method, on)), (method, json!({ "enabled": false })));
        if device.size.0 == 0 {
            self.set("size", None, ("Emulation.clearDeviceMetricsOverride", json!({})));
            return self.free_view();
        }
        self.fit(true);
        if self.fits.borrow().is_none() {
            // (the window and the tools' width change under it)
            let weak = Rc::downgrade(self);
            let timer = glib::timeout_add_local(std::time::Duration::from_millis(250), move || match weak.upgrade() {
                Some(e) => {
                    e.fit(false);
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            });
            *self.fits.borrow_mut() = Some(timer);
        }
    }

    /// Makes the page as large as the device, or smaller when that does not
    /// fit where it is.
    fn fit(&self, anew: bool) {
        let room = self.view.upgrade().and_then(|v| v.parent()).map_or((0, 0), |p| (p.width(), p.height()));
        if self.room.replace(room) == room && !anew {
            return;
        }
        let device = &DEVICES[(self.device.selected() as usize).min(DEVICES.len() - 1)];
        let (width, height) = (self.width.value() as i32, self.height.value() as i32);
        let scale = fitting((width, height), room);
        self.scale.set(scale);
        if let Some(view) = self.view.upgrade() {
            view.set_halign(gtk::Align::Center);
            view.set_valign(gtk::Align::Center);
            view.set_layout_manager(Some(sized((width as f64 * scale) as i32, (height as f64 * scale) as i32)));
        }
        let turned = width > height;
        let mobile = device.agent != Agent::Own;
        let screen = if turned { ("landscapePrimary", 90) } else { ("portraitPrimary", 0) };
        let change = json!({
            "width": width, "height": height, "deviceScaleFactor": device.ratio, "mobile": mobile, "scale": scale,
            "screenWidth": width, "screenHeight": height,
            "screenOrientation": { "type": screen.0, "angle": screen.1 },
        });
        self.set(
            "size",
            Some(("Emulation.setDeviceMetricsOverride", change)),
            ("Emulation.clearDeviceMetricsOverride", json!({})),
        );
    }
}

impl Drop for Emulation {
    fn drop(&mut self) {
        if let Some(timer) = self.fits.take() {
            timer.remove();
        }
    }
}

#[cfg(test)]
mod tests {
    use surf_engine::DevTools;

    use super::*;

    #[test]
    fn what_a_device_says() {
        assert!(agent(Agent::Own, "", "").is_none());
        assert!(
            agent(Agent::IPhone, "iPhone SE", "1").unwrap()["userAgent"].as_str().unwrap().contains("iPhone OS 17")
        );
        let phone = agent(Agent::Android, "Pixel 8", "158.0.1").unwrap();
        assert!(phone["userAgent"].as_str().unwrap().ends_with("Chrome/158.0.0.0 Mobile Safari/537.36"));
        assert_eq!(phone["userAgentMetadata"]["model"], "Pixel 8");
        let tablet = agent(Agent::Android, "Galaxy Tab S9", "158").unwrap();
        assert_eq!(tablet["userAgentMetadata"]["mobile"], false);
    }

    #[test]
    fn as_large_as_there_is_room() {
        assert_eq!(fitting((400, 800), (1000, 400)), 0.5);
        assert_eq!(fitting((400, 800), (4000, 4000)), 1.0);
        assert_eq!(fitting((400, 800), (0, 0)), 1.0);
    }

    #[gtk::test]
    fn changes_go_back() {
        adw::init().unwrap();
        let e = Emulation::new(Page::new(DevTools::without_page()), None, || {});
        let changed = || e.changes.borrow().keys().copied().collect::<Vec<_>>();
        assert!(changed().is_empty() && !e.is_mobile());
        e.device.set_selected(3);
        assert_eq!(changed(), ["agent", "emit", "size", "touch"]);
        assert!(e.is_mobile() && e.width.is_visible());
        assert_eq!(e.changes.borrow()["size"].0.1["width"], 393);
        e.touch.set_active(false);
        assert_eq!(changed(), ["agent", "size"]);
        e.device.set_selected(0);
        assert!(changed().is_empty() && e.fits.borrow().is_none() && !e.width.is_visible());
        e.device.set_selected(1);
        assert_eq!(changed(), ["size"]);
        e.forget();
        assert!(changed().is_empty());
    }
}
