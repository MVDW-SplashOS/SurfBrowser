//! Dragging a tab: into another window, or out into one of its own.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::glib;
use gtk::glib::subclass::prelude::ObjectSubclassIsExt;

use super::{ALL_WINDOWS, EMPTY_WINDOW, Inner, holds};

thread_local! {
    /// Set when one of our windows takes the tab being dragged.
    static TAB_DROP_TAKEN: Cell<bool> = const { Cell::new(false) };
}

/// What a tab drag carries: a type of our own, so only our windows take it.
mod dragged_tab {
    use std::cell::RefCell;

    use gtk::glib;
    use gtk::glib::subclass::prelude::*;

    #[derive(Default)]
    pub struct DraggedTab {
        pub page: RefCell<Option<adw::TabPage>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DraggedTab {
        const NAME: &'static str = "SurfDraggedTab";
        type Type = super::DraggedTab;
    }

    impl ObjectImpl for DraggedTab {}
}

glib::wrapper! {
    pub struct DraggedTab(ObjectSubclass<dragged_tab::DraggedTab>);
}

impl DraggedTab {
    pub(super) fn new(page: &adw::TabPage) -> Self {
        let tab: Self = glib::Object::new();
        tab.imp().page.replace(Some(page.clone()));
        tab
    }

    pub(super) fn page(&self) -> Option<adw::TabPage> {
        self.imp().page.borrow().clone()
    }
}

impl Inner {
    /// `page` arrived in this window: if it was another window's tab (the
    /// user dragged it here), the tab and its handlers move along. A window
    /// left without tabs closes.
    pub(super) fn adopt(self: &Rc<Self>, page: &adw::TabPage) {
        if self.tabs.borrow().iter().any(|t| &t.page == page) {
            return;
        }
        let source = ALL_WINDOWS.with_borrow(|l| {
            l.iter()
                .filter_map(Weak::upgrade)
                .find(|w| !Rc::ptr_eq(w, self) && w.tabs.borrow().iter().any(|t| &t.page == page))
        });
        let Some(source) = source else {
            log::debug!("{}: new page (not from another window)", self.log_name());
            return;
        };
        log::info!("{}: tab arrives from {}", self.log_name(), source.log_name());
        let mut tab = {
            let mut tabs = source.tabs.borrow_mut();
            let Some(i) = tabs.iter().position(|t| &t.page == page) else { return };
            tabs.remove(i)
        };
        let was_grouped = tab.group.take().is_some();
        *tab.owner.borrow_mut() = Rc::downgrade(self);
        let view = tab.view.clone();
        self.tabs.borrow_mut().push(tab);
        self.sync_header_if(&view);
        self.report_to_extensions();
        if source.tabs.borrow().is_empty() {
            log::info!("{}: its last tab left, closing it", source.log_name());
            // its last tab left: the window goes (after the drop finished)
            let window = source.window.clone();
            glib::idle_add_local_once(move || window.destroy());
        } else {
            if was_grouped {
                source.groups_changed();
            }
            source.report_to_extensions();
        }
    }

