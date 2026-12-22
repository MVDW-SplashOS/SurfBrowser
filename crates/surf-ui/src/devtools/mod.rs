//! The browser's own DevTools, in GTK and libadwaita (not Chrome's web
//! front end): Elements, Console and Network, docked beside the page as in
//! Chrome, one per tab. They speak the Chrome DevTools Protocol to the page
//! (`surf_engine::DevTools`).

mod console;
mod elements;
mod network;
mod remote;

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use serde_json::{Value, json};
use surf_engine::{DevTools, ListenerId, WebView};

/// Width the panel opens with.
const WIDTH: i32 = 480;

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

struct Panel {
    root: adw::ToolbarView,
    stack: adw::ViewStack,
    session: Rc<DevTools>,
    listener: ListenerId,
    elements: Rc<elements::Elements>,
    console: Rc<console::Console>,
    /// Kept here: the event listener holds it weakly.
    _network: Rc<network::Network>,
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.session.disconnect(self.listener);
        // nothing left highlighted or picking in the page
        self.session.send("Overlay.setInspectMode", json!({ "mode": "none", "highlightConfig": {} }));
        self.session.send("Overlay.hideHighlight", json!({}));
        // Off again: the page would go on keeping its requests for nobody,
        // and the console tells what was logged before only when it is
        // turned on.
        for domain in DOMAINS.iter().rev() {
            self.session.send(&format!("{domain}.disable"), json!({}));
        }
    }
}

/// What the panels listen to. (DOM before CSS, which needs it.)
const DOMAINS: [&str; 7] = ["Page", "DOM", "CSS", "Overlay", "Runtime", "Log", "Network"];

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
             .devtools-elements row { min-height: 0; padding-top: 1px; padding-bottom: 1px; }",
        );
    });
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
        let switcher = adw::ViewSwitcher::builder().stack(&stack).policy(adw::ViewSwitcherPolicy::Wide).build();
        let header = adw::HeaderBar::builder()
            .title_widget(&switcher)
            .show_start_title_buttons(false)
            .show_end_title_buttons(false)
            .build();
        let close_button =
            gtk::Button::builder().icon_name("window-close-symbolic").tooltip_text("Close DevTools (F12)").build();
        header.pack_end(&close_button);
        // the debugger, profilers and storage, and the panels of extensions
        // (React, Vue, …), are in Chromium's own
        let more = gtk::Button::builder()
            .icon_name("window-new-symbolic")
            .tooltip_text("All DevTools: Sources, Performance, Memory, Application…")
            .build();
        let v = view.downgrade();
        more.connect_clicked(move |_| {
            if let Some(v) = v.upgrade() {
                v.show_chromium_devtools();
            }
        });
        header.pack_end(&more);
        let root = adw::ToolbarView::builder().content(&stack).width_request(320).build();
        root.add_top_bar(&header);
        let d = dock.downgrade();
        close_button.connect_clicked(move |_| {
            if let Some(d) = d.upgrade() {
                close(&d);
            }
        });

        let (e, c, n) = (Rc::downgrade(&elements), Rc::downgrade(&console), Rc::downgrade(&network));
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
                            n.clear(Some(loader));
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
        Some(Rc::new(Self { root, stack, session, listener, elements, console, _network: network }))
    }
}
