//! A recording drawn over time: pictures of the page, its requests, and what
//! its threads did, one call within another. Ctrl and the wheel (or + and −)
//! zoom, dragging moves along; a click chooses a call.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, pango};

use super::network;
use super::trace::{Kind, LONG, Timeline};

const ROW: f32 = 18.0;
const RULER: f32 = 20.0;
const PICTURES: f32 = 56.0;
const REQUEST: f32 = 12.0;
/// Rows of requests at most: more are drawn in the last.
const REQUEST_ROWS: usize = 8;
/// The least time that fills the width, in milliseconds.
const CLOSEST: f64 = 0.2;

type OnChoose = Box<dyn Fn(Option<(usize, usize)>)>;

pub(super) fn colour(kind: Kind) -> gdk::RGBA {
    let (r, g, b) = match kind {
        Kind::Script => (0.95, 0.75, 0.3),
        Kind::Layout => (0.68, 0.55, 0.92),
        Kind::Paint => (0.45, 0.78, 0.5),
        Kind::Load => (0.45, 0.68, 0.95),
        Kind::Other => (0.7, 0.7, 0.72),
    };
    gdk::RGBA::new(r, g, b, 1.0)
}

/// Steps of 1, 2 or 5 that leave room for a label.
fn step(span: f64, width: f64) -> f64 {
    let least = span / (width / 70.0).max(1.0);
    let ten = 10f64.powf(least.max(1e-6).log10().floor());
    [1.0, 2.0, 5.0, 10.0].into_iter().map(|n| n * ten).find(|s| *s >= least).unwrap_or(least)
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Graph {
        pub(in super::super) line: RefCell<Option<Rc<Timeline>>>,
        pub pictures: RefCell<Vec<(f64, gdk::Texture)>>,
        /// The row of each request.
        pub request_rows: RefCell<Vec<usize>>,
        /// What is seen: from when, and how much.
        pub from: Cell<f64>,
        pub span: Cell<f64>,
        pub chosen: Cell<Option<(usize, usize)>>,
        pub on_choose: RefCell<Option<OnChoose>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Graph {
        const NAME: &'static str = "SurfTimeline";
        type Type = super::Graph;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Graph {}

    impl Graph {
        fn rows_of_requests(&self) -> usize {
            self.request_rows.borrow().iter().max().map_or(0, |m| m + 1)
        }

        /// Where the first track begins.
        pub fn top(&self) -> f32 {
            let pictures = if self.pictures.borrow().is_empty() { 0.0 } else { PICTURES };
            RULER + pictures + self.rows_of_requests() as f32 * REQUEST + ROW
        }

        pub fn x(&self, ms: f64) -> f32 {
            ((ms - self.from.get()) / self.span.get().max(CLOSEST) * self.obj().width() as f64) as f32
        }

        fn text(&self, snapshot: &gtk::Snapshot, text: &str, (x, y, width): (f32, f32, f32), colour: &gdk::RGBA) {
            let layout = self.obj().create_pango_layout(Some(text));
            layout.set_width((width.max(1.0) * pango::SCALE as f32) as i32);
            layout.set_ellipsize(pango::EllipsizeMode::End);
            layout.set_single_paragraph_mode(true);
            snapshot.save();
            snapshot.translate(&graphene::Point::new(x, y));
            snapshot.append_layout(&layout, colour);
            snapshot.restore();
        }
    }

    impl WidgetImpl for Graph {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            if orientation == gtk::Orientation::Horizontal {
                return (100, 300, -1, -1);
            }
            let line = self.line.borrow();
            let deepest = |t: &super::super::trace::Track| t.calls.iter().map(|c| c.depth + 1).max().unwrap_or(0);
            let rows: usize = line.iter().flat_map(|l| &l.tracks).map(|t| deepest(t) + 1).sum();
            let height = (self.top() + rows as f32 * ROW + 8.0) as i32;
            (height, height, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let line = self.line.borrow();
            let Some(line) = &*line else { return };
            let widget = self.obj();
            let (width, height) = (widget.width() as f32, widget.height() as f32);
            let text = widget.color();
            let faint = |alpha: f32| gdk::RGBA::new(text.red(), text.green(), text.blue(), alpha);
            let dark = gdk::RGBA::new(0.1, 0.1, 0.1, 1.0);
            let (from, span) = (self.from.get(), self.span.get().max(CLOSEST));
            let to = from + span;
            snapshot.push_clip(&graphene::Rect::new(0.0, 0.0, width, height));

            // the time, with lines all the way down
            let step = step(span, width as f64);
            let mut at = (from / step).ceil() * step;
            while at <= to {
                let x = self.x(at);
                snapshot.append_color(&faint(0.1), &graphene::Rect::new(x, 0.0, 1.0, height));
                let label = if step < 1.0 { format!("{at:.1} ms") } else { format!("{at:.0} ms") };
                self.text(snapshot, &label, (x + 3.0, 2.0, 70.0), &faint(0.6));
                at += step;
            }
            let mut y = RULER;
            let pictures = self.pictures.borrow();
            if !pictures.is_empty() {
                // the one that was there then, beside each other
                let (_, first) = &pictures[0];
                let wide = (PICTURES - 4.0) * first.width() as f32 / first.height().max(1) as f32;
                let mut x = 0.0;
                while x < width {
                    let when = from + (x / width) as f64 * span;
                    let there = pictures.partition_point(|(ms, _)| *ms <= when);
                    if let Some((_, picture)) = there.checked_sub(1).and_then(|i| pictures.get(i)) {
                        snapshot.append_texture(picture, &graphene::Rect::new(x, y, wide - 2.0, PICTURES - 4.0));
                    }
                    x += wide.max(20.0);
                }
                y += PICTURES;
            }
            for (request, row) in line.requests.iter().zip(&*self.request_rows.borrow()) {
                let (x, end) = (self.x(request.start), self.x(request.end));
                if end < 0.0 || x > width {
                    continue;
                }
                let (x, y) = (x.max(0.0), y + *row as f32 * REQUEST);
                let area = graphene::Rect::new(x, y, (end.min(width) - x).max(2.0), REQUEST - 2.0);
                snapshot.append_color(&colour(Kind::Load).with_alpha(0.55), &area);
                if area.width() > 40.0 {
                    self.text(snapshot, &network::name_of(&request.url), (x + 3.0, y - 3.0, area.width() - 6.0), &text);
                }
            }
            y += self.rows_of_requests() as f32 * REQUEST;
            // the moments, their names where there is room
            let mut free = 0.0;
            for (ms, name) in &line.marks {
                let x = self.x(*ms);
                if !(-1.0..=width).contains(&x) {
                    continue;
                }
                snapshot.append_color(&faint(0.4), &graphene::Rect::new(x, RULER, 1.0, height));
                if x >= free {
                    self.text(snapshot, name, (x + 3.0, y, 130.0), &text);
                    free = x + 110.0;
                }
            }
            y += ROW;
            let chosen = self.chosen.get();
            for (t, track) in line.tracks.iter().enumerate() {
                self.text(snapshot, &track.name, (4.0, y, width), &faint(0.7));
                y += ROW;
                let mut drawn: Vec<f32> = Vec::new();
                for (c, call) in track.calls.iter().enumerate() {
                    if drawn.len() <= call.depth {
                        drawn.resize(call.depth + 1, f32::MIN);
                    }
                    if call.start > to || call.start + call.length < from {
                        continue;
                    }
                    let (x, end) = (self.x(call.start).max(0.0), self.x(call.start + call.length).min(width));
                    // (one no wider than what is there already)
                    let here = chosen == Some((t, c));
                    if end <= drawn[call.depth] + 0.4 && !here {
                        continue;
                    }
                    let top = y + call.depth as f32 * ROW;
                    let area = graphene::Rect::new(x, top, (end - x - 0.5).max(0.7), ROW - 1.0);
                    drawn[call.depth] = x + area.width();
                    snapshot.append_color(&colour(call.kind), &area);
                    if call.depth == 0 && call.length >= LONG {
                        // the part that is too long
                        let x = self.x(call.start + LONG).max(0.0);
                        let area = graphene::Rect::new(x, top, (end - x).max(0.0), 3.0);
                        snapshot.append_color(&gdk::RGBA::new(0.9, 0.2, 0.2, 1.0), &area);
                    }
                    if here {
                        let border = gsk_rounded(&area);
                        snapshot.append_border(&border, &[2.0; 4], &[text; 4]);
                    }
                    if area.width() > 26.0 {
                        self.text(snapshot, &call.name, (x + 3.0, top, area.width() - 6.0), &dark);
                    }
                }
                y += drawn.len() as f32 * ROW;
            }
            snapshot.pop();
        }
    }

    fn gsk_rounded(area: &graphene::Rect) -> gtk::gsk::RoundedRect {
        gtk::gsk::RoundedRect::from_rect(*area, 0.0)
    }
}

glib::wrapper! {
    pub struct Graph(ObjectSubclass<imp::Graph>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// Requests in as few rows as keep them apart.
fn packed(line: &Timeline) -> Vec<usize> {
    let mut ends: Vec<f64> = Vec::new();
    let row = |r: &super::trace::Request| match ends.iter().position(|end| *end <= r.start) {
        Some(row) => {
            ends[row] = r.end;
            row
        }
        None if ends.len() < REQUEST_ROWS => {
            ends.push(r.end);
            ends.len() - 1
        }
        None => REQUEST_ROWS - 1,
    };
    line.requests.iter().map(row).collect()
}

impl Graph {
    pub fn new(on_choose: impl Fn(Option<(usize, usize)>) + 'static) -> Self {
        let graph: Self = glib::Object::builder()
            .property("css-classes", ["caption", "devtools-timeline"].as_slice())
            .property("focusable", true)
            .property("tooltip-text", "Ctrl and the wheel zoom, dragging moves along")
            .build();
        graph.update_property(&[gtk::accessible::Property::Label("Timeline")]);
        *graph.imp().on_choose.borrow_mut() = Some(Box::new(on_choose));

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        let motion = gtk::EventControllerMotion::new();
        let pointer = Rc::new(Cell::new(0.5));
        let p = pointer.clone();
        motion.connect_motion(move |m, x, _| {
            p.set(m.widget().map_or(0.5, |w| x / w.width().max(1) as f64));
        });
        graph.add_controller(motion);
        scroll.connect_scroll(move |s, dx, dy| {
            let Some(graph) = s.widget().and_downcast::<Graph>() else { return glib::Propagation::Proceed };
            let state = s.current_event_state();
            if state.contains(gdk::ModifierType::CONTROL_MASK) {
                graph.zoom(1.2f64.powf(dy), pointer.get());
            } else if dx != 0.0 || state.contains(gdk::ModifierType::SHIFT_MASK) {
                graph.go(if dx != 0.0 { dx } else { dy } * 0.1);
            } else {
                return glib::Propagation::Proceed;
            }
            glib::Propagation::Stop
        });
        graph.add_controller(scroll);

        let drag = gtk::GestureDrag::new();
        let before = Rc::new(Cell::new(0.0));
        let b = before.clone();
        drag.connect_drag_begin(move |d, _, _| {
            if let Some(graph) = d.widget().and_downcast::<Graph>() {
                graph.grab_focus();
                b.set(graph.imp().from.get());
            }
        });
        drag.connect_drag_update(move |d, dx, _| {
            if let Some(graph) = d.widget().and_downcast::<Graph>().filter(|_| dx.abs() > 4.0) {
                let span = graph.imp().span.get();
                graph.look_at(before.get() - dx / graph.width().max(1) as f64 * span, span);
            }
        });
        drag.connect_drag_end(|d, dx, dy| {
            if let (Some(graph), Some((x, y))) = (d.widget().and_downcast::<Graph>(), d.start_point())
                && dx.abs() <= 4.0
                && dy.abs() <= 4.0
            {
                graph.choose(graph.call_at(x, y));
            }
        });
        graph.add_controller(drag);

        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(|k, key, _, _| {
            let Some(graph) = k.widget().and_downcast::<Graph>() else { return glib::Propagation::Proceed };
            match key {
                gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add | gdk::Key::w => graph.zoom(0.7, 0.5),
                gdk::Key::minus | gdk::Key::KP_Subtract | gdk::Key::s => graph.zoom(1.0 / 0.7, 0.5),
                gdk::Key::a => graph.go(-0.1),
                gdk::Key::d => graph.go(0.1),
                gdk::Key::Left => graph.step(false),
                gdk::Key::Right => graph.step(true),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        graph.add_controller(keys);
        graph
    }

    pub(super) fn set_line(&self, line: Rc<Timeline>) {
        let imp = self.imp();
        // (some are enough: one for each part of the width)
        let every = (line.pictures.len() / 60).max(1);
        let textures = line.pictures.iter().step_by(every).filter_map(|(ms, data)| {
            let bytes = glib::Bytes::from_owned(glib::base64_decode(data));
            Some((*ms, gdk::Texture::from_bytes(&bytes).ok()?))
        });
        *imp.pictures.borrow_mut() = textures.collect();
        *imp.request_rows.borrow_mut() = packed(&line);
        imp.chosen.set(None);
        imp.from.set(0.0);
        imp.span.set(line.length.max(CLOSEST));
        *imp.line.borrow_mut() = Some(line);
        self.queue_resize();
    }

    /// Shows that part of the time, as far as there is any.
    pub fn look_at(&self, from: f64, span: f64) {
        let imp = self.imp();
        let all = imp.line.borrow().as_ref().map_or(CLOSEST, |l| l.length.max(CLOSEST));
        let span = span.clamp(CLOSEST, all);
        imp.span.set(span);
        imp.from.set(from.clamp(0.0, all - span));
        self.queue_draw();
    }

    /// `by` times as much time, with what is at `at` (0 to 1) staying there.
    fn zoom(&self, by: f64, at: f64) {
        let (from, span) = (self.imp().from.get(), self.imp().span.get());
        let there = from + span * at;
        let span = span * by;
        self.look_at(there - span * at, span);
    }

    fn go(&self, by: f64) {
        let (from, span) = (self.imp().from.get(), self.imp().span.get());
        self.look_at(from + by * span, span);
    }

    /// The call at a place, and its track.
    fn call_at(&self, x: f64, y: f64) -> Option<(usize, usize)> {
        let imp = self.imp();
        let line = imp.line.borrow();
        let ms = imp.from.get() + x / self.width().max(1) as f64 * imp.span.get();
        let mut top = imp.top() as f64;
        for (t, track) in line.as_ref()?.tracks.iter().enumerate() {
            top += ROW as f64;
            let rows = track.calls.iter().map(|c| c.depth + 1).max().unwrap_or(0);
            let row = (y - top) / ROW as f64;
            if row >= 0.0 && (row as usize) < rows {
                // (a short one is drawn wider than it is)
                let room = imp.span.get() / self.width().max(1) as f64;
                let on = |c: &super::trace::Call| {
                    c.depth == row as usize && c.start - room <= ms && ms < c.start + c.length + room
                };
                return track.calls.iter().rposition(on).map(|c| (t, c));
            }
            top += rows as f64 * ROW as f64;
        }
        None
    }

    pub fn choose(&self, call: Option<(usize, usize)>) {
        self.imp().chosen.set(call);
        self.queue_draw();
        if let Some(f) = &*self.imp().on_choose.borrow() {
            f(call);
        }
    }

    /// Chooses a call, and shows it with a little around it.
    pub fn show_call(&self, track: usize, call: usize) {
        let place = {
            let line = self.imp().line.borrow();
            line.as_ref().and_then(|l| l.tracks.get(track)?.calls.get(call)).map(|c| (c.start, c.length))
        };
        if let Some((start, length)) = place {
            self.look_at(start - length * 0.1, length * 1.2);
            self.choose(Some((track, call)));
        }
    }

    /// Chooses the call after (or before) the one chosen.
    fn step(&self, on: bool) {
        let count = |t: usize| self.imp().line.borrow().as_ref().and_then(|l| Some(l.tracks.get(t)?.calls.len()));
        let (track, next) = match self.imp().chosen.get() {
            Some((t, c)) => (t, if on { c + 1 } else { c.saturating_sub(1) }),
            None => (0, 0),
        };
        if count(track).is_some_and(|n| next < n) {
            self.choose(Some((track, next)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::trace;
    use super::*;

    #[test]
    fn steps_of_time() {
        assert_eq!((step(1000.0, 700.0), step(100.0, 1400.0), step(3.0, 700.0)), (100.0, 5.0, 0.5));
    }

    #[gtk::test]
    fn a_line_to_look_at() {
        adw::init().unwrap();
        let chosen = Rc::new(Cell::new(None));
        let c = chosen.clone();
        let graph = Graph::new(move |call| c.set(call));
        let line = Rc::new(trace::read(&trace::tests::recording()));
        assert_eq!(packed(&line), [0, 0]);
        graph.set_line(line);
        let imp = graph.imp();
        assert_eq!((imp.from.get(), imp.span.get()), (0.0, 120.0));
        graph.zoom(0.5, 0.5);
        assert_eq!((imp.from.get(), imp.span.get()), (30.0, 60.0));
        graph.go(10.0);
        assert_eq!(imp.from.get(), 60.0);
        graph.zoom(100.0, 0.0);
        assert_eq!((imp.from.get(), imp.span.get()), (0.0, 120.0));
        graph.show_call(0, 1);
        assert_eq!((chosen.get(), imp.from.get().round()), (Some((0, 1)), 16.0));
        graph.step(true);
        assert_eq!(chosen.get(), Some((0, 2)));
        graph.step(false);
        graph.step(false);
        graph.step(false);
        assert_eq!(chosen.get(), Some((0, 0)));
        graph.look_at(0.0, 120.0);
        graph.allocate(1200, 400, -1, None);
        // (its tracks: below the time, a row of requests and the moments)
        let y = |row: f64| (RULER + REQUEST + ROW) as f64 + (row + 1.5) * ROW as f64;
        assert_eq!(graph.call_at(450.0, y(2.0)), Some((0, 2)));
        assert_eq!(graph.call_at(950.0, y(2.0)), None);
        assert_eq!(graph.call_at(1100.0, y(6.0)), Some((1, 0)));
        assert_eq!(graph.call_at(10.0, 2.0), None);
    }
}
