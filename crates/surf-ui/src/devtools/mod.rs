//! The browser's own DevTools, in GTK and libadwaita (not Chrome's web
//! front end): Elements, Console, Sources, Network, Performance, Memory,
//! Application, Device, Animations, Coverage and Audit, and the panels of extensions; docked beside
//! the page as in Chrome, one per tab. They speak the Chrome DevTools
//! Protocol to the page (`surf_engine::DevTools`), and to its frames of other
//! sites and its workers, which have sessions of their own (`page`).

mod animations;
mod audit;
mod code;
mod console;
mod console_selection;
mod coverage;
mod details;
mod device;
mod edits;
mod elements;
mod extension_panels;
mod heap;
mod memory;
mod network;
mod page;
mod pauses;
mod performance;
mod remote;
mod source_map;
mod sources;
mod storage;
mod styles;
mod tabs;
mod timeline;
mod trace;

use std::cell::RefCell;
use std::mem::ManuallyDrop;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use page::Page;
use serde_json::{Value, json};
use surf_engine::{ListenerId, WebView};

/// Width the panel opens with.
const WIDTH: i32 = 520;
/// The least it can have.
const NARROWEST: i32 = 320;

/// How DevTools is asked for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Open {
    /// F12, Ctrl+Shift+I, the menu: open it, or close it when open.
    Toggle,
    /// Ctrl+Shift+J: the Console.
    Console,
    /// Ctrl+Shift+C: pick an element in the page.
    Pick,
    /// The page's menu: "Inspect" the element at this point of the view.
    InspectAt(i32, i32),
}

/// Shows a line and column (from 0) of the script at a URL in Sources.
type OpenSource = Rc<dyn Fn(&str, u32, u32)>;

struct Panel {
    root: adw::ToolbarView,
    stack: adw::ViewStack,
    page: Rc<Page>,
    listener: ListenerId,
    elements: Rc<elements::Elements>,
    /// Kept here: what tells it of the element holds it weakly.
    _details: Rc<details::Details>,
    console: Rc<console::Console>,
    network: Rc<network::Network>,
    sources: Rc<sources::Sources>,
    storage: Rc<storage::Storage>,
    performance: Rc<performance::Performance>,
    memory: Rc<memory::Memory>,
    device: Rc<device::Emulation>,
    audit: Rc<audit::Audit>,
    animations: Rc<animations::Animations>,
    coverage: Rc<coverage::Coverage>,
    extensions: Rc<extension_panels::Extensions>,
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.page.session.disconnect(self.listener);
        // nothing left highlighted or picking in the page
        self.page.send_documents("Overlay.setInspectMode", json!({ "mode": "none", "highlightConfig": {} }));
        self.page.send_documents("Overlay.hideHighlight", json!({}));
        self.device.forget();
        self.performance.forget();
        self.sources.forget();
        self.animations.forget();
        self.coverage.forget();
        // Off again: the page would go on keeping its requests for nobody,
        // and the console tells what was logged before only when it is
        // turned on.
        // (the debugger first: a paused page goes on)
        for domain in LATER.iter().chain(DOMAINS.iter().rev()) {
            self.page.send_documents(&format!("{domain}.disable"), json!({}));
        }
    }
}

/// What the panels listen to. (DOM before CSS, which needs it.)
const DOMAINS: [&str; 7] = ["Page", "DOM", "CSS", "Overlay", "Runtime", "Log", "Network"];

/// Turned on by the panels that need them, when they are looked at: a page
/// runs slower with a debugger, and stops at its `debugger` statements.
const LATER: [&str; 7] =
    ["Debugger", "Animation", "HeapProfiler", "Performance", "DOMStorage", "ServiceWorker", "Audits"];

/// A tab's dock and its panel.
type Docked = (glib::WeakRef<gtk::Paned>, Rc<Panel>);

