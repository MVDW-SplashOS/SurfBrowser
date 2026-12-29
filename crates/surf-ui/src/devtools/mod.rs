//! The browser's own DevTools, in GTK and libadwaita (not Chrome's web
//! front end): Elements, Console, Sources, Network, Performance, Memory and
//! Application, docked beside the page as in Chrome, one per tab. They speak the Chrome DevTools Protocol to the page
//! (`surf_engine::DevTools`).

mod code;
mod console;
mod elements;
mod memory;
mod network;
mod performance;
mod remote;
mod sources;
mod storage;
mod styles;

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use serde_json::{Value, json};
use surf_engine::{DevTools, ListenerId, WebView};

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

/// Shows a line (from 0) of the script at a URL in Sources.
type OpenSource = Rc<dyn Fn(&str, u32)>;

struct Panel {
    root: adw::ToolbarView,
    stack: adw::ViewStack,
    session: Rc<DevTools>,
    listener: ListenerId,
    elements: Rc<elements::Elements>,
    console: Rc<console::Console>,
    /// Kept here: the event listener holds it weakly.
    _network: Rc<network::Network>,
    sources: Rc<sources::Sources>,
    _storage: Rc<storage::Storage>,
    _performance: Rc<performance::Performance>,
    _memory: Rc<memory::Memory>,
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.session.disconnect(self.listener);
        // nothing left highlighted or picking in the page
        self.session.send("Overlay.setInspectMode", json!({ "mode": "none", "highlightConfig": {} }));
        self.session.send("Overlay.hideHighlight", json!({}));
        self.sources.forget();
        // Off again: the page would go on keeping its requests for nobody,
        // and the console tells what was logged before only when it is
        // turned on.
        // (the debugger first: a paused page goes on)
        for domain in LATER.iter().chain(DOMAINS.iter().rev()) {
            self.session.send(&format!("{domain}.disable"), json!({}));
        }
    }
}

/// What the panels listen to. (DOM before CSS, which needs it.)
const DOMAINS: [&str; 7] = ["Page", "DOM", "CSS", "Overlay", "Runtime", "Log", "Network"];

/// Turned on by the panels that need them, when they are looked at: a page
/// runs slower with a debugger, and stops at its `debugger` statements.
const LATER: [&str; 6] = ["Debugger", "Profiler", "HeapProfiler", "Performance", "DOMStorage", "ServiceWorker"];

thread_local! {
    /// The open panels: each tab's dock and its panel.
    static PANELS: RefCell<Vec<(glib::WeakRef<gtk::Paned>, Rc<Panel>)>> = const { RefCell::new(Vec::new()) };
}