    pub(super) fn connect_tab_drag(self: &Rc<Self>) {
        let gesture = gtk::GestureDrag::builder().button(1).propagation_phase(gtk::PropagationPhase::Capture).build();
        let pressed: Rc<RefCell<Option<adw::TabPage>>> = Rc::default();
        let p = pressed.clone();
        let bar = self.tab_bar.clone();
        gesture.connect_drag_begin(move |_, x, y| {
            // the tab under the press (AdwTab is private, but has a "page")
            let mut widget = bar.pick(x, y, gtk::PickFlags::DEFAULT);
            let mut page = None;
            while let Some(w) = widget {
                if w.type_().name() == "AdwTab" {
                    page = w.property::<Option<adw::TabPage>>("page");
                    break;
                }
                if w == *bar.upcast_ref::<gtk::Widget>() {
                    break;
                }
                widget = w.parent();
            }
            *p.borrow_mut() = page;
        });
        let this = Rc::downgrade(self);
        gesture.connect_drag_update(move |g, dx, dy| {
            let Some(this) = this.upgrade() else { return };
            let Some(page) = pressed.borrow().clone() else { return };
            let Some((sx, sy)) = g.start_point() else { return };
            let bar = &this.tab_bar;
            let t = bar.settings().gtk_dnd_drag_threshold() as f64;
            let (x, y) = (sx + dx, sy + dy);
            let left = if this.tab_view.n_pages() > 1 {
                // libadwaita's drag-out starts 4 thresholds out: before that
                x < -t || y < -t || x > bar.width() as f64 + t || y > bar.height() as f64 + t
            } else {
                // the only tab: libadwaita does nothing with it
                dx.abs() > t || dy.abs() > t
            };
            if !left || page.is_pinned() || !holds(&this.tab_view, &page) {
                return;
            }
            pressed.replace(None);
            g.set_state(gtk::EventSequenceState::Claimed);
            let device = g.device();
            if let Some(device) = device {
                this.begin_tab_drag(&page, &device, sx, sy);
            }
        });
        self.tab_bar.add_controller(gesture);

        // a window's tab strip takes a tab, where it is let go
        let target = gtk::DropTarget::new(DraggedTab::static_type(), gtk::gdk::DragAction::MOVE);
        let this = Rc::downgrade(self);
        target.connect_drop(move |_, value, x, y| {
            let Some(this) = this.upgrade() else { return false };
            log::debug!("{}: a tab dropped at {x:.0},{y:.0}", this.log_name());
            let Some(page) = value.get::<DraggedTab>().ok().and_then(|t| t.page()) else { return false };
            let source =
                ALL_WINDOWS.with_borrow(|l| l.iter().filter_map(Weak::upgrade).find(|w| holds(&w.tab_view, &page)));
            let Some(source) = source else { return false };
            TAB_DROP_TAKEN.set(true);
            if Rc::ptr_eq(&source, &this) {
                let (to, from) = (this.drop_position(x), this.tab_view.page_position(&page));
                this.tab_view.reorder_page(&page, if to > from { to - 1 } else { to });
                return true;
            }
            if source.session != this.session {
                TAB_DROP_TAKEN.set(false);
                return false;
            }
            log::info!("{}: tab dropped here from {}", this.log_name(), source.log_name());
            let position = this.drop_position(x);
            source.reordering.set(true);
            source.tab_view.transfer_page(&page, &this.tab_view, position);
            source.reordering.set(false);
            this.tab_view.set_selected_page(&page);
            // KWin focuses and raises the windows a drag passes over: the
            // source back in front, and on it the window the tab went to
            source.window.present();
            this.window.present();
            true
        });
        if let Some(strip) = self.tab_bar.parent() {
            strip.add_controller(target);
        }
    }

    /// Where a tab dropped at `x` (in the tab strip) goes: after the tabs
    /// whose middle is left of it.
    fn drop_position(&self, x: f64) -> i32 {
        let Some(strip) = self.tab_bar.parent() else { return self.tab_view.n_pages() };
        let mut tabs = Vec::new();
        let mut stack = vec![self.tab_bar.clone().upcast::<gtk::Widget>()];
        while let Some(w) = stack.pop() {
            if w.type_().name() == "AdwTab" {
                tabs.push(w);
                continue;
            }
            let mut child = w.first_child();
            while let Some(c) = child {
                child = c.next_sibling();
                stack.push(c);
            }
        }
        tabs.iter()
            .filter(|t| t.is_mapped())
            .filter_map(|t| {
                let page = t.property::<Option<adw::TabPage>>("page")?;
                let bounds = t.compute_bounds(&strip)?;
                (((bounds.x() + bounds.width() / 2.0) as f64) < x).then(|| self.tab_view.page_position(&page))
            })
            .max()
            .map_or(0, |p| p + 1)
    }

