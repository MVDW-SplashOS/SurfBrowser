//! Selecting in the Console. A label's text can be selected, but no further
//! than the label: from one message into the next the mouse selects whole
//! messages, as Ctrl+A does. Copied is what is selected, with where it comes
//! from.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

/// How far the mouse goes before it selects, next to a text.
const STARTS_AT: f64 = 6.0;

pub(crate) struct Selection {
    list: gtk::ListBox,
    scroller: gtk::ScrolledWindow,
    /// The message the mouse was pressed on.
    from: RefCell<Option<gtk::ListBoxRow>>,
    /// And where in the list.
    pressed: Cell<(f64, f64)>,
    /// The text it was pressed on.
    label: RefCell<Option<gtk::Label>>,
    /// It was pressed on a text (or a button): that has its own use for it
    /// until it leaves the message.
    on_text: Cell<bool>,
    /// Messages are being selected, and the mouse is this far down.
    at: Cell<Option<f64>>,
}

/// The labels under `top` that are shown, in order.
fn labels(top: &gtk::Widget, found: &mut Vec<gtk::Label>) {
    let mut child = top.first_child();
    while let Some(c) = child {
        if c.get_visible() {
            match c.downcast_ref::<gtk::Label>() {
                Some(label) => found.push(label.clone()),
                None => labels(&c, found),
            }
        }
        child = c.next_sibling();
    }
}

fn labels_of(row: &gtk::ListBoxRow) -> Vec<gtk::Label> {
    let mut found = Vec::new();
    labels(row.upcast_ref(), &mut found);
    found
}

/// "app.js:12 what it says", as Chrome copies it.
fn text_of(row: &gtk::ListBoxRow) -> String {
    let (source, text): (Vec<_>, Vec<_>) = labels_of(row).into_iter().partition(|l| l.has_css_class("caption"));
    let text = text.iter().map(|l| l.label().to_string()).collect::<Vec<_>>().join("\n");
    source.iter().map(|l| format!("{} ", l.label())).collect::<String>() + &text
}

