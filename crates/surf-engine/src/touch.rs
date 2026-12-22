//! Fingers on the screen and gestures on the touchpad.
//!
//! Touches go to the page as they are: Chromium makes its own taps,
//! scrolling, flings and pinches of them. From a touchpad GTK gives scrolling
//! and pinches; Chromium gets the pinch as a gesture (it asks the page first,
//! with a ctrl+wheel event, as every browser does) and a fling for the speed
//! the fingers left with.
//!
//! Scrolling on sideways where the page has no more to scroll goes back or
//! forward. SplashOS's CEF says when a page is at its edge ("overscroll");
//! from there on the fingers move the arrow the UI shows
//! ([`set_swipe_handler`]), and letting go far enough takes the step.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use cef::*;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib};
use serde_json::Value;

use crate::keys;
use crate::webview::{WebView, view_by_browser_id};

/// How far a swipe goes, in pixels, before letting go takes the step.
const SWIPE: f64 = 160.0;

/// A swipe over the page: `Some((back, progress))`, 1.0 or more when letting
/// go goes there; None at its end.
pub type Swipe = Option<(bool, f64)>;

type SwipeHandler = Box<dyn Fn(&WebView, Swipe)>;

thread_local! {
    static SWIPES: RefCell<Option<SwipeHandler>> = const { RefCell::new(None) };
}

/// Who shows how far a swipe is.
pub fn set_swipe_handler(f: impl Fn(&WebView, Swipe) + 'static) {
    SWIPES.with_borrow_mut(|h| *h = Some(Box::new(f)));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Begin,
    Update,
    End,
    Cancel,
}

/// The fingers of a view.
#[derive(Default)]
pub struct Fingers {
    /// Chromium wants small numbers for them.
    ids: RefCell<HashMap<gdk::EventSequence, i32>>,
    /// Where the only finger is: more than one never swipes.
    single: Cell<Option<f64>>,
    /// A gesture that can become a swipe: how far since the page's edge.
    scrolling: Cell<bool>,
    swipe: Cell<Option<(bool, f64)>>,
    /// What the last pinch update was, of the whole pinch.
    pinch: Cell<f64>,
}

/// The lowest number none of `used` has.
fn free_id(used: impl Iterator<Item = i32> + Clone) -> i32 {
    (0..).find(|n| !used.clone().any(|u| u == *n)).unwrap_or(0)
}

/// How far a swipe towards `back` is, after `dx` pixels of scrolling (to the
/// right: positive) since the edge.
fn progress(back: bool, dx: f64) -> f64 {
    ((if back { -dx } else { dx }) / SWIPE).max(0.0)
}

/// "overscroll": the page was scrolled past its left or right edge.
pub(crate) fn on_message(message: &Value) {
    let (Some(id), Some(x)) = (message["browser"].as_i64(), message["x"].as_f64()) else { return };
    glib::idle_add_local_once(move || {
        if let Some(view) = view_by_browser_id(id as i32) {
            view.at_edge(x < 0.0);
        }
    });
}

impl WebView {
    fn fingers(&self) -> &Fingers {
        &self.imp().fingers
    }

