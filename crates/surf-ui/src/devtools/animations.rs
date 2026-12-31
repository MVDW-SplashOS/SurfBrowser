//! The Animations panel: what moves in the page (animations and transitions),
//! as it starts. All of it can go slower, and one can be stopped anywhere,
//! played again and timed anew.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use serde_json::{Value, json};
use surf_engine::DevTools;

use super::page::{Frame, Page};

/// Animations listed: the newest.
const MAX_SHOWN: usize = 200;
const SPEEDS: [(&str, f64); 6] = [
    ("As Fast as It Is", 1.0),
    ("Half as Fast", 0.5),
    ("A Quarter", 0.25),
    ("A Tenth", 0.1),
    ("A Hundredth", 0.01),
    ("Standing Still", 0.0),
];

struct Animation {
    session: Rc<DevTools>,
    id: String,
    kind: &'static str,
    name: String,
    delay: f64,
    duration: f64,
    /// None: for ever.
    iterations: Option<f64>,
    easing: String,
    /// The element, by what the page calls it for good.
    element: Option<i64>,
    /// Where each step of it is, and how it goes on.
    steps: Vec<String>,
}

impl Animation {
    fn new(session: Rc<DevTools>, a: &Value) -> Self {
        let source = &a["source"];
        let text = |v: &Value| v.as_str().unwrap_or("").to_string();
        let kind = match a["type"].as_str().unwrap_or("") {
            "CSSTransition" => "Transition",
            "CSSAnimation" => "Animation",
            _ => "Script",
        };
        let steps = source["keyframesRule"]["keyframes"].as_array().into_iter().flatten();
        Self {
            session,
            id: text(&a["id"]),
            kind,
            name: text(&a["name"]),
            delay: source["delay"].as_f64().unwrap_or(0.0),
            duration: source["duration"].as_f64().unwrap_or(0.0),
            iterations: source["iterations"].as_f64(),
            easing: text(&source["easing"]),
            element: source["backendNodeId"].as_i64(),
            steps: steps.map(|s| format!("{}  {}", text(&s["offset"]), text(&s["easing"]))).collect(),
        }
    }

    fn title(&self) -> String {
        let name = if self.name.is_empty() { "without a name" } else { &self.name };
        format!("{} {name}", self.kind)
    }

    fn timing(&self) -> String {
        let mut text = format!("{:.0} ms", self.duration);
        if self.delay != 0.0 {
            text.push_str(&format!(" after {:.0} ms", self.delay));
        }
        match self.iterations {
            None => text.push_str(", for ever"),
            Some(n) if n != 1.0 => text.push_str(&format!(", {n} times")),
            _ => {}
        }
        if !self.easing.is_empty() {
            text.push_str(&format!(", {}", self.easing));
        }
        text
    }

    /// One round of it.
    fn length(&self) -> f64 {
        (self.delay.max(0.0) + self.duration).max(1.0)
    }
}

type Reveal = Rc<dyn Fn(&Rc<DevTools>, i64)>;

pub(crate) struct Animations {
    pub root: gtk::Box,
    page: Rc<Page>,
    speed: gtk::DropDown,
    list: gtk::ListBox,
    details: gtk::Box,
    shown: RefCell<Vec<Rc<Animation>>>,
    chosen: RefCell<Option<Rc<Animation>>>,
    enabled: Cell<bool>,
    /// Shows an element in Elements.
    pub reveal: RefCell<Option<Reveal>>,
}