thread_local! {
    /// The open panels: each tab's dock and its panel.
    /// (Never dropped when Surf ends: closing them needs what is gone then.)
    static PANELS: RefCell<ManuallyDrop<Vec<Docked>>> =
        const { RefCell::new(ManuallyDrop::new(Vec::new())) };
}

fn style() {
    static STYLED: std::sync::Once = std::sync::Once::new();
    STYLED.call_once(|| {
        crate::ui::style(
            ".devtools-console row.error-row { background: alpha(@error_color, 0.08); color: @error_color; }
             .devtools-console row.warning-row { background: alpha(@warning_color, 0.1); }
             .devtools-console row:selected { background: alpha(@accent_bg_color, 0.25); }
             .devtools-console row { border-bottom: 1px solid alpha(currentColor, 0.06); }
             .devtools-network row { min-height: 0; padding: 0; } .devtools-network .error { color: @error_color; }
             .devtools-prompt { border-radius: 0; box-shadow: none; }
             .devtools-rule { padding: 0; }
             .devtools-declaration { min-height: 0; min-width: 0; padding: 0 3px; font-weight: normal; }
             .devtools-rule check { min-width: 10px; min-height: 10px; padding: 1px; -gtk-icon-size: 10px; }
             .devtools-side > button { min-width: 0; padding-left: 12px; padding-right: 12px; }
             .devtools-tab { padding: 0 6px; min-width: 20px; }
             .devtools-code { font-size: 0.9em; }
             .devtools-elements row { min-height: 0; padding-top: 1px; padding-bottom: 1px; }",
        );
    });
}

/// Two parts of a panel above each other, the upper one with `percent` of the
/// height to begin with.
fn split(top: &impl IsA<gtk::Widget>, bottom: &impl IsA<gtk::Widget>, percent: i32) -> gtk::Paned {
    let paned = gtk::Paned::builder()
        .orientation(gtk::Orientation::Vertical)
        .start_child(top)
        .end_child(bottom)
        .shrink_end_child(false)
        .vexpand(true)
        .build();
    let placed = std::cell::Cell::new(false);
    paned.connect_map(move |p| {
        // (its height, once it has one; after that it is the user's)
        let height = p.height();
        if height > 0 && !placed.replace(true) {
            p.set_position(height * percent / 100);
        }
    });
    paned
}

/// A row of buttons that is scrolled when it does not fit: the window may be
/// narrow.
fn row(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        .child(child)
        .hscrollbar_policy(gtk::PolicyType::External)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(true)
        .build()
}

/// Tells what a widget is that shows something else (its choice), in its
/// tooltip and to screen readers.
fn name(widget: &(impl IsA<gtk::Widget> + IsA<gtk::Accessible>), name: &str) {
    widget.set_tooltip_text(Some(name));
    widget.update_property(&[gtk::accessible::Property::Label(name)]);
}

