//! Drag and drop, both ways, as in Chrome:
//!
//! - Into pages: files from the file manager (uploads), links, text and
//!   HTML from other apps. The data is read when the drag enters (as GTK's
//!   own `preload` does), so the page sees `dragenter`/`dragover` with it,
//!   and decides what happens (`update_drag_cursor`).
//! - Out of pages: what a page starts dragging (a link, an image, selected
//!   text, a `draggable` element) becomes a real drag with the page's image,
//!   offering the link, text and HTML to other apps.
//! - Within the browser: a page's drag that comes back into a page (the
//!   same one: sortable lists, or another tab) carries the page's own drag
//!   data, custom `dataTransfer` types included.

use std::cell::{Cell, RefCell};

use cef::{DragData, DragOperationsMask, ImplBinaryValue, ImplBrowserHost, ImplDragData, ImplImage};
use gtk::prelude::*;
use gtk::subclass::prelude::ObjectSubclassIsExt;
use gtk::{gdk, glib};

use crate::webview::WebView;

/// Offered by our own drags, so a drag of only custom data (nothing other
/// apps could take) still enters our pages.
const OWN: &str = "application/x-surf-page-drag";

const COPY: u32 = 1;
const LINK: u32 = 2;
const MOVE: u32 = 16;

thread_local! {
    /// The page drag under way: its data, for drops back into a page.
    static SOURCE: RefCell<Option<(DragData, gdk::Drag)>> = const { RefCell::new(None) };
}

/// One view's drop state.
#[derive(Default)]
pub(crate) struct Target {
    /// The drop over the view, and whether CEF has been told it entered.
    drop: RefCell<Option<gdk::Drop>>,
    entered: Cell<bool>,
    /// Each drag that enters, so a late read of a left one is ignored.
    generation: Cell<u64>,
    pos: Cell<(f64, f64)>,
    /// What the page said it would do with it (`update_drag_cursor`).
    op: Cell<Option<u32>>,
    /// Dropped before its data was read: drop when it is.
    drop_pending: Cell<bool>,
}

fn mask(bits: u32) -> DragOperationsMask {
    DragOperationsMask::from(cef::sys::cef_drag_operations_mask_t(bits))
}

fn bits(mask: DragOperationsMask) -> u32 {
    mask.as_ref().0
}

fn to_cef(actions: gdk::DragAction) -> u32 {
    let mut m = 0;
    if actions.contains(gdk::DragAction::COPY) {
        m |= COPY;
    }
    if actions.contains(gdk::DragAction::LINK) {
        m |= LINK;
    }
    if actions.contains(gdk::DragAction::MOVE) {
        m |= MOVE;
    }
    if m == 0 { COPY } else { m }
}

/// The one action a CEF operation is (COPY first, as Chromium prefers).
fn to_action(op: u32) -> gdk::DragAction {
    if op & COPY != 0 {
        gdk::DragAction::COPY
    } else if op & MOVE != 0 {
        gdk::DragAction::MOVE
    } else if op & LINK != 0 {
        gdk::DragAction::LINK
    } else {
        gdk::DragAction::empty()
    }
}

fn to_actions(op: u32) -> gdk::DragAction {
    let mut a = gdk::DragAction::empty();
    if op & COPY != 0 {
        a |= gdk::DragAction::COPY;
    }
    if op & MOVE != 0 {
        a |= gdk::DragAction::MOVE;
    }
    if op & LINK != 0 {
        a |= gdk::DragAction::LINK;
    }
    a
}

/// `https://…` text on one line: also a link (a bookmark's address, an
/// address bar's text), which pages navigate to when dropped, as Chrome.
fn as_link(text: &str) -> Option<&str> {
    let t = text.trim();
    (!t.contains(char::is_whitespace) && (t.starts_with("https://") || t.starts_with("http://"))).then_some(t)
}