impl Animations {
    pub fn new(page: Rc<Page>) -> Rc<Self> {
        let speed = gtk::DropDown::from_strings(&SPEEDS.map(|s| s.0));
        super::name(&speed, "How Fast Everything Moves");
        speed.set_hexpand(true);
        let clear = crate::ui::icon_button("user-trash-symbolic", "Clear Animations");
        clear.add_css_class("flat");
        let bar = gtk::Box::builder().spacing(6).margin_start(6).margin_end(6).margin_top(6).margin_bottom(6).build();
        bar.append(&speed);
        bar.append(&clear);
        let list = gtk::ListBox::new();
        let none = gtk::Label::builder()
            .label("What moves in the page shows here when it starts.\nReload the page to see what starts with it.")
            .wrap(true)
            .justify(gtk::Justification::Center)
            .margin_top(24)
            .margin_start(12)
            .margin_end(12)
            .css_classes(["dim-label"])
            .build();
        list.set_placeholder(Some(&none));
        let details = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).visible(false).build();
        details.set_margin_start(12);
        details.set_margin_end(12);
        details.set_margin_top(6);
        details.set_margin_bottom(12);
        let scroller = |child: &gtk::Widget| {
            gtk::ScrolledWindow::builder().child(child).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build()
        };
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        root.append(&bar);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&super::split(&scroller(list.upcast_ref()), &scroller(details.upcast_ref()), 50));
        let animations = Rc::new(Self {
            root,
            page,
            speed,
            list,
            details,
            shown: RefCell::default(),
            chosen: RefCell::default(),
            enabled: Cell::new(false),
            reveal: RefCell::default(),
        });
        let weak = Rc::downgrade(&animations);
        animations.root.connect_map(move |_| {
            if let Some(a) = weak.upgrade().filter(|a| !a.enabled.replace(true)) {
                a.page.send_documents("Animation.enable", json!({}));
            }
        });
        let weak = Rc::downgrade(&animations);
        animations.speed.connect_selected_notify(move |_| {
            if let Some(a) = weak.upgrade() {
                a.page.documents().iter().for_each(|s| a.set_speed(s));
            }
        });
        let weak = Rc::downgrade(&animations);
        clear.connect_clicked(move |_| {
            if let Some(a) = weak.upgrade() {
                a.clear();
            }
        });
        let weak = Rc::downgrade(&animations);
        animations.list.connect_row_selected(move |_, row| {
            if let (Some(a), Some(row)) = (weak.upgrade(), row) {
                let chosen = a.shown.borrow().get(row.index() as usize).cloned();
                a.show(chosen);
            }
        });
        animations
    }

    fn set_speed(&self, session: &DevTools) {
        let rate = SPEEDS[(self.speed.selected() as usize).min(SPEEDS.len() - 1)].1;
        session.send("Animation.setPlaybackRate", json!({ "playbackRate": rate }));
    }

    pub fn attached(&self, frame: &Frame) {
        if self.enabled.get() && !frame.worker {
            frame.session.send("Animation.enable", json!({}));
            self.set_speed(&frame.session);
        }
    }

    /// Everything moves as it did.
    pub fn forget(&self) {
        if self.enabled.get() {
            self.page.send_documents("Animation.setPlaybackRate", json!({ "playbackRate": 1 }));
        }
    }

    /// Another page has others.
    pub fn clear(&self) {
        super::empty(&self.list);
        self.shown.borrow_mut().clear();
        self.show(None);
    }

    pub fn on_event(self: &Rc<Self>, from: &Rc<DevTools>, method: &str, p: &Value) {
        if method != "Animation.animationStarted" {
            return;
        }
        let animation = Rc::new(Animation::new(from.clone(), &p["animation"]));
        // (one that is played again is there already)
        let same = |a: &Rc<Animation>| a.id == animation.id && a.session.id() == from.id();
        if self.shown.borrow().iter().any(same) {
            return;
        }
        let row = gtk::Box::builder().orientation(gtk::Orientation::Vertical).margin_start(12).margin_end(12).build();
        row.set_margin_top(4);
        row.set_margin_bottom(4);
        row.append(&super::code::line(&animation.title()));
        let timing = super::code::line(&animation.timing());
        timing.set_css_classes(&["caption", "dim-label"]);
        row.append(&timing);
        self.list.append(&gtk::ListBoxRow::builder().child(&row).build());
        self.shown.borrow_mut().push(animation);
        if self.shown.borrow().len() > MAX_SHOWN {
            self.shown.borrow_mut().remove(0);
            if let Some(row) = self.list.row_at_index(0) {
                self.list.remove(&row);
            }
        }
    }

    fn show(&self, chosen: Option<Rc<Animation>>) {
        while let Some(c) = self.details.first_child() {
            self.details.remove(&c);
        }
        self.details.set_visible(chosen.is_some());
        *self.chosen.borrow_mut() = chosen.clone();
        let Some(a) = chosen else { return };
        let title = super::code::line(&a.title());
        title.add_css_class("heading");
        self.details.append(&title);

        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, a.length(), a.length() / 100.0);
        scale.set_draw_value(true);
        scale.set_format_value_func(|_, ms| format!("{ms:.0} ms"));
        scale.update_property(&[gtk::accessible::Property::Label("Moment")]);
        let ids = json!([a.id]);
        let (session, at) = (a.session.clone(), ids.clone());
        scale.connect_value_changed(move |s| {
            session.send("Animation.setPaused", json!({ "animations": at, "paused": true }));
            session.send("Animation.seekAnimations", json!({ "animations": at, "currentTime": s.value() }));
        });
        self.details.append(&scale);

        let replay = gtk::Button::with_label("Play Again");
        let session = a.session.clone();
        replay.connect_clicked(move |_| {
            session.send("Animation.seekAnimations", json!({ "animations": ids, "currentTime": 0 }));
            session.send("Animation.setPaused", json!({ "animations": ids, "paused": false }));
        });
        let buttons = gtk::Box::builder().spacing(6).build();
        buttons.append(&replay);
        if let (Some(element), Some(reveal)) = (a.element, self.reveal.borrow().clone()) {
            let show = gtk::Button::with_label("Show Element");
            let session = a.session.clone();
            show.connect_clicked(move |_| reveal(&session, element));
            buttons.append(&show);
        }
        self.details.append(&super::row(&buttons));

        let rows = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        let number = |title: &str, value: f64, least: f64| {
            let row = adw::SpinRow::with_range(least, 600_000.0, 10.0);
            row.set_title(title);
            row.set_subtitle("ms");
            row.set_value(value);
            row
        };
        let (duration, delay) = (number("Duration", a.duration, 0.0), number("Delay", a.delay, -600_000.0));
        rows.append(&duration);
        rows.append(&delay);
        for row in [&duration, &delay] {
            let (session, id) = (a.session.clone(), a.id.clone());
            let (duration, delay) = (duration.downgrade(), delay.downgrade());
            row.connect_value_notify(move |_| {
                if let (Some(duration), Some(delay)) = (duration.upgrade(), delay.upgrade()) {
                    let params = json!({ "animationId": id, "duration": duration.value(), "delay": delay.value() });
                    session.send("Animation.setTiming", params);
                }
            });
        }
        self.details.append(&rows);
        for step in &a.steps {
            self.details.append(&super::code::line(step));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started(id: &str) -> Value {
        json!({"animation": {"id": id, "name": "fade", "type": "CSSAnimation", "source": {
            "delay": 100, "duration": 300, "iterations": 3, "easing": "ease", "backendNodeId": 5,
            "keyframesRule": {"keyframes": [{"offset": "0%", "easing": "linear"}]}}}})
    }

    #[gtk::test]
    fn what_moves() {
        adw::init().unwrap();
        let a = Animations::new(Page::new(DevTools::without_page()));
        let session = a.page.session.clone();
        a.on_event(&session, "Animation.animationStarted", &started("1"));
        a.on_event(&session, "Animation.animationStarted", &started("1"));
        let shown = crate::test_widgets::texts(&a.list);
        // (and what is said when there are none)
        assert_eq!(shown[..2], ["Animation fade", "300 ms after 100 ms, 3 times, ease"]);
        assert!(a.list.row_at_index(1).is_none());
        a.list.select_row(a.list.row_at_index(0).as_ref());
        assert!(crate::test_widgets::has(&a.details, "0%  linear"));
        for n in 2..MAX_SHOWN + 5 {
            a.on_event(&session, "Animation.animationStarted", &started(&n.to_string()));
        }
        assert_eq!(a.shown.borrow().len(), MAX_SHOWN);
        a.clear();
        assert!(a.list.row_at_index(0).is_none() && !a.details.is_visible());
        let endless = Animation::new(session, &json!({"type": "WebAnimation", "source": {"duration": 10}}));
        assert_eq!((endless.title(), endless.timing()), ("Script without a name".into(), "10 ms, for ever".into()));
    }
}