/// A text to read and copy.
fn text_view(text: &str) -> gtk::TextView {
    let view = gtk::TextView::builder()
        .editable(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .left_margin(6)
        .right_margin(6)
        .top_margin(6)
        .bottom_margin(6)
        .build();
    view.buffer().set_text(&network::broken_up(text));
    view
}

/// What a part of a panel is about.
fn heading(text: &str) -> gtk::Label {
    gtk::Label::builder().label(text).xalign(0.0).css_classes(["heading"]).build()
}

/// What stands in the middle of an empty part of a panel.
fn nothing(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .wrap(true)
        .justify(gtk::Justification::Center)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .margin_top(24)
        .margin_bottom(24)
        .margin_start(12)
        .margin_end(12)
        .css_classes(["dim-label"])
        .can_target(false)
        .build()
}

/// What a boxed list shows in place of rows.
fn no_rows(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .xalign(0.0)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .css_classes(["dim-label"])
        .build()
}

/// Empties a list. (Its `remove_all` takes the text away as well that it
/// shows when there is nothing in it.)
fn empty(list: &gtk::ListBox) {
    while let Some(row) = list.row_at_index(0) {
        list.remove(&row);
    }
}

/// Asks where to, and writes a file.
fn save_file(root: &gtk::Box, name: &str, bytes: Vec<u8>) {
    let dialog = gtk::FileDialog::builder().title("Save").modal(true).initial_name(name).build();
    let window = root.root().and_downcast::<gtk::Window>();
    let parent = window.clone();
    dialog.save(window.as_ref(), gio::Cancellable::NONE, move |file| {
        let Some(path) = file.ok().and_then(|f| f.path()) else { return };
        glib::spawn_future_local(async move {
            if let Ok(Err(e)) = gio::spawn_blocking(move || std::fs::write(path, bytes)).await {
                let alert = adw::AlertDialog::new(Some("Could Not Save the File"), Some(&e.to_string()));
                alert.add_response("close", "Close");
                alert.present(parent.as_ref());
            }
        });
    });
}

fn panel_of(dock: &gtk::Paned) -> Option<Rc<Panel>> {
    PANELS.with_borrow_mut(|p| {
        p.retain(|(d, _)| d.upgrade().is_some());
        p.iter().find(|(d, _)| d.upgrade().as_ref() == Some(dock)).map(|(_, p)| p.clone())
    })
}

/// Ends the panel of a dock, and those whose dock is gone.
fn forget(dock: &gtk::Paned) {
    let gone: Vec<_> =
        PANELS.with_borrow_mut(|p| p.extract_if(.., |(d, _)| d.upgrade().is_none_or(|d| d == *dock)).collect());
    drop(gone);
}

fn close(dock: &gtk::Paned) {
    forget(dock);
    dock.set_end_child(None::<&gtk::Widget>);
}

/// Shows DevTools for the tab's `view` in its `dock` (the tab's paned).
pub fn show(dock: &gtk::Paned, view: &WebView, how: Open) {
    let panel = match panel_of(dock) {
        Some(panel) => {
            if how == Open::Toggle {
                return close(dock);
            }
            panel
        }
        None => {
            let Some(panel) = Panel::new(view, dock) else { return };
            PANELS.with_borrow_mut(|p| p.push((dock.downgrade(), panel.clone())));
            dock.set_end_child(Some(&panel.root));
            dock.connect_destroy(forget);
            let width = dock.width();
            if width > WIDTH * 2 {
                dock.set_position(width - WIDTH);
            } else if width > 0 {
                dock.set_position(width / 2);
            }
            panel
        }
    };
    match how {
        Open::Toggle => {}
        Open::Console => {
            panel.stack.set_visible_child_name("console");
            panel.console.entry.grab_focus();
        }
        Open::Pick => {
            panel.stack.set_visible_child_name("elements");
            panel.elements.picker.set_active(true);
        }
        Open::InspectAt(x, y) => {
            panel.stack.set_visible_child_name("elements");
            // the view's pixels are the page's CSS pixels at 100 %
            // (smaller when a device does not fit)
            let zoom = view.zoom_percent().max(1) as f64 / 100.0 * panel.device.scale();
            panel.elements.inspect_at((x as f64 / zoom) as i32, (y as f64 / zoom) as i32);
        }
    }
}

/// An extension stopped: its panels go.
pub(crate) fn extensions_changed() {
    let panels: Vec<Rc<Panel>> = PANELS.with_borrow(|p| p.iter().map(|(_, p)| p.clone()).collect());
    panels.iter().for_each(|p| p.extensions.follow());
}

impl Panel {
    fn new(view: &WebView, dock: &gtk::Paned) -> Option<Rc<Self>> {
        style();
        let page = Page::new(view.devtools()?);
        let reload = || {
            let v = view.downgrade();
            move || {
                if let Some(v) = v.upgrade() {
                    v.reload();
                }
            }
        };
        let elements = elements::Elements::new(page.clone());
        let details = details::Details::new(&elements);
        let console = console::Console::new(page.clone());
        let network = network::Network::new(page.clone(), reload());
        let sources = sources::Sources::new(page.clone(), reload());
        let performance = performance::Performance::new(page.clone(), reload());
        let memory = memory::Memory::new(page.clone());
        let storage = storage::Storage::new(page.clone());
        let device = device::Emulation::new(page.clone(), Some(view), reload());
        let audit = audit::Audit::new(page.clone(), reload());
        let animations = animations::Animations::new(page.clone());
        let coverage = coverage::Coverage::new(page.clone(), reload());
        let stack = adw::ViewStack::new();
        let all: [(&gtk::Box, &str, &str, &str); 11] = [
            (&elements.root, "elements", "Elements", "view-list-symbolic"),
            (&console.root, "console", "Console", "utilities-terminal-symbolic"),
            (&network.root, "network", "Network", "network-transmit-receive-symbolic"),
            (&sources.root, "sources", "Sources", "text-x-generic-symbolic"),
            (&performance.root, "performance", "Performance", "power-profile-performance-symbolic"),
            (&memory.root, "memory", "Memory", "drive-harddisk-solidstate-symbolic"),
            (&storage.root, "storage", "Application", "folder-symbolic"),
            (&device.root, "device", "Device", "phone-symbolic"),
            (&animations.root, "animations", "Animations", "media-playback-start-symbolic"),
            (&coverage.root, "coverage", "Coverage", "view-reveal-symbolic"),
            (&audit.root, "audit", "Audit", "object-select-symbolic"),
        ];
        for (root, name, title, icon) in all {
            stack.add_titled_with_icon(root, Some(name), title, icon);
        }
        let (weak_stack, weak) = (stack.downgrade(), Rc::downgrade(&sources));
        let open_source: OpenSource = Rc::new(move |url, line, column| {
            if let (Some(stack), Some(sources)) = (weak_stack.upgrade(), weak.upgrade()) {
                sources.open(url, line, column);
                stack.set_visible_child_name("sources");
            }
        });
        *console.open_source.borrow_mut() = Some(open_source.clone());
        *performance.open_source.borrow_mut() = Some(open_source.clone());
        let (weak_stack, c) = (stack.downgrade(), Rc::downgrade(&console));
        *sources.on_pause.borrow_mut() = Some(Box::new(move |frame| {
            if let (Some(stack), Some(c)) = (weak_stack.upgrade(), c.upgrade()) {
                let stops = frame.is_some();
                let paused = c.frame.replace(frame).is_some();
                // (once: the console is there to be used meanwhile)
                if stops && !paused {
                    stack.set_visible_child_name("sources");
                }
            }
        }));
        let d = Rc::downgrade(&device);
        *audit.phone.borrow_mut() = Some(Box::new(move || d.upgrade().is_some_and(|d| d.is_mobile())));
        let (weak_stack, e) = (stack.downgrade(), Rc::downgrade(&elements));
        *audit.reveal.borrow_mut() = Some(Box::new(move |session, object| {
            let (weak_stack, e, from) = (weak_stack.clone(), e.clone(), session.clone());
            session.call("DOM.describeNode", json!({ "objectId": object["objectId"] }), move |r| {
                let node = r.ok().and_then(|r| r["node"]["backendNodeId"].as_i64());
                if let (Some(stack), Some(e), Some(node)) = (weak_stack.upgrade(), e.upgrade(), node) {
                    stack.set_visible_child_name("elements");
                    e.reveal_backend(&from, node);
                }
            });
        }));
        let (weak_stack, e) = (stack.downgrade(), Rc::downgrade(&elements));
        *animations.reveal.borrow_mut() = Some(Rc::new(move |session, node| {
            if let (Some(stack), Some(e)) = (weak_stack.upgrade(), e.upgrade()) {
                stack.set_visible_child_name("elements");
                e.reveal_backend(session, node);
            }
        }));
        let s = Rc::downgrade(&sources);
        *elements.on_break.borrow_mut() = Some(Box::new(move |session, node, change, name| {
            if let Some(s) = s.upgrade() {
                s.pause_on_element(session, node, change, name);
            }
        }));
        let (weak_stack, s, c) = (stack.downgrade(), Rc::downgrade(&sources), Rc::downgrade(&coverage));
        *coverage.show.borrow_mut() = Some(Box::new(move |url| {
            if let (Some(stack), Some(s), Some(c)) = (weak_stack.upgrade(), s.upgrade(), c.upgrade()) {
                stack.set_visible_child_name("sources");
                s.show_unused(url, c.unused(url));
            }
        }));
        let extensions =
            extension_panels::Extensions::new(view, page.clone(), &stack, &elements, &network, open_source);
        let tabs = row(&tabs::new(&stack));
        tabs.set_hexpand(true);
        let close_button = crate::ui::icon_button("window-close-symbolic", "Close DevTools (F12)");
        close_button.add_css_class("flat");
        let header =
            gtk::Box::builder().spacing(6).margin_start(6).margin_end(6).margin_top(6).margin_bottom(6).build();
        header.append(&tabs);
        header.append(&close_button);
        let root = adw::ToolbarView::builder().content(&stack).width_request(NARROWEST).build();
        root.add_top_bar(&header);
        let d = dock.downgrade();
        close_button.connect_clicked(move |_| {
            if let Some(d) = d.upgrade() {
                close(&d);
            }
        });

        let panel = Rc::new_cyclic(|me: &std::rc::Weak<Self>| {
            let me = me.clone();
            let listener = page.session.connect_any_event(move |from, method, params| {
                if let Some(panel) = me.upgrade() {
                    panel.on_event(from, method, params);
                }
            });
            Self {
                root,
                stack,
                page,
                listener,
                elements,
                _details: details,
                console,
                network,
                sources,
                storage,
                performance,
                memory,
                device,
                audit,
                animations,
                coverage,
                extensions,
            }
        });
        for domain in DOMAINS {
            panel.page.session.send(&format!("{domain}.enable"), json!({}));
        }
        panel.page.session.follow_frames();
        panel.elements.load_document();
        panel.extensions.follow();
        Some(panel)
    }

    /// An event of the page, or of a frame of another site or a worker
    /// (`from`: its session).
    fn on_event(&self, from: Option<&str>, method: &str, p: &Value) {
        match method {
            "Target.attachedToTarget" => return self.attached(p),
            "Target.detachedFromTarget" => return self.detached(p["sessionId"].as_str().unwrap_or("")),
            _ => {}
        }
        // (one that is gone, or whose kind is not shown)
        let Some(session) = self.page.of(from) else { return };
        let worker = from.is_some_and(|id| self.page.frames().iter().any(|f| f.worker && f.session.id() == Some(id)));
        if self.page.on_event(from, method, p) {
            self.console.show_places();
        }
        match method.split('.').next().unwrap_or("") {
            "CSS" => {
                self.elements.on_event(&session, method, p);
                self.sources.on_event(&session, method, p);
                self.coverage.on_event(&session, method, p);
            }
            "DOM" | "Overlay" => self.elements.on_event(&session, method, p),
            "Animation" => self.animations.on_event(&session, method, p),
            "Fetch" => self.sources.on_event(&session, method, p),
            "Runtime" | "Log" => {
                // (the page's log has what its workers say)
                if !worker {
                    self.console.on_event(&session, method, p);
                }
                self.sources.on_event(&session, method, p);
                self.coverage.on_event(&session, method, p);
            }
            "Debugger" => self.sources.on_event(&session, method, p),
            "DOMStorage" | "ServiceWorker" => self.storage.on_event(method, p),
            "HeapProfiler" => self.memory.on_event(method, p),
            "Tracing" => self.performance.on_event(method, p),
            "Audits" => self.audit.on_event(method, p),
            "Network" => self.network.on_event(&session, method, p),
            "Page" if from.is_none() => self.page_event(method, p),
            _ => {}
        }
    }

    fn page_event(&self, method: &str, p: &Value) {
        match method {
            "Page.loadEventFired" => {
                self.performance.loaded();
                self.audit.loaded();
                self.sources.loaded();
            }
            // a new page in the tab (not a frame in it): new lists
            "Page.frameNavigated" if p["frame"].get("parentId").is_none() => {
                self.console.clear();
                self.network.navigated(p["frame"]["loaderId"].as_str().unwrap_or(""));
                self.storage.on_event(method, p);
                self.audit.navigated();
                self.animations.clear();
                self.coverage.navigated();
                self.extensions.navigated(p["frame"]["url"].as_str().unwrap_or(""));
            }
            _ => {}
        }
    }

    /// A frame of another site, or a worker.
    fn attached(&self, p: &Value) {
        // (it waits: nothing it does is missed)
        let id = p["sessionId"].as_str().unwrap_or("");
        let go = || self.page.session.child(id).send("Runtime.runIfWaitingForDebugger", json!({}));
        let Some(frame) = self.page.attached(p) else { return go() };
        let domains: &[&str] = if frame.worker { &["Network"] } else { &DOMAINS };
        for domain in domains {
            frame.session.send(&format!("{domain}.enable"), json!({}));
        }
        // (it may have some of its own)
        frame.session.follow_frames();
        self.sources.attached(&frame);
        self.elements.attached(&frame);
        self.network.attached(&frame);
        self.memory.attached(&frame);
        self.device.attached(&frame);
        self.animations.attached(&frame);
        self.coverage.attached(&frame);
        self.storage.frames_changed();
        if self.audit.root.is_mapped() && !frame.worker {
            frame.session.send("Audits.enable", json!({}));
        }
        go();
    }

    fn detached(&self, id: &str) {
        let Some(at) = self.page.frames().iter().position(|f| f.session.id() == Some(id)) else { return };
        let Some(frame) = self.page.detached(id) else { return };
        self.memory.detached(at);
        self.sources.detached(&frame);
        self.elements.detached(&frame);
        self.coverage.detached(&frame);
        self.storage.frames_changed();
        self.console.show_places();
    }
}

#[cfg(test)]
mod tests {
    use surf_engine::DevTools;

    use super::*;

    #[gtk::test]
    fn an_empty_list_says_so() {
        let (list, says) = (gtk::ListBox::new(), gtk::Label::new(None));
        list.set_placeholder(Some(&says));
        list.append(&gtk::Label::new(None));
        empty(&list);
        assert!(list.row_at_index(0).is_none() && says.parent().is_some());
    }

    #[gtk::test]
    fn the_panels_fit_a_narrow_window() {
        adw::init().unwrap();
        style();
        let page = Page::new(DevTools::without_page());
        let widths = [
            ("elements", elements::Elements::new(page.clone()).root.clone()),
            ("console", console::Console::new(page.clone()).root.clone()),
            ("network", network::Network::new(page.clone(), || {}).root.clone()),
            ("sources", sources::Sources::new(page.clone(), || {}).root.clone()),
            ("performance", performance::Performance::new(page.clone(), || {}).root.clone()),
            ("memory", memory::Memory::new(page.clone()).root.clone()),
            ("storage", storage::Storage::new(page.clone()).root.clone()),
            ("device", device::Emulation::new(page.clone(), None, || {}).root.clone()),
            ("animations", animations::Animations::new(page.clone()).root.clone()),
            ("coverage", coverage::Coverage::new(page.clone(), || {}).root.clone()),
            ("audit", audit::Audit::new(page, || {}).root.clone()),
        ]
        .map(|(name, root)| (name, root.measure(gtk::Orientation::Horizontal, -1).0));
        assert!(widths.iter().all(|(_, width)| *width <= NARROWEST), "{widths:?}");
    }
}