fn html_text(bytes: &[u8]) -> String {
    // Firefox and some others send UTF-16 with a byte order mark.
    if let [0xff, 0xfe, rest @ ..] = bytes {
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

async fn read_bytes(drop: &gdk::Drop, mime: &str) -> Option<Vec<u8>> {
    let (stream, _) = drop.read_future(&[mime], glib::Priority::DEFAULT).await.ok()?;
    let mut out = Vec::new();
    loop {
        let chunk = stream.read_bytes_future(64 * 1024, glib::Priority::DEFAULT).await.ok()?;
        if chunk.is_empty() {
            break;
        }
        out.extend_from_slice(&chunk);
        if out.len() > 16 << 20 {
            break;
        }
    }
    Some(out)
}

/// What another app drags, as CEF drag data.
async fn read(drop: &gdk::Drop) -> Option<DragData> {
    let formats = drop.formats();
    let data = cef::drag_data_create()?;
    let mut any = false;
    let mut has_files = false;
    if formats.contains_type(gdk::FileList::static_type()) {
        let files = drop
            .read_value_future(gdk::FileList::static_type(), glib::Priority::DEFAULT)
            .await
            .ok()
            .and_then(|v| v.get::<gdk::FileList>().ok())
            .map(|l| l.files())
            .unwrap_or_default();
        for file in files {
            match file.path() {
                Some(path) => {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    data.add_file(Some(&path.to_string_lossy().as_ref().into()), Some(&name.as_str().into()));
                    has_files = true;
                }
                None if !any => data.set_link_url(Some(&file.uri().as_str().into())),
                None => {}
            }
            any = true;
        }
    }
    // files come with their names as text too: Chrome gives pages only the files
    if !has_files && formats.contains_type(String::static_type()) {
        let text = drop
            .read_value_future(String::static_type(), glib::Priority::DEFAULT)
            .await
            .ok()
            .and_then(|v| v.get::<String>().ok());
        if let Some(text) = text.filter(|t| !t.is_empty()) {
            if !any && let Some(link) = as_link(&text) {
                data.set_link_url(Some(&link.into()));
            }
            data.set_fragment_text(Some(&text.as_str().into()));
            any = true;
        }
    }
    if formats.contain_mime_type("text/html")
        && let Some(html) = read_bytes(drop, "text/html").await
    {
        data.set_fragment_html(Some(&html_text(&html).as_str().into()));
        any = true;
    }
    any.then_some(data)
}

impl WebView {
    pub(crate) fn connect_drop(&self) {
        let formats = gdk::ContentFormats::builder()
            .add_type(gdk::FileList::static_type())
            .add_type(String::static_type())
            .add_mime_type("text/uri-list")
            .add_mime_type("text/plain")
            .add_mime_type("text/plain;charset=utf-8")
            .add_mime_type("text/html")
            .add_mime_type(OWN)
            .build();
        let target = gtk::DropTargetAsync::new(
            Some(formats),
            gdk::DragAction::COPY | gdk::DragAction::MOVE | gdk::DragAction::LINK,
        );
        let weak = self.downgrade();
        target.connect_drag_enter(move |_, drop, x, y| {
            weak.upgrade().map_or(gdk::DragAction::empty(), |v| v.drag_enter(drop, x, y))
        });
        let weak = self.downgrade();
        target.connect_drag_motion(move |_, drop, x, y| {
            weak.upgrade().map_or(gdk::DragAction::empty(), |v| v.drag_motion(drop, x, y))
        });
        let weak = self.downgrade();
        target.connect_drag_leave(move |_, _| {
            if let Some(v) = weak.upgrade() {
                v.drag_leave();
            }
        });
        let weak = self.downgrade();
        target.connect_drop(move |_, drop, x, y| weak.upgrade().is_some_and(|v| v.drag_drop(drop, x, y)));
        self.add_controller(target);
    }

    fn target(&self) -> &Target {
        &self.imp().dnd
    }

    fn cef_event(&self, (x, y): (f64, f64)) -> cef::MouseEvent {
        cef::MouseEvent { x: x as i32, y: y as i32, modifiers: 0 }
    }

    /// The action shown while over the page: what it said, copy until then.
    fn shown_action(&self, drop: &gdk::Drop) -> gdk::DragAction {
        let op = self.target().op.get().unwrap_or(COPY);
        let action = to_action(op & to_cef(drop.actions()));
        if action.is_empty() && self.target().op.get().is_none() { gdk::DragAction::COPY } else { action }
    }

    fn drag_enter(&self, drop: &gdk::Drop, x: f64, y: f64) -> gdk::DragAction {
        let t = self.target();
        let generation = t.generation.get() + 1;
        t.generation.set(generation);
        t.entered.set(false);
        t.drop_pending.set(false);
        t.op.set(None);
        t.pos.set((x, y));
        *t.drop.borrow_mut() = Some(drop.clone());
        // our own page's drag: its data as it is
        let own = SOURCE.with_borrow(|s| {
            s.as_ref().filter(|(_, d)| drop.drag().as_ref() == Some(d)).map(|(data, _)| Clone::clone(data))
        });
        if let Some(data) = own {
            self.enter_cef(data, drop);
        } else {
            let (weak, drop) = (self.downgrade(), drop.clone());
            glib::MainContext::default().spawn_local(async move {
                let data = read(&drop).await;
                let Some(view) = weak.upgrade() else { return };
                if view.target().generation.get() != generation {
                    return;
                }
                match data {
                    Some(data) => view.enter_cef(data, &drop),
                    None if view.target().drop_pending.get() => drop.finish(gdk::DragAction::empty()),
                    None => {}
                }
            });
        }
        self.shown_action(drop)
    }

    fn enter_cef(&self, mut data: DragData, drop: &gdk::Drop) {
        let Some(host) = self.host() else { return };
        let t = self.target();
        let allowed = mask(to_cef(drop.actions()));
        host.drag_target_drag_enter(Some(&mut data), Some(&self.cef_event(t.pos.get())), allowed);
        host.drag_target_drag_over(Some(&self.cef_event(t.pos.get())), allowed);
        t.entered.set(true);
        if t.drop_pending.replace(false) {
            self.drop_now(drop);
        }
    }

    fn drag_motion(&self, drop: &gdk::Drop, x: f64, y: f64) -> gdk::DragAction {
        let t = self.target();
        t.pos.set((x, y));
        if t.entered.get()
            && let Some(host) = self.host()
        {
            host.drag_target_drag_over(Some(&self.cef_event((x, y))), mask(to_cef(drop.actions())));
        }
        self.shown_action(drop)
    }

    fn drag_leave(&self) {
        let t = self.target();
        if t.drop_pending.get() {
            // GTK leaves before the drop's data is read: the drop still comes
            return;
        }
        t.generation.set(t.generation.get() + 1);
        t.drop.borrow_mut().take();
        if t.entered.replace(false)
            && let Some(host) = self.host()
        {
            host.drag_target_drag_leave();
        }
    }

    fn drag_drop(&self, drop: &gdk::Drop, x: f64, y: f64) -> bool {
        let t = self.target();
        t.pos.set((x, y));
        if t.entered.get() {
            self.drop_now(drop);
        } else {
            // the data is still being read
            t.drop_pending.set(true);
        }
        true
    }

    fn drop_now(&self, drop: &gdk::Drop) {
        let t = self.target();
        let Some(host) = self.host() else { return drop.finish(gdk::DragAction::empty()) };
        let event = self.cef_event(t.pos.get());
        host.drag_target_drag_over(Some(&event), mask(to_cef(drop.actions())));
        host.drag_target_drop(Some(&event));
        t.entered.set(false);
        t.drop.borrow_mut().take();
        t.generation.set(t.generation.get() + 1);
        drop.finish(self.shown_action(drop));
    }

    /// The page said what a drop would do (`update_drag_cursor`).
    pub(crate) fn drag_operation(&self, op: DragOperationsMask) {
        let t = self.target();
        t.op.set(Some(bits(op)));
        if let Some(drop) = t.drop.borrow().as_ref() {
            let action = self.shown_action(drop);
            drop.status(action, action);
        }
    }

    /// The page starts dragging (`start_dragging`): a drag of the system's,
    /// false when there is none to start (CEF then cancels it).
    pub(crate) fn start_drag(&self, data: &DragData, ops: DragOperationsMask, x: i32, y: i32) -> bool {
        let Some(surface) = self.native().and_then(|n| n.surface()) else { return false };
        let Some(device) = WidgetExt::display(self).default_seat().and_then(|s| s.pointer()) else { return false };
        let provider = content(data);
        let mut actions = to_actions(bits(ops));
        if actions.is_empty() {
            actions = gdk::DragAction::COPY | gdk::DragAction::MOVE;
        }
        // from the pointer to where the drag started, as GtkDragSource
        let (px, py) = self.imp().pointer.get();
        let (dx, dy) = (x as f64 - px, y as f64 - py);
        let Some(drag) = gdk::Drag::begin(&surface, &device, &provider, actions, dx, dy) else {
            log::debug!("page drag: no drag to start");
            return false;
        };
        if let Some(texture) = drag_image(data) {
            let hot = data.image_hotspot();
            gtk::DragIcon::set_from_paintable(&drag, &texture, hot.x, hot.y);
        }
        log::debug!("page drag: started, {:?}", actions);
        SOURCE.with_borrow_mut(|s| *s = Some((Clone::clone(data), drag.clone())));
        let done = {
            let weak = self.downgrade();
            move |drag: &gdk::Drag, action: gdk::DragAction| {
                SOURCE.with_borrow_mut(|s| {
                    if s.as_ref().is_some_and(|(_, d)| d == drag) {
                        *s = None;
                    }
                });
                log::debug!("page drag: ended, {:?}", action);
                let Some(view) = weak.upgrade() else { return };
                let Some(host) = view.host() else { return };
                let (px, py) = view.imp().pointer.get();
                let op = if action.is_empty() { 0 } else { to_cef(action) };
                host.drag_source_ended_at(px as i32, py as i32, mask(op));
                host.drag_source_system_drag_ended();
            }
        };
        let finished = done.clone();
        drag.connect_dnd_finished(move |d| finished(d, d.selected_action()));
        drag.connect_cancel(move |d, _| done(d, gdk::DragAction::empty()));
        true
    }
}

/// What other apps get from a page's drag.
fn content(data: &DragData) -> gdk::ContentProvider {
    let link = cef::CefString::from(&data.link_url()).to_string();
    let text = cef::CefString::from(&data.fragment_text()).to_string();
    let html = cef::CefString::from(&data.fragment_html()).to_string();
    let mut providers = vec![gdk::ContentProvider::for_bytes(OWN, &glib::Bytes::from_static(b""))];
    if !link.is_empty() {
        providers
            .push(gdk::ContentProvider::for_bytes("text/uri-list", &glib::Bytes::from_owned(format!("{link}\r\n"))));
    }
    let plain = if text.is_empty() { link } else { text };
    if !plain.is_empty() {
        providers.push(gdk::ContentProvider::for_value(&plain.to_value()));
    }
    if !html.is_empty() {
        providers.push(gdk::ContentProvider::for_bytes("text/html", &glib::Bytes::from_owned(html.into_bytes())));
    }
    gdk::ContentProvider::new_union(&providers)
}

/// The page's picture of what is dragged.
fn drag_image(data: &DragData) -> Option<gdk::Texture> {
    if data.has_image() == 0 {
        return None;
    }
    let image = data.image()?;
    let (mut w, mut h) = (0, 0);
    let png = image.as_png(1.0, 1, Some(&mut w), Some(&mut h))?;
    let mut bytes = vec![0u8; png.size()];
    png.data(Some(&mut bytes), 0);
    gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)).ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn dropped_html() {
        assert_eq!(super::html_text("<b>é".as_bytes()), "<b>é");
        assert_eq!(super::html_text(&[0xff, 0xfe, b'<', 0, b'b', 0]), "<b");
    }

    #[test]
    fn all_operations() {
        use gtk::gdk::DragAction as A;
        assert_eq!(super::to_actions(super::COPY | super::MOVE | super::LINK), A::COPY | A::MOVE | A::LINK);
        assert_eq!(super::to_actions(0), A::empty());
        assert_eq!(super::to_action(super::COPY | super::MOVE), A::COPY);
        assert_eq!(super::to_action(super::LINK), A::LINK);
        assert_eq!(super::to_action(0), A::empty());
    }

    #[test]
    fn links_in_text() {
        assert_eq!(super::as_link(" https://example.com/a\n"), Some("https://example.com/a"));
        assert_eq!(super::as_link("see https://example.com"), None);
        assert_eq!(super::as_link("file:///etc/passwd"), None);
    }

    #[test]
    fn operations() {
        use gtk::gdk::DragAction as A;
        assert_eq!(super::to_cef(A::COPY | A::MOVE), super::COPY | super::MOVE);
        assert_eq!(super::to_action(super::MOVE | super::LINK), A::MOVE);
        assert_eq!(super::to_cef(A::empty()), super::COPY);
    }

    #[test]
    fn utf16_html() {
        assert_eq!(super::html_text(&[0xff, 0xfe, b'<', 0, b'b', 0, b'>', 0]), "<b>");
        assert_eq!(super::html_text(b"<i>"), "<i>");
    }
}