    pub(crate) fn connect_touch(&self) {
        // before GTK's own gestures: they would make clicks of touches
        let events = gtk::EventControllerLegacy::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        events.connect_event(glib::clone!(
            #[weak(rename_to = view)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, event| if view.touch_event(event) { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        ));
        self.add_controller(events);
    }

    /// An event's place in this view.
    fn event_place(&self, event: &gdk::Event) -> Option<(f64, f64)> {
        let (x, y) = event.position()?;
        let native = self.native()?;
        let (sx, sy) = native.surface_transform();
        let at = gtk::graphene::Point::new((x - sx) as f32, (y - sy) as f32);
        let at = native.compute_point(self, &at)?;
        Some((at.x() as f64, at.y() as f64))
    }

    fn touch_event(&self, event: &gdk::Event) -> bool {
        use gdk::EventType as T;
        let phase = match event.event_type() {
            T::TouchBegin => Phase::Begin,
            T::TouchUpdate => Phase::Update,
            T::TouchEnd => Phase::End,
            T::TouchCancel => Phase::Cancel,
            T::TouchpadPinch => return self.pinch_event(event),
            _ => return false,
        };
        let Some((x, y)) = self.event_place(event) else { return false };
        let sequence = event.event_sequence();
        let id = {
            let mut ids = self.fingers().ids.borrow_mut();
            match (ids.get(&sequence).copied(), phase) {
                (Some(id), Phase::Begin | Phase::Update) => id,
                (Some(id), _) => {
                    ids.remove(&sequence);
                    id
                }
                (None, Phase::Begin) => {
                    let id = free_id(ids.values().copied());
                    ids.insert(sequence, id);
                    id
                }
                // began somewhere else
                (None, _) => return false,
            }
        };
        if phase == Phase::Begin {
            self.grab_focus();
        }
        self.touch(id, phase, x, y, event.modifier_state());
        true
    }

    /// A finger on the page, at widget coordinates.
    #[doc(hidden)]
    pub fn touch(&self, id: i32, phase: Phase, x: f64, y: f64, state: gdk::ModifierType) {
        let Some(host) = self.host() else { return };
        if phase == Phase::End {
            self.end_quiet();
        }
        let type_ = match phase {
            Phase::Begin => TouchEventType::PRESSED,
            Phase::Update => TouchEventType::MOVED,
            Phase::End => TouchEventType::RELEASED,
            Phase::Cancel => TouchEventType::CANCELLED,
        };
        host.send_touch_event(Some(&TouchEvent {
            id,
            x: x as f32,
            y: y as f32,
            radius_x: 4.0,
            radius_y: 4.0,
            rotation_angle: 0.0,
            pressure: if matches!(phase, Phase::Begin | Phase::Update) { 1.0 } else { 0.0 },
            type_,
            modifiers: keys::modifiers(state),
            pointer_type: PointerType::TOUCH,
        }));
        let fingers = self.fingers();
        match phase {
            Phase::Begin if id == 0 && fingers.single.get().is_none() => {
                fingers.single.set(Some(x));
                self.scroll_begins();
            }
            Phase::Begin => {
                fingers.single.set(None);
                self.scroll_ends(false);
            }
            Phase::Update => {
                if let Some(old) = fingers.single.get() {
                    fingers.single.set(Some(x));
                    // the page follows the finger: to the left of it is back
                    self.scrolled(old - x);
                }
            }
            Phase::End | Phase::Cancel => {
                if fingers.single.take().is_some() {
                    self.scroll_ends(phase == Phase::End);
                }
            }
        }
    }

    fn pinch_event(&self, event: &gdk::Event) -> bool {
        use gdk::TouchpadGesturePhase as G;
        let Some(pinch) = event.downcast_ref::<gdk::TouchpadEvent>() else { return false };
        let phase = match pinch.gesture_phase() {
            G::Begin => Phase::Begin,
            G::Update => Phase::Update,
            G::End => Phase::End,
            _ => Phase::Cancel,
        };
        let Some((x, y)) = self.event_place(event) else { return false };
        self.pinch(phase, pinch.pinch_scale(), x, y, event.modifier_state());
        true
    }

    /// A pinch on the touchpad: `scale` since it began.
    #[doc(hidden)]
    pub fn pinch(&self, phase: Phase, scale: f64, x: f64, y: f64, state: gdk::ModifierType) {
        let last = &self.fingers().pinch;
        let (kind, step) = match phase {
            Phase::Begin => {
                last.set(1.0);
                (GestureInputEventType::PINCH_BEGIN, 1.0)
            }
            Phase::Update => {
                let step = if scale > 0.0 && last.get() > 0.0 { scale / last.get() } else { 1.0 };
                last.set(scale);
                (GestureInputEventType::PINCH_UPDATE, step)
            }
            _ => (GestureInputEventType::PINCH_END, 1.0),
        };
        self.gesture(kind, x, y, state, |e| {
            e.scale = step as f32;
            // the page may want it for itself (maps, drawings)
            e.needs_wheel_event = 1;
        });
    }

    /// The page goes on scrolling at this speed (pixels a second), slower
    /// and slower. (GTK's own idea of that would send the page wheel events
    /// it cannot tell from the user's.)
    pub(crate) fn fling(&self, vx: f64, vy: f64, state: gdk::ModifierType) {
        if vx.abs().max(vy.abs()) < 50.0 {
            return;
        }
        let (x, y) = self.imp().pointer.get();
        self.gesture(GestureInputEventType::FLING_START, x, y, state, |e| {
            e.velocity_x = -vx as f32;
            e.velocity_y = -vy as f32;
        });
    }

    fn gesture(
        &self,
        type_: GestureInputEventType,
        x: f64,
        y: f64,
        state: gdk::ModifierType,
        set: impl FnOnce(&mut GestureInputEvent),
    ) {
        let Some(host) = self.host() else { return };
        let mut event = GestureInputEvent {
            type_,
            modifiers: keys::modifiers(state),
            x: x as f32,
            y: y as f32,
            screen_x: x as f32,
            screen_y: y as f32,
            source_device: GestureDevice::TOUCHPAD,
            ..Default::default()
        };
        set(&mut event);
        host.send_gesture_event(Some(&event));
    }

    // ---- back and forward ----

    /// Fingers begin to scroll (on a touchpad or the screen).
    #[doc(hidden)]
    pub fn scroll_begins(&self) {
        self.fingers().scrolling.set(true);
        self.fingers().swipe.set(None);
    }

    /// `dx` pixels on, to the right.
    #[doc(hidden)]
    pub fn scrolled(&self, dx: f64) {
        let Some((back, sum)) = self.fingers().swipe.get() else { return };
        // (not further back than where it began)
        let sum = if back { (sum + dx).min(0.0) } else { (sum + dx).max(0.0) };
        self.fingers().swipe.set(Some((back, sum)));
        self.show_swipe(Some((back, progress(back, sum))));
    }

    /// The fingers left; `take`: a swipe that is far enough goes there.
    #[doc(hidden)]
    pub fn scroll_ends(&self, take: bool) {
        self.fingers().scrolling.set(false);
        let Some((back, sum)) = self.fingers().swipe.take() else { return };
        self.show_swipe(None);
        if take && progress(back, sum) >= 1.0 {
            if back { self.go_back() } else { self.go_forward() }
        }
    }

    fn at_edge(&self, back: bool) {
        let fingers = self.fingers();
        // (a mouse wheel has no fingers to let go)
        if !fingers.scrolling.get() || fingers.swipe.get().is_some() {
            return;
        }
        if if back { self.can_go_back() } else { self.can_go_forward() } {
            fingers.swipe.set(Some((back, 0.0)));
        }
    }

    fn show_swipe(&self, swipe: Swipe) {
        SWIPES.with_borrow(|h| {
            if let Some(h) = h {
                h(self, swipe);
            }
        });
    }
}

/// The end-to-end tests' fingers: no virtual display has a touchscreen or a
/// touchpad. {"browser", "kind": "touch" | "pinch" | "scroll" | "fling",
/// "phase", "id", "x", "y", "scale", "dx"}
#[cfg(debug_assertions)]
pub(crate) fn test_input(m: &Value) {
    let Some(view) = m["browser"].as_i64().and_then(|id| view_by_browser_id(id as i32)) else { return };
    let n = |k: &str| m[k].as_f64().unwrap_or_default();
    let phase = match m["phase"].as_str() {
        Some("begin") => Phase::Begin,
        Some("end") => Phase::End,
        Some("cancel") => Phase::Cancel,
        _ => Phase::Update,
    };
    let none = gdk::ModifierType::empty();
    match m["kind"].as_str() {
        Some("touch") => view.touch(n("id") as i32, phase, n("x"), n("y"), none),
        Some("pinch") => view.pinch(phase, n("scale"), n("x"), n("y"), none),
        Some("fling") => view.fling(n("dx"), n("dy"), none),
        _ => match phase {
            Phase::Begin => view.scroll_begins(),
            Phase::Update => {
                if let Some(host) = view.host() {
                    let at = MouseEvent { x: n("x") as i32, y: n("y") as i32, modifiers: 0 };
                    host.send_mouse_wheel_event(Some(&at), -n("dx") as i32, -n("dy") as i32);
                }
                view.scrolled(n("dx"));
            }
            _ => view.scroll_ends(phase == Phase::End),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swipes() {
        assert_eq!(progress(true, -SWIPE), 1.0);
        assert_eq!(progress(true, 50.0), 0.0);
        assert_eq!(progress(false, SWIPE / 2.0), 0.5);
        assert_eq!(free_id([0, 2].into_iter()), 1);
        assert_eq!(free_id([].into_iter()), 0);
    }
}
