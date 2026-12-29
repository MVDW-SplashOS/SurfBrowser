//! The tab strip: the tab bar in the title bar, its scroll buttons, the cards
//! of tabs under the pointer, and clicks at the window's edge.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use surf_engine::WebView;

use super::Inner;
use crate::ui;

/// Makes the tab bar as wide as its tabs (up to the room there is, then it
/// scrolls), so what follows it sits right after the last tab. AdwTabBar's
/// scrolled windows expand and report no width of their own; nothing
/// public sets that, so it is set on them directly (left alone if
/// libadwaita builds the bar differently).
pub(super) fn fit_tabs(tab_bar: &adw::TabBar) {
    fn walk(w: &gtk::Widget) {
        // (pinned tabs stay as narrow as their icon)
        if let Some(scrolled) = w.downcast_ref::<gtk::ScrolledWindow>().filter(|s| !s.has_css_class("pinned")) {
            scrolled.set_propagate_natural_width(true);
        }
        let mut child = w.first_child();
        while let Some(c) = child {
            walk(&c);
            child = c.next_sibling();
        }
    }
    walk(tab_bar.upcast_ref());
    tab_bar.set_hexpand(false);
}

/// The scrolled window of the tabs that are not pinned.
pub(super) fn tab_scroller(w: &gtk::Widget) -> Option<gtk::ScrolledWindow> {
    if let Some(s) = w.downcast_ref::<gtk::ScrolledWindow>() {
        return (!s.has_css_class("pinned")).then(|| s.clone());
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        if let Some(found) = tab_scroller(&c) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

/// A button beside the tabs: round, and only an icon until it is pointed at,
/// so the tabs stay what stands out.
pub(super) fn strip_button(icon: &str, tip: &str) -> gtk::Button {
    let b = ui::icon_button(icon, tip);
    b.add_css_class("strip-button");
    b.set_valign(gtk::Align::Center);
    b.set_focus_on_click(false);
    b
}

/// Scrolls the tabs smoothly.
#[derive(Clone)]
struct TabScroll {
    scrolled: glib::WeakRef<gtk::ScrolledWindow>,
    adjustment: gtk::Adjustment,
    running: Rc<RefCell<Option<adw::TimedAnimation>>>,
}

impl TabScroll {
    pub(super) fn new(scrolled: &gtk::ScrolledWindow) -> Self {
        Self { scrolled: scrolled.downgrade(), adjustment: scrolled.hadjustment(), running: Rc::default() }
    }

    fn clamped(&self, value: f64) -> f64 {
        let a = &self.adjustment;
        value.clamp(a.lower(), (a.upper() - a.page_size()).max(a.lower()))
    }

    /// Further by `distance`; what is asked while it still scrolls adds up.
    fn by(&self, distance: f64) {
        let Some(scrolled) = self.scrolled.upgrade() else { return };
        let from = match self.running.take() {
            Some(old) if old.state() == adw::AnimationState::Playing => {
                let to = old.value_to();
                old.pause();
                to
            }
            _ => self.adjustment.value(),
        };
        let a = self.adjustment.clone();
        let target = adw::CallbackAnimationTarget::new(move |v| a.set_value(v));
        let to = self.clamped(from + distance);
        let animation = adw::TimedAnimation::new(&scrolled, self.adjustment.value(), to, 250, target);
        animation.set_easing(adw::Easing::EaseOutCubic);
        animation.play();
        self.running.replace(Some(animation));
    }

    /// The distance of one notch of a mouse wheel, as on the tabs themselves.
    fn notch(&self) -> f64 {
        let page = self.adjustment.page_size();
        page.powf(2.0 / 3.0).min(page / 2.0)
    }
}

fn motion_controllers(w: &gtk::Widget) -> Vec<gtk::EventControllerMotion> {
    let controllers = w.observe_controllers();
    controllers.iter::<glib::Object>().flatten().filter_map(|c| c.downcast().ok()).collect()
}

/// Lets what follows the tabs move up as soon as one closes. AdwTabBar
/// keeps a closed tab's room until the pointer leaves the tabs, for the next
/// close button to come under it when the others grow: ours keep their
/// width, and the new-tab button only stayed behind. To its tab boxes (they
/// are private) the pointer left, until it moves again.
pub(super) fn close_gaps(tab_bar: &adw::TabBar) {
    let mut stack = vec![tab_bar.clone().upcast::<gtk::Widget>()];
    while let Some(w) = stack.pop() {
        if w.type_().name() == "AdwTabBox" {
            for motion in motion_controllers(&w) {
                motion.emit_by_name::<()>("leave", &[]);
            }
            continue;
        }
        let mut child = w.first_child();
        while let Some(c) = child {
            child = c.next_sibling();
            stack.push(c);
        }
    }
}

/// Tells a tab that the pointer is on it, or gone: it shows its close button
/// by its own motion controller, not by the PRELIGHT state.
fn point_at(tab: &gtk::Widget, on: bool) {
    if on {
        tab.set_state_flags(gtk::StateFlags::PRELIGHT, false);
    } else {
        tab.unset_state_flags(gtk::StateFlags::PRELIGHT);
    }
    if tab.type_().name() != "AdwTab" {
        return;
    }
    for motion in motion_controllers(tab) {
        if on {
            motion.emit_by_name::<()>("enter", &[&1.0f64, &1.0f64]);
        } else {
            motion.emit_by_name::<()>("leave", &[]);
        }
    }
}

/// `<` and `>` for a tab bar with more tabs than fit: each scrolls most of
/// what is in view further, and is dimmed at its end. They are at either
/// side of the tabs, and gone (the first tab gets the corner) when all fit.
pub(super) fn tab_scroll_buttons(tab_bar: &adw::TabBar) -> [gtk::Button; 2] {
    let buttons =
        [("go-previous-symbolic", "Scroll Tabs Left"), ("go-next-symbolic", "Scroll Tabs Right")].map(|(icon, tip)| {
            let b = strip_button(icon, tip);
            b.set_visible(false);
            b
        });
    let Some(scrolled) = tab_scroller(tab_bar.upcast_ref()) else { return buttons };
    let adjustment = scrolled.hadjustment();

    let update = {
        let [left, right] = buttons.each_ref().map(|b| b.downgrade());
        move |a: &gtk::Adjustment| {
            let (Some(left), Some(right)) = (left.upgrade(), right.upgrade()) else { return };
            let end = a.upper() - a.page_size();
            let overflows = end - a.lower() > 1.0;
            left.set_visible(overflows);
            right.set_visible(overflows);
            // dimmed, not insensitive: clicks would go through to the title
            // bar, and one click too many at the end maximized the window
            let dim = |b: &gtk::Button, live: bool| b.set_opacity(if live { 1.0 } else { 0.4 });
            dim(&left, a.value() > a.lower() + 1.0);
            dim(&right, a.value() < end - 1.0);
        }
    };
    let u = update.clone();
    adjustment.connect_value_changed(move |a| u(a));
    adjustment.connect_changed(move |a| {
        // it changes while the bar is laid out: not from inside that
        let (a, update) = (a.clone(), update.clone());
        glib::idle_add_local_once(move || update(&a));
    });

    let scroll = TabScroll::new(&scrolled);
    for (button, direction) in buttons.iter().zip([-1.0, 1.0]) {
        let scroll = scroll.clone();
        button.connect_clicked(move |_| scroll.by(direction * scroll.adjustment.page_size() * 0.75));
    }
    buttons
}

/// The desktop's window buttons, without the app's icon some layouts put
/// next to them (`icon` in gtk-decoration-layout): the tab strip is the
/// title bar, and the icon only took a tab's room.
pub(super) fn without_window_icon(controls: &[&gtk::WindowControls]) {
    let Some(settings) = gtk::Settings::default() else { return };
    let apply = {
        // (weak: the settings outlive the window)
        let controls: Vec<_> = controls.iter().map(|c| c.downgrade()).collect();
        move |settings: &gtk::Settings| {
            let layout = settings.gtk_decoration_layout().map(|l| l.to_string()).unwrap_or_default();
            let filtered = strip_icon(&layout);
            for c in controls.iter().filter_map(|c| c.upgrade()) {
                c.set_decoration_layout(Some(&filtered));
            }
        }
    };
    apply(&settings);
    let handler = Cell::new(Some(settings.connect_gtk_decoration_layout_notify(apply)));
    controls[0].connect_destroy(move |_| {
        if let Some(id) = handler.take() {
            settings.disconnect(id);
        }
    });
}

/// `icon:minimize,close` → `:minimize,close`.
fn strip_icon(layout: &str) -> String {
    layout
        .split(':')
        .map(|side| side.split(',').filter(|b| b.trim() != "icon").collect::<Vec<_>>().join(","))
        .collect::<Vec<_>>()
        .join(":")
}

/// What the free space around the tabs stands for.
enum Edge {
    Tab(gtk::Widget, adw::TabPage),
    /// The new-tab, a scroll or the search button.
    Button(gtk::Button),
}

/// How far beside a tab its free space reaches: over the gap to the
/// window's edge and between tabs, not into the space to drag the window by.
const EDGE_REACH: f64 = 16.0;

/// Which of the spans (from, to) holds `x`, or is nearest within
/// [`EDGE_REACH`].
fn nearest_span(x: f64, spans: impl Iterator<Item = (f64, f64)>) -> Option<usize> {
    spans
        .map(|(from, to)| (from - x).max(x - to).max(0.0))
        .enumerate()
        .filter(|(_, distance)| *distance <= EDGE_REACH)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// The bar's tabs (AdwTab is private, but has a "page").
fn tabs_in(bar: &adw::TabBar) -> Vec<(gtk::Widget, adw::TabPage)> {
    let mut tabs = Vec::new();
    let mut stack = vec![bar.clone().upcast::<gtk::Widget>()];
    while let Some(w) = stack.pop() {
        if w.type_().name() == "AdwTab" {
            if let Some(page) = w.property::<Option<adw::TabPage>>("page") {
                tabs.push((w, page));
            }
            continue;
        }
        let mut child = w.first_child();
        while let Some(c) = child {
            child = c.next_sibling();
            stack.push(c);
        }
    }
    tabs
}

/// The tab (AdwTab is private, but has a "page") at `x`, `y` in the bar.
fn tab_at(bar: &adw::TabBar, x: f64, y: f64) -> Option<(gtk::Widget, adw::TabPage)> {
    let mut widget = bar.pick(x, y, gtk::PickFlags::DEFAULT);
    while let Some(w) = widget {
        if w.type_().name() == "AdwTab" {
            let page = w.property::<Option<adw::TabPage>>("page")?;
            return Some((w, page));
        }
        if w == *bar.upcast_ref::<gtk::Widget>() {
            return None;
        }
        widget = w.parent();
    }
    None
}

/// The card [`Inner::connect_hover_cards`] shows.
#[derive(Clone)]
pub(super) struct HoverCard(Rc<HoverCardInner>);

struct HoverCardInner {
    popover: gtk::Popover,
    title: gtk::Label,
    site: gtk::Label,
    picture: gtk::Picture,
    page: RefCell<Option<adw::TabPage>>,
    timer: RefCell<Option<glib::SourceId>>,
}

impl HoverCard {
    /// Before it shows; Chrome's hover cards wait about as long.
    const DELAY: std::time::Duration = std::time::Duration::from_millis(400);
    const WIDTH: i32 = 280;

    pub(super) fn new(bar: &adw::TabBar) -> Self {
        let title = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .lines(2)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .max_width_chars(1)
            .css_classes(["heading"])
            .build();
        let site = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .max_width_chars(1)
            .css_classes(["dim-label", "caption"])
            .build();
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Cover)
            .height_request(Self::WIDTH * 9 / 16)
            .can_shrink(true)
            .css_classes(["tab-hover-picture"])
            .overflow(gtk::Overflow::Hidden)
            .build();
        let text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .margin_start(10)
            .margin_end(10)
            .margin_top(8)
            .margin_bottom(8)
            .build();
        text.append(&title);
        text.append(&site);
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        content.append(&text);
        content.append(&picture);
        // the picture's own size is the thumbnail's: the card stays narrow
        let content = adw::Clamp::builder()
            .maximum_size(Self::WIDTH)
            .tightening_threshold(Self::WIDTH)
            .width_request(Self::WIDTH)
            .child(&content)
            .build();
        let popover = gtk::Popover::builder()
            .child(&content)
            .autohide(false)
            .has_arrow(false)
            .can_focus(false)
            .can_target(false)
            .position(gtk::PositionType::Bottom)
            .css_classes(["tab-hover-card"])
            .build();
        popover.set_parent(bar);
        Self(Rc::new(HoverCardInner {
            popover,
            title,
            site,
            picture,
            page: RefCell::default(),
            timer: RefCell::default(),
        }))
    }

    fn hover(&self, bar: &adw::TabBar, tab: &gtk::Widget, page: &adw::TabPage, view: Option<&WebView>) {
        let inner = &self.0;
        if inner.page.borrow().as_ref() == Some(page) {
            return;
        }
        inner.page.replace(Some(page.clone()));
        let Some(bounds) = tab.compute_bounds(bar) else { return };
        let rect = gtk::gdk::Rectangle::new(
            bounds.x() as i32,
            bounds.y() as i32,
            bounds.width() as i32,
            bounds.height() as i32,
        );
        inner.title.set_label(&page.title());
        let uri = view.map(|v| v.uri().to_string()).unwrap_or_default();
        inner.site.set_label(&site_of(&uri));
        inner.site.set_visible(!uri.is_empty());
        // a tab in front shows the page itself: no picture
        let shown = page.is_selected();
        let thumbnail = if shown { None } else { view.and_then(WebView::thumbnail) };
        inner.picture.set_paintable(thumbnail.as_ref());
        inner.picture.set_visible(thumbnail.is_some());
        inner.popover.set_pointing_to(Some(&rect));
        if inner.popover.is_visible() {
            return;
        }
        if let Some(t) = inner.timer.take() {
            t.remove();
        }
        let weak = Rc::downgrade(inner);
        let id = glib::timeout_add_local_once(Self::DELAY, move || {
            if let Some(inner) = weak.upgrade() {
                inner.timer.take();
                // (the window may have closed meanwhile: GTK crashes then)
                let there = inner.popover.parent().is_some_and(|bar| bar.is_mapped());
                if there && inner.page.borrow().is_some() {
                    inner.popover.popup();
                }
            }
        });
        inner.timer.replace(Some(id));
    }

    pub(super) fn hide(&self) {
        let inner = &self.0;
        if let Some(t) = inner.timer.take() {
            t.remove();
        }
        inner.page.replace(None);
        inner.popover.popdown();
    }
}

/// What a hover card shows of an address: the host, or the address itself
/// for one without (about:, file:).
fn site_of(uri: &str) -> String {
    glib::Uri::parse(uri, glib::UriFlags::NONE)
        .ok()
        .and_then(|u| u.host())
        .map(|h| h.trim_start_matches("www.").to_string())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| uri.to_string())
}

impl Inner {
    /// Hovering a tab shows a card: its title, its site and a picture of
    /// the page as it was last shown (none for a tab never shown). It comes
    /// after a moment, at once while moving from tab to tab.
    pub(super) fn connect_hover_cards(self: &Rc<Self>) -> HoverCard {
        let card = HoverCard::new(&self.tab_bar);
        let press = gtk::GestureClick::builder().button(0).propagation_phase(gtk::PropagationPhase::Capture).build();
        let c = card.clone();
        press.connect_pressed(move |_, _, _, _| c.hide());
        self.tab_bar.add_controller(press);
        card
    }

    /// The card for `tab`, or none for an empty one.
    fn show_card(&self, card: &HoverCard, tab: &gtk::Widget, page: &adw::TabPage) {
        // the card says what AdwTab's tooltip would
        tab.set_has_tooltip(false);
        let view = self.tab_for_page(page);
        // an empty tab has nothing to show
        let uri = view.as_ref().map(|v| v.uri().to_string()).unwrap_or_default();
        if uri.is_empty() || uri == "about:blank" {
            card.hide();
            return;
        }
        card.hover(&self.tab_bar, tab, page, view.as_ref());
    }

    /// What the free space around the tabs at `x`, `y` (window coordinates)
    /// stands for: the tab or new-tab button below it, or the nearest one
    /// beside it. None where a tab or button is itself under the pointer.
    fn edge_target(&self, x: f64, y: f64) -> Option<Edge> {
        let window = self.window.upcast_ref::<gtk::Widget>();
        let bar = self.tab_bar.compute_bounds(window)?;
        if y >= (bar.y() + bar.height()) as f64 {
            return None;
        }
        let mut picked = window.pick(x, y, gtk::PickFlags::DEFAULT);
        while let Some(w) = picked {
            if w.type_().name() == "AdwTab" || w.is::<gtk::Button>() {
                return None;
            }
            picked = w.parent();
        }
        let (left, right) = (bar.x() as f64, (bar.x() + bar.width()) as f64);
        // (with many tabs, the scrolled-off part of one is not there)
        let span = |w: &gtk::Widget, clip: bool| {
            let b = w.compute_bounds(window).filter(|_| w.is_mapped())?;
            let (from, to) = (b.x() as f64, (b.x() + b.width()) as f64);
            let (from, to) = if clip { (from.max(left), to.min(right)) } else { (from, to) };
            (from < to).then_some((from, to))
        };
        let tabs = tabs_in(&self.tab_bar).into_iter().filter_map(|(t, p)| Some((span(&t, true)?, Edge::Tab(t, p))));
        let buttons =
            self.strip_buttons.iter().filter_map(|b| Some((span(b.upcast_ref(), false)?, Edge::Button(b.clone()))));
        let targets: Vec<_> = tabs.chain(buttons).collect();
        let at = nearest_span(x, targets.iter().map(|(s, _)| *s))?;
        targets.into_iter().nth(at).map(|(_, edge)| edge)
    }

    /// The free space above and beside a tab (or the new-tab button) acts as
    /// part of it: with the window maximized or fullscreen, a flick to the
    /// screen's top edge or corner lands there. Hovering there lights the tab and shows its
    /// card; a click picks it, and dragging moves the window, as in the rest
    /// of the free space. The tabs look as before.
    pub(super) fn connect_edge_clicks(self: &Rc<Self>, card: HoverCard) {
        let gesture = gtk::GestureClick::builder().button(0).propagation_phase(gtk::PropagationPhase::Capture).build();
        let this = Rc::downgrade(self);
        // what a press there is on: it counts when it is let go there, as on
        // the button or (middle click) the tab itself
        let held: Rc<RefCell<Option<Edge>>> = Rc::default();
        // where the main button went down there, until the window moves
        let start: Rc<Cell<Option<(f64, f64)>>> = Rc::default();
        let (h, s) = (held.clone(), start.clone());
        gesture.connect_pressed(move |g, n, x, y| {
            s.set(None);
            let Some(this) = this.upgrade() else { return };
            let button = g.current_button();
            if !matches!(button, gtk::gdk::BUTTON_PRIMARY | gtk::gdk::BUTTON_MIDDLE) {
                return;
            }
            match this.edge_target(x, y) {
                Some(Edge::Tab(..)) if n != 1 => {}
                Some(Edge::Tab(_, page)) if button == gtk::gdk::BUTTON_PRIMARY => {
                    g.set_state(gtk::EventSequenceState::Claimed);
                    s.set(Some((x, y)));
                    // (tabs are picked on the press)
                    this.tab_view.set_selected_page(&page);
                }
                Some(edge @ Edge::Tab(..)) => {
                    g.set_state(gtk::EventSequenceState::Claimed);
                    h.replace(Some(edge));
                }
                Some(Edge::Button(b)) if button == gtk::gdk::BUTTON_PRIMARY => {
                    g.set_state(gtk::EventSequenceState::Claimed);
                    s.set(Some((x, y)));
                    b.set_state_flags(gtk::StateFlags::ACTIVE, false);
                    h.replace(Some(Edge::Button(b)));
                }
                _ => {}
            }
        });
        let (this, h, s) = (Rc::downgrade(self), held.clone(), start.clone());
        gesture.connect_update(move |g, sequence| {
            let (Some(this), Some(from), Some(to)) = (this.upgrade(), s.get(), g.point(sequence)) else { return };
            let window = &this.window;
            let moved = window.drag_check_threshold(from.0 as i32, from.1 as i32, to.0 as i32, to.1 as i32);
            if !moved || window.is_fullscreen() {
                return;
            }
            s.set(None);
            // (the button is not clicked)
            if let Some(Edge::Button(b)) = h.take() {
                b.unset_state_flags(gtk::StateFlags::ACTIVE);
            }
            let toplevel = window.surface().and_downcast::<gtk::gdk::Toplevel>();
            if let (Some(toplevel), Some(device)) = (toplevel, g.device()) {
                let (dx, dy) = window.surface_transform();
                let button = gtk::gdk::BUTTON_PRIMARY as i32;
                toplevel.begin_move(&device, button, from.0 + dx, from.1 + dy, g.current_event_time());
            }
            // (the compositor has the pointer now: no release comes here)
            g.reset();
        });
        let (this, h) = (Rc::downgrade(self), held.clone());
        gesture.connect_released(move |_, _, x, y| {
            start.set(None);
            let Some(held) = h.take() else { return };
            let Some(this) = this.upgrade() else { return };
            // on the same one still, or in the free space that stands for it
            let on = |w: &gtk::Widget| {
                let picked = this.window.pick(x, y, gtk::PickFlags::DEFAULT);
                picked.is_some_and(|p| p == *w || p.is_ancestor(w))
                    || match this.edge_target(x, y) {
                        Some(Edge::Tab(t, _)) => t == *w,
                        Some(Edge::Button(b)) => b == *w,
                        None => false,
                    }
            };
            match held {
                Edge::Tab(tab, page) if on(&tab) => this.tab_view.close_page(&page),
                Edge::Tab(..) => {}
                Edge::Button(b) => {
                    b.unset_state_flags(gtk::StateFlags::ACTIVE);
                    if on(b.upcast_ref()) {
                        b.emit_clicked();
                    }
                }
            }
        });
        gesture.connect_cancel(move |_, _| {
            if let Some(Edge::Button(b)) = held.take() {
                b.unset_state_flags(gtk::StateFlags::ACTIVE);
            }
        });
        self.window.add_controller(gesture);

        // where the pointer is, and the widget lit from the free space above it
        let pointer: Rc<Cell<Option<(f64, f64)>>> = Rc::default();
        let lit: Rc<RefCell<Option<gtk::Widget>>> = Rc::default();
        let update = {
            let (this, pointer) = (Rc::downgrade(self), pointer.clone());
            move || {
                let Some(this) = this.upgrade() else { return };
                let window = this.window.upcast_ref::<gtk::Widget>();
                let Some((x, y)) = pointer.get() else {
                    if let Some(old) = lit.take() {
                        point_at(&old, false);
                    }
                    card.hide();
                    return;
                };
                let edge = this.edge_target(x, y);
                let target = match &edge {
                    Some(Edge::Tab(tab, _)) => Some(tab.clone()),
                    Some(Edge::Button(button)) => Some(button.clone().upcast()),
                    None => None,
                };
                if *lit.borrow() != target {
                    if let Some(old) = lit.take() {
                        // unless the pointer went onto it: GTK lights it then
                        let on_it =
                            window.pick(x, y, gtk::PickFlags::DEFAULT).is_some_and(|w| w == old || w.is_ancestor(&old));
                        if !on_it {
                            point_at(&old, false);
                        }
                    }
                    if let Some(w) = &target {
                        point_at(w, true);
                    }
                    lit.replace(target);
                }
                // the card: for the tab under the pointer, or the one below it
                let tab = match edge {
                    Some(Edge::Tab(tab, page)) => Some((tab, page)),
                    Some(Edge::Button(_)) => None,
                    None => this
                        .tab_bar
                        .compute_point(window, &gtk::graphene::Point::new(0.0, 0.0))
                        .and_then(|o| tab_at(&this.tab_bar, x - o.x() as f64, y - o.y() as f64)),
                };
                match tab {
                    Some((tab, page)) => this.show_card(&card, &tab, &page),
                    None => card.hide(),
                }
            }
        };
        let motion = gtk::EventControllerMotion::new();
        let (p, u) = (pointer.clone(), update.clone());
        motion.connect_motion(move |_, x, y| {
            p.set(Some((x, y)));
            u();
        });
        let (p, u) = (pointer.clone(), update.clone());
        motion.connect_leave(move |_| {
            p.set(None);
            u();
        });
        self.window.add_controller(motion);

        // the wheel there, and on the buttons beside the tabs, scrolls the
        // tabs (on a tab, AdwTabBar does that and it does not get here)
        let Some(scrolled) = tab_scroller(self.tab_bar.upcast_ref()) else { return };
        let scroll = TabScroll::new(&scrolled);
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        let (this, p, s) = (Rc::downgrade(self), pointer.clone(), scroll.clone());
        wheel.connect_scroll(move |wheel, dx, dy| {
            let in_strip = this.upgrade().zip(p.get()).is_some_and(|(this, (_, y))| {
                let bar = this.tab_bar.compute_bounds(&this.window).filter(|_| this.tab_bar.is_mapped());
                bar.is_some_and(|b| y < (b.y() + b.height()) as f64)
            });
            if !in_strip {
                return glib::Propagation::Proceed;
            }
            if wheel.unit() == gtk::gdk::ScrollUnit::Wheel {
                s.by((dx + dy) * s.notch());
            } else {
                // a touchpad moves them along with the fingers
                s.adjustment.set_value(s.clamped(s.adjustment.value() + dx));
            }
            glib::Propagation::Stop
        });
        self.window.add_controller(wheel);

        // another tab comes under a pointer that stays where it is
        let queued = Rc::new(Cell::new(false));
        scroll.adjustment.connect_value_changed(move |_| {
            if pointer.get().is_none() || queued.replace(true) {
                return;
            }
            // (once the tabs are in their new place)
            let (queued, update) = (queued.clone(), update.clone());
            glib::timeout_add_local_once(std::time::Duration::from_millis(30), move || {
                queued.set(false);
                update();
            });
        });
    }

    /// Dragging tabs between windows. libadwaita reorders tabs within the
    /// bar, but its drag out of the bar misbehaves on KWin: the press it
    /// gives up moves the window (AdwToolbarView makes the bar a window
    /// handle), the data it offers (application/x-rootwindow-drop) is taken
    /// by file managers as a file to save, and a window's only tab can't
    /// leave. So once a tab leaves the bar, we take the press (which stops
    /// libadwaita and the window handle) and run our own drag, offering
    /// only a type of our own: our windows take it, other apps see nothing.
    /// An address dropped on the tab strip (a bookmark from the bar) opens
    /// in a new tab.
    pub(super) fn connect_address_drop(self: &Rc<Self>) {
        let Some(strip) = self.tab_bar.parent() else { return };
        let target = gtk::DropTarget::new(String::static_type(), gtk::gdk::DragAction::COPY);
        let this = Rc::downgrade(self);
        target.connect_drop(move |_, value, _, _| {
            let (Some(this), Ok(url)) = (this.upgrade(), value.get::<String>()) else { return false };
            let url = url.trim();
            if !(url.contains("://") || url.starts_with("about:")) {
                return false;
            }
            this.add_tab(url, true);
            true
        });
        strip.add_controller(target);
    }
}

#[cfg(test)]
mod edge_tests {
    #[test]
    fn the_nearest_tab_takes_the_gap() {
        let nearest = |x| super::nearest_span(x, [(11.0, 219.0), (225.0, 433.0), (439.0, 473.0)].into_iter());
        // the screen's corner
        assert_eq!(nearest(0.0), Some(0));
        assert_eq!(nearest(100.0), Some(0));
        // between two tabs
        assert_eq!(nearest(221.0), Some(0));
        assert_eq!(nearest(223.5), Some(1));
        // past the new-tab button: a little, then the window's
        assert_eq!(nearest(480.0), Some(2));
        assert_eq!(nearest(500.0), None);
    }
}

#[cfg(test)]
mod layout_tests {
    #[test]
    fn the_icon_goes() {
        assert_eq!(super::strip_icon("icon:minimize,maximize,close"), ":minimize,maximize,close");
        assert_eq!(super::strip_icon("appmenu,icon:close"), "appmenu:close");
        assert_eq!(super::strip_icon("close,minimize:"), "close,minimize:");
    }
}