impl Selection {
    /// For `list`, which scrolls in `scroller` in the panel `root`; `clear`
    /// empties it.
    pub fn new(
        root: &gtk::Box,
        list: &gtk::ListBox,
        scroller: &gtk::ScrolledWindow,
        clear: impl Fn() + 'static,
    ) -> Rc<Self> {
        list.set_selection_mode(gtk::SelectionMode::Multiple);
        let this = Rc::new(Self {
            list: list.clone(),
            scroller: scroller.clone(),
            from: RefCell::default(),
            pressed: Cell::default(),
            label: RefCell::default(),
            on_text: Cell::new(false),
            at: Cell::new(None),
        });

        // (before the labels get it)
        let drag = gtk::GestureDrag::builder().button(1).propagation_phase(gtk::PropagationPhase::Capture).build();
        let weak = Rc::downgrade(&this);
        drag.connect_drag_begin(move |g, x, y| {
            if let Some(s) = weak.upgrade() {
                s.begin(g, x, y);
            }
        });
        // (a label that selects keeps the mouse from every gesture around it,
        // but not from this)
        let mouse = gtk::EventControllerLegacy::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        let (weak, d) = (Rc::downgrade(&this), drag.downgrade());
        mouse.connect_event(move |_, event| {
            let (Some(s), Some(drag)) = (weak.upgrade(), d.upgrade()) else { return glib::Propagation::Proceed };
            match event.event_type() {
                gdk::EventType::MotionNotify if event.modifier_state().contains(gdk::ModifierType::BUTTON1_MASK) => {
                    if let Some((x, y)) = s.place_of(event) {
                        return s.moved(&drag, x, y);
                    }
                }
                gdk::EventType::MotionNotify | gdk::EventType::ButtonRelease => s.end(),
                _ => {}
            }
            glib::Propagation::Proceed
        });
        list.add_controller(mouse);
        list.add_controller(drag);

        let copied = Rc::new(RefCell::new(String::new()));
        let copy = gio::SimpleAction::new("copy", None);
        let (weak, c) = (Rc::downgrade(&this), copied.clone());
        copy.connect_activate(move |_, _| {
            if let Some(s) = weak.upgrade() {
                s.list.clipboard().set_text(&c.borrow());
            }
        });
        let all = gio::SimpleAction::new("select-all", None);
        let weak = Rc::downgrade(&this);
        all.connect_activate(move |_, _| {
            if let Some(s) = weak.upgrade() {
                s.select_all();
            }
        });
        let empty = gio::SimpleAction::new("clear", None);
        empty.connect_activate(move |_, _| clear());
        let actions = gio::SimpleActionGroup::new();
        for action in [&copy, &all, &empty] {
            actions.add_action(action);
        }
        root.insert_action_group("console", Some(&actions));

        let menu = {
            let (weak, root) = (Rc::downgrade(&this), root.downgrade());
            move |x: f64, y: f64| {
                let (Some(s), Some(root)) = (weak.upgrade(), root.upgrade()) else { return };
                let row = s.list.row_at_y(y as i32);
                // (nothing selected: the message it is on)
                let text = s.text().or_else(|| row.as_ref().map(text_of));
                copy.set_enabled(text.is_some());
                *copied.borrow_mut() = text.unwrap_or_default();
                let model = gio::Menu::new();
                model.append(Some("Copy"), Some("console.copy"));
                model.append(Some("Select All"), Some("console.select-all"));
                let more = gio::Menu::new();
                more.append(Some("Clear Console"), Some("console.clear"));
                model.append_section(None, &more);
                let at = gtk::graphene::Point::new(x as f32, y as f32);
                let Some(at) = s.list.compute_point(&root, &at) else { return };
                let popover = gtk::PopoverMenu::from_model(Some(&model));
                // (Ctrl+C is for the list afterwards)
                let row = row.or_else(|| s.shown().pop());
                popover.connect_closed(move |_| {
                    let row = row.clone();
                    glib::idle_add_local_once(move || {
                        if let Some(row) = row.filter(|r| r.is_mapped()) {
                            row.grab_focus();
                        }
                    });
                });
                crate::ui::popup_at(&popover, root.upcast_ref(), at.x().into(), at.y().into());
            }
        };
        let click = gtk::GestureClick::builder().button(3).propagation_phase(gtk::PropagationPhase::Capture).build();
        let m = menu.clone();
        click.connect_pressed(move |g, _, x, y| {
            g.set_state(gtk::EventSequenceState::Claimed);
            m(x, y);
        });
        list.add_controller(click);

        let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        let weak = Rc::downgrade(&this);
        keys.connect_key_pressed(move |_, key, _, held| {
            let Some(s) = weak.upgrade() else { return glib::Propagation::Proceed };
            let held = held & gtk::accelerator_get_default_mod_mask();
            match (key, held) {
                (gdk::Key::a, gdk::ModifierType::CONTROL_MASK) => s.select_all(),
                (gdk::Key::c, gdk::ModifierType::CONTROL_MASK) => match s.text() {
                    Some(text) => s.list.clipboard().set_text(&text),
                    None => return glib::Propagation::Proceed,
                },
                (gdk::Key::Menu, _) | (gdk::Key::F10, gdk::ModifierType::SHIFT_MASK) => {
                    let focus = s.list.root().and_then(|r| r.focus());
                    let place = focus.and_then(|f| f.compute_bounds(&s.list));
                    let (x, y) = place.map_or((0.0, 0.0), |p| (p.x() + 6.0, p.y() + p.height() / 2.0));
                    menu(x.into(), y.into());
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        list.add_controller(keys);
        this
    }

    fn rows(&self) -> impl Iterator<Item = gtk::ListBoxRow> + '_ {
        (0..).map_while(|i| self.list.row_at_index(i))
    }

    /// The messages the filter leaves.
    fn shown(&self) -> Vec<gtk::ListBoxRow> {
        self.rows().filter(|r| r.is_child_visible()).collect()
    }

    /// What is selected: a part of a message, or messages.
    pub fn text(&self) -> Option<String> {
        let part = self.shown().iter().flat_map(labels_of).find_map(|label| {
            let (from, to) = label.selection_bounds()?;
            let text = label.label();
            Some(text.chars().skip(from as usize).take((to - from) as usize).collect::<String>())
        });
        part.or_else(|| {
            let rows: Vec<String> = self.shown().iter().filter(|r| r.is_selected()).map(text_of).collect();
            (!rows.is_empty()).then(|| rows.join("\n"))
        })
    }

    fn unselect_texts(&self) {
        for label in self.rows().flat_map(|r| labels_of(&r)).filter(|l| l.selection_bounds().is_some()) {
            label.select_region(0, 0);
        }
    }

    pub fn select_all(&self) {
        self.unselect_texts();
        self.select(|_| true);
    }

    fn select(&self, which: impl Fn(i32) -> bool) {
        for row in self.rows() {
            match row.is_child_visible() && which(row.index()) {
                true => self.list.select_row(Some(&row)),
                false => self.list.unselect_row(&row),
            }
        }
    }

    fn begin(&self, g: &gtk::GestureDrag, x: f64, y: f64) {
        self.at.set(None);
        let held = g.current_event_state();
        // (those add to what is selected: the list knows how)
        if held.intersects(gdk::ModifierType::SHIFT_MASK | gdk::ModifierType::CONTROL_MASK) {
            self.from.take();
            return;
        }
        self.list.unselect_all();
        self.pressed.set((x, y));
        let on = self.list.pick(x, y, gtk::PickFlags::DEFAULT);
        *self.label.borrow_mut() = on.clone().and_downcast();
        self.on_text.set(on.is_some_and(|w| {
            w.is::<gtk::Label>()
                || w.ancestor(gtk::Button::static_type()).is_some()
                || w.ancestor(gtk::Expander::static_type()).is_some()
        }));
        *self.from.borrow_mut() = self.list.row_at_y(y as i32).or_else(|| self.shown().pop());
    }

    fn end(&self) {
        self.at.set(None);
        self.from.take();
        self.label.take();
    }

    /// Where in the list the mouse is.
    fn place_of(&self, event: &gdk::Event) -> Option<(f64, f64)> {
        let (x, y) = event.position()?;
        let native = self.list.native()?;
        let (left, top) = native.surface_transform();
        let at = gtk::graphene::Point::new((x - left) as f32, (y - top) as f32);
        let at = native.compute_point(&self.list, &at)?;
        Some((at.x().into(), at.y().into()))
    }

    /// The mouse, pressed, is at (`x`, `y`) in the list.
    fn moved(self: &Rc<Self>, drag: &gtk::GestureDrag, x: f64, y: f64) -> glib::Propagation {
        let Some(from) = self.from.borrow().clone() else { return glib::Propagation::Proceed };
        let going = self.at.get().is_some();
        if !going {
            let left = self.list.row_at_y(y as i32).as_ref() != Some(&from);
            let (from_x, from_y) = self.pressed.get();
            if !left && (self.on_text.get() || (x - from_x).hypot(y - from_y) < STARTS_AT) {
                return glib::Propagation::Proceed;
            }
            drag.set_state(gtk::EventSequenceState::Claimed);
            // (so that it lets go of the mouse)
            if let Some(label) = self.label.take().filter(|l| l.is_selectable()) {
                label.set_selectable(false);
                label.set_selectable(true);
            }
            self.unselect_texts();
            from.grab_focus();
        }
        self.at.set(Some(y - self.scroller.vadjustment().value()));
        self.reach();
        if !going {
            // past an edge the list scrolls on
            let weak = Rc::downgrade(self);
            self.scroller.add_tick_callback(move |scroller, _| {
                let Some((s, at)) = weak.upgrade().and_then(|s| Some((s.clone(), s.at.get()?))) else {
                    return glib::ControlFlow::Break;
                };
                let past = at.min(0.0) + (at - f64::from(scroller.height())).max(0.0);
                if past != 0.0 {
                    let adj = scroller.vadjustment();
                    adj.set_value(adj.value() + past.clamp(-24.0, 24.0));
                    s.reach();
                }
                glib::ControlFlow::Continue
            });
        }
        glib::Propagation::Stop
    }

    /// Selects from the message it began at to the one the mouse is on.
    fn reach(&self) {
        let (Some(from), Some(at)) = (self.from.borrow().clone(), self.at.get()) else { return };
        let y = at + self.scroller.vadjustment().value();
        let shown = self.shown();
        let past = if y < 0.0 { shown.first() } else { shown.last() };
        let Some(to) = self.list.row_at_y(y as i32).or_else(|| past.cloned()) else { return };
        // (one that is gone by now was the oldest)
        let (a, b) = (from.index().max(0), to.index());
        self.select(|i| (a.min(b)..=a.max(b)).contains(&i));
    }
}