    fn begin_tab_drag(self: &Rc<Self>, page: &adw::TabPage, device: &gtk::gdk::Device, x: f64, y: f64) {
        let Some(surface) = self.window.surface() else { return };
        // bar coordinates to the surface's
        let Some(point) = self.tab_bar.compute_point(&self.window, &gtk::graphene::Point::new(x as f32, y as f32))
        else {
            return;
        };
        let (ox, oy) = self.window.surface_transform();
        let (sx, sy) = (point.x() as f64 + ox, point.y() as f64 + oy);
        // Our windows take the DraggedTab value. Other apps see one empty
        // type: Firefox's tab type, which KDE's desktop refuses (else it
        // takes any drop and shows a placeholder square), and with one type
        // and no data KIO (Dolphin) has nothing to offer to save.
        let content = gtk::gdk::ContentProvider::new_union(&[
            gtk::gdk::ContentProvider::for_value(&DraggedTab::new(page).to_value()),
            gtk::gdk::ContentProvider::for_bytes("application/x-moz-tabbrowser-tab", &glib::Bytes::from_static(b"")),
        ]);
        let Some(drag) = gtk::gdk::Drag::begin(&surface, device, &content, gtk::gdk::DragAction::MOVE, sx, sy) else {
            return;
        };
        log::info!("{}: tab drag begins", self.log_name());
        TAB_DROP_TAKEN.set(false);
        let icon = gtk::Label::builder()
            .label(page.title().as_str())
            .max_width_chars(30)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["tab-drag-icon"])
            .build();
        if let Ok(drag_icon) = gtk::DragIcon::for_drag(&drag).downcast::<gtk::DragIcon>() {
            drag_icon.set_child(Some(&icon));
        }
        drag.set_hotspot(20, 16);
        let (this, page) = (Rc::downgrade(self), page.clone());
        let (ended, dropped) = (Rc::downgrade(self), page.clone());
        drag.connect_dnd_finished(move |_| {
            if let Some(this) = ended.upgrade() {
                let ours = TAB_DROP_TAKEN.get();
                log::info!(
                    "{}: tab drag dropped {}",
                    this.log_name(),
                    if ours { "on a window of ours" } else { "elsewhere" }
                );
                this.tab_drag.replace(None);
                // another app took it: as if let go on nothing
                if !ours {
                    this.window.present();
                    this.detach_dragged(&dropped);
                }
            }
        });
        self.tab_drag.replace(Some(drag.clone()));
        drag.connect_cancel(move |_, reason| {
            let Some(this) = this.upgrade() else { return };
            log::info!("{}: tab drag cancelled ({reason:?})", this.log_name());
            this.tab_drag.replace(None);
            // let go anywhere but on a tab strip (compositors cancel a drop
            // nothing takes; KWin with varying reasons): its own window,
            // unless it has that already
            // KWin raised what the drag passed over: the source back in
            // front (a new window for the tab opens on top of it)
            this.window.present();
            this.detach_dragged(&page);
        });
    }

    /// A tab let go outside our tab strips: its own window, unless it has
    /// that already.
    fn detach_dragged(&self, page: &adw::TabPage) {
        if holds(&self.tab_view, page)
            && self.tab_view.n_pages() > 1
            && let Some(view) = self.open_window_for_tab()
        {
            self.reordering.set(true);
            self.tab_view.transfer_page(page, &view, 0);
            self.reordering.set(false);
            if let Some(window) = view.root().and_downcast::<gtk::Window>() {
                window.present();
            }
        }
    }

    /// An empty window for a tab dragged out of this one. Smaller than
    /// this window: Wayland doesn't let us place it, and a compositor that
    /// centers new windows (KWin's default) would otherwise put it exactly
    /// over this one, which then seems gone.
    pub(super) fn open_window_for_tab(&self) -> Option<adw::TabView> {
        let factory = EMPTY_WINDOW.with_borrow(Clone::clone)?;
        let (w, h) = (self.window.width(), self.window.height());
        let size = (w > 0 && h > 0).then(|| ((w * 3 / 4).max(480), (h * 3 / 4).max(360)));
        factory(self.session, size)
    }
}