fn style() {
    static STYLED: std::sync::Once = std::sync::Once::new();
    STYLED.call_once(|| {
        crate::ui::style(
            ".devtools-console row.error-row { background: alpha(@error_color, 0.08); color: @error_color; }
             .devtools-console row.warning-row { background: alpha(@warning_color, 0.1); }
             .devtools-console row { border-bottom: 1px solid alpha(currentColor, 0.06); }
             .devtools-network row { min-height: 0; padding: 0; } .devtools-network .error { color: @error_color; }
             .devtools-prompt { border-radius: 0; box-shadow: none; }
             .devtools-rule { padding: 0; }
             .devtools-declaration { min-height: 0; min-width: 0; padding: 0 4px; font-weight: normal; }
             .devtools-rule check { min-width: 10px; min-height: 10px; padding: 1px; -gtk-icon-size: 10px; }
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
        .left_margin(8)
        .right_margin(8)
        .top_margin(6)
        .bottom_margin(6)
        .build();
    view.buffer().set_text(&network::broken_up(text));
    view
}

fn panel_of(dock: &gtk::Paned) -> Option<Rc<Panel>> {
    PANELS.with_borrow_mut(|p| {
        p.retain(|(d, _)| d.upgrade().is_some());
        p.iter().find(|(d, _)| d.upgrade().as_ref() == Some(dock)).map(|(_, p)| p.clone())
    })
}

fn close(dock: &gtk::Paned) {
    PANELS.with_borrow_mut(|p| p.retain(|(d, _)| d.upgrade().is_some_and(|d| d != *dock)));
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
            let zoom = view.zoom_percent().max(1) as f64 / 100.0;
            panel.elements.inspect_at((x as f64 / zoom) as i32, (y as f64 / zoom) as i32);
        }
    }
}

impl Panel {
    fn new(view: &WebView, dock: &gtk::Paned) -> Option<Rc<Self>> {
        style();
        let session = Rc::new(view.devtools()?);
        let elements = elements::Elements::new(session.clone());
        let console = console::Console::new(session.clone());
        let v = view.downgrade();
        let network = network::Network::new(session.clone(), move || {
            if let Some(v) = v.upgrade() {
                v.reload();
            }
        });
        let stack = adw::ViewStack::new();
        stack.add_titled_with_icon(&elements.root, Some("elements"), "Elements", "view-list-symbolic");
        stack.add_titled_with_icon(&console.root, Some("console"), "Console", "utilities-terminal-symbolic");
        stack.add_titled_with_icon(&network.root, Some("network"), "Network", "network-transmit-receive-symbolic");
        let sources = sources::Sources::new(session.clone());
        let performance = performance::Performance::new(session.clone());
        let memory = memory::Memory::new(session.clone());
        let storage = storage::Storage::new(session.clone());
        let more_panels: [(&gtk::Box, &str, &str, &str); 4] = [
            (&sources.root, "sources", "Sources", "text-x-generic-symbolic"),
            (&performance.root, "performance", "Performance", "power-profile-performance-symbolic"),
            (&memory.root, "memory", "Memory", "drive-harddisk-solidstate-symbolic"),
            (&storage.root, "storage", "Application", "folder-symbolic"),
        ];
        for (root, name, title, icon) in more_panels {
            stack.add_titled_with_icon(root, Some(name), title, icon);
        }
        let (weak_stack, weak) = (stack.downgrade(), Rc::downgrade(&sources));
        let open_source: OpenSource = Rc::new(move |url, line| {
            if let (Some(stack), Some(sources)) = (weak_stack.upgrade(), weak.upgrade()) {
                sources.open(url, line);
                stack.set_visible_child_name("sources");
            }
        });
        *console.open_source.borrow_mut() = Some(open_source.clone());
        *performance.open_source.borrow_mut() = Some(open_source);
        let (weak_stack, c) = (stack.downgrade(), Rc::downgrade(&console));
        *sources.on_pause.borrow_mut() = Some(Box::new(move |frame| {
            if let (Some(stack), Some(c)) = (weak_stack.upgrade(), c.upgrade()) {
                let paused = c.frame.replace(frame.clone()).is_some();
                // (once: the console is there to be used meanwhile)
                if frame.is_some() && !paused {
                    stack.set_visible_child_name("sources");
                }
            }
        }));
        // (seven of them: in a row of their own, icons above their names)
        let switcher = adw::ViewSwitcher::builder().stack(&stack).policy(adw::ViewSwitcherPolicy::Narrow).build();
        let header = adw::HeaderBar::builder()
            .title_widget(&adw::WindowTitle::new("Developer Tools", ""))
            .show_start_title_buttons(false)
            .show_end_title_buttons(false)
            .build();
        let close_button =
            gtk::Button::builder().icon_name("window-close-symbolic").tooltip_text("Close DevTools (F12)").build();
        header.pack_end(&close_button);
        // the panels of extensions (React, Vue, …), a timeline and the rest
        // are in Chromium's own
        let more = gtk::Button::builder()
            .icon_name("window-new-symbolic")
            .tooltip_text("All DevTools: Extensions' Panels, Timeline, Lighthouse…")
            .build();
        let v = view.downgrade();
        more.connect_clicked(move |_| {
            if let Some(v) = v.upgrade() {
                v.show_chromium_devtools();
            }
        });
        header.pack_end(&more);
        let root = adw::ToolbarView::builder().content(&stack).width_request(NARROWEST).build();
        root.add_top_bar(&header);
        root.add_top_bar(&row(&switcher));
        let d = dock.downgrade();
        close_button.connect_clicked(move |_| {
            if let Some(d) = d.upgrade() {
                close(&d);
            }
        });

        let (e, c, n) = (Rc::downgrade(&elements), Rc::downgrade(&console), Rc::downgrade(&network));
        let (so, st) = (Rc::downgrade(&sources), Rc::downgrade(&storage));
        let (pe, me) = (Rc::downgrade(&performance), Rc::downgrade(&memory));
        let listener = session.connect_event(move |method, params| {
            let domain = method.split('.').next().unwrap_or("");
            match domain {
                "DOM" | "CSS" | "Overlay" => {
                    if let Some(e) = e.upgrade() {
                        e.on_event(method, params);
                    }
                }
                "Runtime" | "Log" => {
                    if let Some(c) = c.upgrade() {
                        c.on_event(method, params);
                    }
                    if let Some(s) = so.upgrade() {
                        s.on_event(method, params);
                    }
                }
                "Debugger" => {
                    if let Some(s) = so.upgrade() {
                        s.on_event(method, params);
                    }
                }
                "DOMStorage" | "ServiceWorker" => {
                    if let Some(s) = st.upgrade() {
                        s.on_event(method, params);
                    }
                }
                "HeapProfiler" => {
                    if let Some(m) = me.upgrade() {
                        m.on_event(method, params);
                    }
                }
                "Page" if method == "Page.loadEventFired" => {
                    if let Some(p) = pe.upgrade() {
                        p.load_times();
                    }
                }
                "Network" => {
                    if let Some(n) = n.upgrade() {
                        n.on_event(method, params);
                    }
                }
                "Page" if method == "Page.frameNavigated" => {
                    let frame = params.get("frame");
                    // a new page in the tab (not a frame in it): new lists
                    if frame.is_some_and(|f| f.get("parentId").is_none()) {
                        if let Some(c) = c.upgrade() {
                            c.clear();
                        }
                        if let Some(n) = n.upgrade() {
                            let loader = frame.and_then(|f| f.get("loaderId")).and_then(Value::as_str).unwrap_or("");
                            n.navigated(loader);
                        }
                        if let Some(s) = st.upgrade() {
                            s.on_event(method, params);
                        }
                    }
                }
                _ => {}
            }
        });
        for domain in DOMAINS {
            session.send(&format!("{domain}.enable"), json!({}));
        }
        elements.load_document();
        Some(Rc::new(Self {
            root,
            stack,
            session,
            listener,
            elements,
            console,
            _network: network,
            sources,
            _storage: storage,
            _performance: performance,
            _memory: memory,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gtk::test]
    fn the_panels_fit_a_narrow_window() {
        adw::init().unwrap();
        style();
        let session = Rc::new(DevTools::without_page());
        let widths = [
            ("elements", elements::Elements::new(session.clone()).root.clone()),
            ("console", console::Console::new(session.clone()).root.clone()),
            ("network", network::Network::new(session.clone(), || {}).root.clone()),
            ("sources", sources::Sources::new(session.clone()).root.clone()),
            ("performance", performance::Performance::new(session.clone()).root.clone()),
            ("memory", memory::Memory::new(session.clone()).root.clone()),
            ("storage", storage::Storage::new(session).root.clone()),
        ]
        .map(|(name, root)| (name, root.measure(gtk::Orientation::Horizontal, -1).0));
        assert!(widths.iter().all(|(_, width)| *width <= NARROWEST), "{widths:?}");
    }
}
