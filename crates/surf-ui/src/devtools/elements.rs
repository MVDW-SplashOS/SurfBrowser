//! The Elements panel: the page's DOM as a tree (loaded as it is opened and
//! kept current from the page's DOM events), the element under the pointer
//! highlighted in the page, a picker, a search, and the selected element's
//! matched styles (to edit) and computed ones.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use serde_json::{Value, json};
use surf_engine::DevTools;

use super::page::{Frame, Page};
use super::styles;

/// What an element can be made to look like without the pointer or the focus.
const STATES: [&str; 6] = ["hover", "active", "focus", "focus-within", "focus-visible", "visited"];

/// A selector for an element that only it has.
const SELECTOR: &str = "function() {
    const parts = [];
    for (let e = this; e && e.nodeType === 1; e = e.parentElement) {
        const root = e.getRootNode();
        if (e.id && root.querySelectorAll('#' + CSS.escape(e.id)).length === 1) {
            parts.unshift('#' + CSS.escape(e.id));
            break;
        }
        let part = CSS.escape(e.localName);
        const same = e.parentElement ? [...e.parentElement.children].filter(c => c.localName === e.localName) : [];
        if (same.length > 1) part += `:nth-of-type(${same.indexOf(e) + 1})`;
        parts.unshift(part);
    }
    return parts.join(' > ');
}";

/// Each session counts its nodes from 1: in the tree a node's number has its
/// session's above this.
const OF_SESSION: i64 = 1 << 40;

/// Longest attribute value or text shown in the tree.
const MAX_TEXT: usize = 120;

/// One DOM node as the protocol describes it.
struct Node {
    id: i64,
    parent: Cell<i64>,
    kind: i64,
    name: String,
    local: String,
    value: RefCell<String>,
    attrs: RefCell<Vec<(String, String)>>,
    child_count: Cell<i64>,
    /// Its shown children (whitespace-only text left out), as tree items.
    children: gio::ListStore,
    loaded: Cell<bool>,
    requested: Cell<bool>,
    /// "#shadow-root (open)" and the like.
    shadow: String,
    /// No shadow root or frame document among its children.
    shadow_free: Cell<bool>,
    /// What shows it now, while its row is in view.
    label: glib::WeakRef<gtk::Label>,
    /// The frame an `<iframe>` shows.
    frame: String,
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// The protocol's list of names and values, one after the other.
fn attributes(v: &Value) -> Vec<(String, String)> {
    let list: Vec<&str> =
        v.get("attributes").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    list.as_chunks::<2>().0.iter().map(|[name, value]| (name.to_string(), value.to_string())).collect()
}

fn node_of(item: &glib::Object) -> Option<Rc<Node>> {
    let item = match item.downcast_ref::<gtk::TreeListRow>() {
        Some(row) => row.item()?,
        None => item.clone(),
    };
    let boxed = item.downcast::<glib::BoxedAnyObject>().ok()?;
    let node = boxed.borrow::<Rc<Node>>().clone();
    Some(node)
}

fn truncate(text: &str) -> String {
    if text.chars().count() > MAX_TEXT {
        format!("{}…", text.chars().take(MAX_TEXT).collect::<String>())
    } else {
        text.to_string()
    }
}

fn esc(text: &str) -> String {
    glib::markup_escape_text(text).to_string()
}

/// Chrome's colours for the tree, light and dark.
struct Palette {
    tag: &'static str,
    attr: &'static str,
    value: &'static str,
    comment: &'static str,
    text: &'static str,
}

fn palette() -> Palette {
    if adw::StyleManager::default().is_dark() {
        Palette { tag: "#5db0d7", attr: "#9bbbdc", value: "#f29766", comment: "#898989", text: "#e8eaed" }
    } else {
        Palette { tag: "#881280", attr: "#994500", value: "#1a1aa6", comment: "#236e25", text: "#202124" }
    }
}

const VOID: [&str; 14] =
    ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];

impl Node {
    fn markup(&self) -> String {
        let p = palette();
        match self.kind {
            1 => {
                let tag = if self.local.is_empty() { self.name.to_lowercase() } else { self.local.clone() };
                let mut s = format!("<span foreground=\"{}\">&lt;{}</span>", p.tag, esc(&tag));
                for (k, v) in self.attrs.borrow().iter() {
                    s.push_str(&format!(" <span foreground=\"{}\">{}</span>", p.attr, esc(k)));
                    if !v.is_empty() {
                        s.push_str(&format!("=<span foreground=\"{}\">\"{}\"</span>", p.value, esc(&truncate(v))));
                    }
                }
                s.push_str(&format!("<span foreground=\"{}\">&gt;</span>", p.tag));
                if let Some(text) = self.inline_text() {
                    s.push_str(&format!(
                        "<span foreground=\"{}\">{}</span><span foreground=\"{}\">&lt;/{}&gt;</span>",
                        p.text,
                        esc(&text),
                        p.tag,
                        esc(&tag)
                    ));
                } else if self.child_count.get() == 0 && !VOID.contains(&tag.as_str()) {
                    s.push_str(&format!("<span foreground=\"{}\">&lt;/{}&gt;</span>", p.tag, esc(&tag)));
                }
                s
            }
            3 => format!("<span foreground=\"{}\">\"{}\"</span>", p.text, esc(&truncate(self.value.borrow().trim()))),
            8 => format!(
                "<span foreground=\"{}\">&lt;!--{}--&gt;</span>",
                p.comment,
                esc(&truncate(&self.value.borrow()))
            ),
            10 => format!("<span foreground=\"{}\">&lt;!DOCTYPE {}&gt;</span>", p.comment, esc(&self.name)),
            9 => "#document".into(),
            11 => format!("<span foreground=\"{}\">{}</span>", p.comment, esc(&self.shadow)),
            _ => esc(&self.name),
        }
    }

    fn expandable(&self) -> bool {
        (self.child_count.get() > 0 || self.children.n_items() > 0) && self.inline_text().is_none()
    }

    /// An element's only child when that is short text: shown in its row,
    /// `<li>two</li>`, as Chrome does.
    fn inline_text(&self) -> Option<String> {
        if self.kind != 1 || self.child_count.get() != 1 || self.children.n_items() != 1 || !self.shadow_free.get() {
            return None;
        }
        let child = self.children.item(0).and_then(|o| node_of(&o))?;
        let text = child.value.borrow().trim().to_string();
        (child.kind == 3 && text.chars().count() <= 80).then_some(text)
    }

    /// What its row looks like: whether it opens, and its inline text.
    fn shape(&self) -> (bool, Option<String>) {
        (self.expandable(), self.inline_text())
    }

    fn is_blank_text(&self) -> bool {
        self.kind == 3 && self.value.borrow().trim().is_empty()
    }
}

struct Found {
    words: String,
    /// What each session found: its number, its search's id, how many.
    results: Vec<(i64, String, i64)>,
    /// The next one to show.
    next: i64,
}

pub(crate) struct Elements {
    pub root: gtk::Box,
    page: Rc<Page>,
    /// The sessions of frames of other sites, by their number (from 1), and
    /// the frame's id.
    others: RefCell<Vec<(Rc<DevTools>, String)>>,
    me: Weak<Self>,
    /// Told of the element chosen: its session, and its number there.
    pub on_select: RefCell<Vec<OnSelect>>,
    /// Told to pause when an element changes: its session, its number there,
    /// what is to happen to it, and what it is called.
    pub on_break: RefCell<Option<OnBreak>>,
    nodes: RefCell<HashMap<i64, Rc<Node>>>,
    /// The document's children: the tree's top level.
    top: gio::ListStore,
    tree: gtk::TreeListModel,
    selection: gtk::SingleSelection,
    list: gtk::ListView,
    pub picker: gtk::ToggleButton,
    rules: gtk::Box,
    computed: gtk::ListBox,
    computed_filter: gtk::SearchEntry,
    /// Session's number and stylesheet id → its URL (CSS.styleSheetAdded).
    sheets: RefCell<HashMap<(i64, String), String>>,
    selected: Cell<i64>,
    /// Counts style requests: an older reply is dropped.
    style_request: Cell<u64>,
    /// A node to reveal once the document has loaded.
    pending_reveal: RefCell<Option<(Rc<DevTools>, i64)>>,
    loading: Cell<bool>,
    /// A declaration is being typed: the rules stay as they are until then,
    /// and are asked for again when they changed meanwhile.
    editing: Cell<bool>,
    stale: Cell<bool>,
    reload_due: Cell<bool>,
    search: gtk::SearchEntry,
    search_count: gtk::Label,
    /// The search shown.
    found: RefCell<Option<Found>>,
    states: Vec<gtk::CheckButton>,
    /// The pages about the element: its styles, and what extensions add.
    pub side: gtk::Stack,
    /// The states elements are held in.
    forced: RefCell<HashMap<i64, Vec<&'static str>>>,
}

type OnSelect = Box<dyn Fn(&Rc<DevTools>, i64)>;
type OnBreak = Box<dyn Fn(&Rc<DevTools>, i64, &str, &str)>;

/// One rule as the Styles page shows it.
struct Rule<'a> {
    selector: String,
    origin: String,
    media: String,
    style: &'a Value,
}

/// The declarations of a style to show: what the author wrote (with a source
/// range); the user agent's all.
fn declarations(style: &Value) -> Vec<&Value> {
    let props = style.get("cssProperties").and_then(Value::as_array).into_iter().flatten();
    let (authored, rest): (Vec<&Value>, Vec<&Value>) = props.partition(|p| p.get("range").is_some());
    if authored.is_empty() { rest } else { authored }
}

fn is(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// Whether a declaration says something Chromium understands, now.
fn holds(property: &Value) -> bool {
    !is(property, "disabled") && property.get("parsedOk").and_then(Value::as_bool).unwrap_or(true)
}

/// The declaration that counts for each property set in `rules` (the
/// strongest rule first): its rule's number and its own.
fn winners(rules: &[Rule]) -> HashMap<String, (usize, usize)> {
    let mut won: HashMap<String, (usize, usize, bool)> = HashMap::new();
    for (r, rule) in rules.iter().enumerate() {
        for (n, p) in declarations(rule.style).into_iter().enumerate().rev().filter(|(_, p)| holds(p)) {
            let important = is(p, "important");
            match won.get(str_of(p, "name")) {
                Some((_, _, before)) if *before || !important => {}
                _ => {
                    won.insert(str_of(p, "name").to_string(), (r, n, important));
                }
            }
        }
    }
    won.into_iter().map(|(name, (r, n, _))| (name, (r, n))).collect()
}

fn highlight_config() -> Value {
    json!({
        "showInfo": true,
        "showStyles": true,
        "contentColor": {"r": 111, "g": 168, "b": 220, "a": 0.66},
        "paddingColor": {"r": 147, "g": 196, "b": 125, "a": 0.55},
        "borderColor": {"r": 255, "g": 229, "b": 153, "a": 0.66},
        "marginColor": {"r": 246, "g": 178, "b": 107, "a": 0.66}
    })
}

impl Elements {
    pub fn new(page: Rc<Page>) -> Rc<Self> {
        let top = gio::ListStore::new::<glib::BoxedAnyObject>();
        // set once the panel exists: rows ask for their children as they show
        let me: Rc<RefCell<Weak<Elements>>> = Rc::new(RefCell::new(Weak::new()));
        let m = me.clone();
        let tree = gtk::TreeListModel::new(top.clone(), false, false, move |item| {
            let node = node_of(item)?;
            if !node.expandable() {
                return None;
            }
            if let Some(e) = m.borrow().upgrade() {
                e.request_children(&node);
            }
            Some(node.children.clone().upcast::<gio::ListModel>())
        });
        let selection = gtk::SingleSelection::builder().model(&tree).autoselect(false).can_unselect(true).build();
        let factory = gtk::SignalListItemFactory::new();
        let list =
            gtk::ListView::builder().model(&selection).factory(&factory).css_classes(["devtools-elements"]).build();

        let picker = gtk::ToggleButton::builder()
            .icon_name("find-location-symbolic")
            .tooltip_text("Select an Element in the Page (Ctrl+Shift+C)")
            .css_classes(["flat"])
            .build();
        let bar = gtk::Box::builder().spacing(6).margin_start(6).margin_end(6).margin_top(6).margin_bottom(6).build();
        bar.append(&picker);
        let search = gtk::SearchEntry::builder().placeholder_text("Find Text, Selector or XPath").hexpand(true).build();
        let search_count = gtk::Label::builder().css_classes(["dim-label", "caption", "numeric"]).build();
        bar.append(&search);
        bar.append(&search_count);

        let rules = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_start(12)
            .margin_end(12)
            .margin_top(12)
            .margin_bottom(12)
            .build();
        let computed = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).build();
        let computed_filter =
            gtk::SearchEntry::builder().placeholder_text("Filter").margin_start(6).margin_end(6).margin_top(6).build();
        let computed_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        computed_box.append(&computed_filter);
        computed_box.append(
            &gtk::ScrolledWindow::builder()
                .child(&computed)
                .vexpand(true)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .build(),
        );
        let stack = gtk::Stack::new();
        stack.add_titled(
            &gtk::ScrolledWindow::builder().child(&rules).hscrollbar_policy(gtk::PolicyType::Never).build(),
            Some("styles"),
            "Styles",
        );
        stack.add_titled(&computed_box, Some("computed"), "Computed");
        let switcher = gtk::StackSwitcher::builder()
            .stack(&stack)
            .halign(gtk::Align::Center)
            .margin_top(6)
            .margin_bottom(6)
            .css_classes(["devtools-side"])
            .build();
        let styles = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        styles.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        // the states an element can be held in, at the end of that row
        let states: Vec<gtk::CheckButton> =
            STATES.iter().map(|s| gtk::CheckButton::builder().label(format!(":{s}")).build()).collect();
        let states_box = crate::ui::popover_content(-1);
        states_box.set_spacing(3);
        states.iter().for_each(|b| states_box.append(b));
        let states_button = gtk::MenuButton::builder()
            .label(":hov")
            .tooltip_text("Force Element State")
            .css_classes(["flat"])
            .popover(&gtk::Popover::builder().child(&states_box).build())
            .build();
        super::name(&states_button, "Force Element State");
        let styles_bar =
            gtk::CenterBox::builder().center_widget(&super::row(&switcher)).end_widget(&states_button).build();
        styles.append(&styles_bar);
        styles.append(&stack);

        let paned = gtk::Paned::builder()
            .orientation(gtk::Orientation::Vertical)
            .start_child(&gtk::ScrolledWindow::builder().child(&list).vexpand(true).build())
            .end_child(&styles)
            .shrink_end_child(false)
            .vexpand(true)
            .build();
        let p = paned.downgrade();
        paned.connect_map(move |_| {
            if let Some(p) = p.upgrade() {
                let h = p.height();
                if h > 0 {
                    p.set_position(h * 55 / 100);
                }
            }
        });
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        root.append(&bar);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&paned);

        let elements = Rc::new_cyclic(|me| Self {
            root,
            page,
            others: RefCell::default(),
            me: me.clone(),
            on_select: RefCell::default(),
            on_break: RefCell::default(),
            nodes: RefCell::default(),
            top,
            tree,
            selection,
            list,
            picker,
            rules,
            computed,
            computed_filter,
            sheets: RefCell::default(),
            selected: Cell::new(0),
            style_request: Cell::new(0),
            pending_reveal: RefCell::default(),
            loading: Cell::new(false),
            editing: Cell::new(false),
            stale: Cell::new(false),
            reload_due: Cell::new(false),
            search,
            search_count,
            found: RefCell::default(),
            states,
            side: stack,
            forced: RefCell::default(),
        });
        *me.borrow_mut() = Rc::downgrade(&elements);
        elements.setup_factory(&factory);
        elements.setup_actions();

        let weak = Rc::downgrade(&elements);
        elements.selection.connect_selected_item_notify(move |s| {
            let Some(e) = weak.upgrade() else { return };
            match s.selected_item().and_then(|i| node_of(&i)) {
                Some(node) => e.select(&node),
                None => e.selected.set(0),
            }
        });
        let weak = Rc::downgrade(&elements);
        elements.picker.connect_toggled(move |b| {
            if let Some(e) = weak.upgrade() {
                let mode = if b.is_active() { "searchForNode" } else { "none" };
                let params = json!({ "mode": mode, "highlightConfig": highlight_config() });
                e.page.send_documents("Overlay.setInspectMode", params);
            }
        });
        let weak = Rc::downgrade(&elements);
        elements.computed_filter.connect_search_changed(move |_| {
            if let Some(e) = weak.upgrade() {
                e.computed.invalidate_filter();
            }
        });
        let f = elements.computed_filter.clone();
        elements.computed.set_filter_func(move |row| {
            let words = f.text().to_lowercase();
            words.is_empty() || row.widget_name().contains(&words)
        });
        let weak = Rc::downgrade(&elements);
        elements.search.connect_activate(move |_| {
            if let Some(e) = weak.upgrade() {
                e.find();
            }
        });
        let weak = Rc::downgrade(&elements);
        elements.search.connect_search_changed(move |s| {
            if let Some(e) = weak.upgrade().filter(|_| s.text().is_empty()) {
                e.search_count.set_label("");
            }
        });
        for button in &elements.states {
            let weak = Rc::downgrade(&elements);
            button.connect_toggled(move |_| {
                if let Some(e) = weak.upgrade() {
                    e.force_states();
                }
            });
        }
        // leaving the tree: no element highlighted
        let motion = gtk::EventControllerMotion::new();
        let s = Rc::downgrade(&elements);
        motion.connect_leave(move |_| {
            if let Some(e) = s.upgrade() {
                e.page.send_documents("Overlay.hideHighlight", json!({}));
            }
        });
        elements.list.add_controller(motion);
        elements
    }

    fn setup_factory(self: &Rc<Self>, factory: &gtk::SignalListItemFactory) {
        let weak = Rc::downgrade(self);
        factory.connect_setup(move |_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
            let label = gtk::Label::builder()
                .xalign(0.0)
                .use_markup(true)
                .single_line_mode(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["monospace"])
                .build();
            let expander = gtk::TreeExpander::builder().child(&label).build();
            // the element under the pointer, highlighted in the page
            let motion = gtk::EventControllerMotion::new();
            let (w, x) = (weak.clone(), expander.downgrade());
            motion.connect_enter(move |_, _, _| {
                let (Some(e), Some(x)) = (w.upgrade(), x.upgrade()) else { return };
                if let Some(node) = x.list_row().and_upcast::<glib::Object>().and_then(|r| node_of(&r)) {
                    e.highlight(node.id);
                }
            });
            expander.add_controller(motion);
            // right click: what to do with the element
            let click = gtk::GestureClick::builder().button(3).build();
            let (w, x) = (weak.clone(), expander.downgrade());
            click.connect_pressed(move |g, _, px, py| {
                let (Some(e), Some(x)) = (w.upgrade(), x.upgrade()) else { return };
                g.set_state(gtk::EventSequenceState::Claimed);
                if let Some(node) = x.list_row().and_upcast::<glib::Object>().and_then(|r| node_of(&r)) {
                    e.node_menu(&x, &node, px, py);
                }
            });
            expander.add_controller(click);
            item.set_child(Some(&expander));
        });
        factory.connect_bind(|_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
            let (Some(expander), Some(row)) =
                (item.child().and_downcast::<gtk::TreeExpander>(), item.item().and_downcast::<gtk::TreeListRow>())
            else {
                return;
            };
            expander.set_list_row(Some(&row));
            if let (Some(label), Some(node)) =
                (expander.child().and_downcast::<gtk::Label>(), node_of(row.upcast_ref()))
            {
                label.set_markup(&node.markup());
                node.label.set(Some(&label));
            }
        });
        factory.connect_unbind(|_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
            if let Some(expander) = item.child().and_downcast::<gtk::TreeExpander>() {
                expander.set_list_row(None);
            }
            if let Some(node) = item.item().and_then(|r| node_of(&r)) {
                node.label.set(None);
            }
        });
    }

    /// `el.edit-html`, `el.copy-html`, `el.copy-selector`, `el.scroll`,
    /// `el.delete` (a node id each).
    fn setup_actions(self: &Rc<Self>) {
        let group = gio::SimpleActionGroup::new();
        let add = |name: &str, f: fn(&Rc<Elements>, i64)| {
            let action = gio::SimpleAction::new(name, Some(glib::VariantTy::INT64));
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, v| {
                if let (Some(e), Some(id)) = (weak.upgrade(), v.and_then(|v| v.get::<i64>())) {
                    f(&e, id);
                }
            });
            group.add_action(&action);
        };
        add("copy-html", |e, id| {
            let root = e.root.clone();
            let (session, id) = e.on(id);
            session.call("DOM.getOuterHTML", json!({ "nodeId": id }), move |r| {
                if let Ok(r) = r {
                    root.clipboard().set_text(str_of(&r, "outerHTML"));
                }
            });
        });
        add("edit-html", |e, id| {
            let weak = Rc::downgrade(e);
            let (session, node) = e.on(id);
            session.call("DOM.getOuterHTML", json!({ "nodeId": node }), move |r| {
                if let (Some(e), Ok(r)) = (weak.upgrade(), r) {
                    e.edit_html(id, str_of(&r, "outerHTML"));
                }
            });
        });
        add("copy-selector", |e, id| {
            let ((session, id), root) = (e.on(id), e.root.clone());
            session.clone().call("DOM.resolveNode", json!({ "nodeId": id }), move |r| {
                let Ok(r) = r else { return };
                let Some(object) = r.pointer("/object/objectId") else { return };
                let params = json!({ "objectId": object, "functionDeclaration": SELECTOR, "returnByValue": true });
                session.call("Runtime.callFunctionOn", params, move |r| {
                    if let Some(selector) = r.ok().as_ref().and_then(|r| r.pointer("/result/value")?.as_str()) {
                        root.clipboard().set_text(selector);
                    }
                });
            });
        });
        add("scroll", |e, id| e.send(id, "DOM.scrollIntoViewIfNeeded", json!({})));
        add("delete", |e, id| e.send(id, "DOM.removeNode", json!({})));
        add("subtree-modified", |e, id| e.pause_on(id, "subtree-modified"));
        add("attribute-modified", |e, id| e.pause_on(id, "attribute-modified"));
        add("node-removed", |e, id| e.pause_on(id, "node-removed"));
        self.root.insert_action_group("el", Some(&group));
    }

    fn node_menu(&self, at: &gtk::TreeExpander, node: &Node, x: f64, y: f64) {
        if node.kind != 1 {
            return;
        }
        let menu = gio::Menu::new();
        let item = |label: &str, action: &str| {
            let i = gio::MenuItem::new(Some(label), None);
            i.set_action_and_target_value(Some(action), Some(&node.id.to_variant()));
            i
        };
        menu.append_item(&item("Edit as HTML…", "el.edit-html"));
        menu.append_item(&item("Copy outerHTML", "el.copy-html"));
        menu.append_item(&item("Copy Selector", "el.copy-selector"));
        menu.append_item(&item("Scroll into View", "el.scroll"));
        let pauses = gio::Menu::new();
        for (change, label) in super::pauses::CHANGES {
            pauses.append_item(&item(label, &format!("el.{change}")));
        }
        menu.append_submenu(Some("Pause When"), &pauses);
        let danger = gio::Menu::new();
        danger.append_item(&item("Delete Element", "el.delete"));
        menu.append_section(None, &danger);
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        crate::ui::hang_from(&popover, at);
        popover.set_has_arrow(false);
        popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        crate::ui::arrows_stay_in(&popover);
        popover.popup();
    }

    fn pause_on(&self, id: i64, change: &str) {
        let name = self.nodes.borrow().get(&id).map_or(String::new(), |node| {
            let attrs = node.attrs.borrow();
            let of = |key: &str| attrs.iter().find(|a| a.0 == key).map(|a| a.1.as_str());
            match (of("id"), of("class").and_then(|c| c.split_whitespace().next())) {
                (Some(id), _) => format!("<{}#{id}>", node.local),
                (_, Some(class)) => format!("<{}.{class}>", node.local),
                _ => format!("<{}>", node.local),
            }
        });
        let (session, node) = self.on(id);
        if let Some(f) = &*self.on_break.borrow() {
            f(&session, node, change, &name);
        }
    }

    /// A dialog with an element's HTML, to change.
    fn edit_html(self: &Rc<Self>, id: i64, html: &str) {
        let text = gtk::TextView::builder()
            .monospace(true)
            .wrap_mode(gtk::WrapMode::WordChar)
            .left_margin(12)
            .right_margin(12)
            .top_margin(12)
            .bottom_margin(12)
            .build();
        text.update_property(&[gtk::accessible::Property::Label("HTML")]);
        text.buffer().set_text(html);
        let scroller =
            gtk::ScrolledWindow::builder().child(&text).min_content_height(300).css_classes(["card"]).build();
        let dialog = adw::AlertDialog::builder().heading("Edit as HTML").extra_child(&scroller).build();
        dialog.set_content_width(crate::ui::LIST_DIALOG.0);
        dialog.add_responses(&[("cancel", "_Cancel"), ("apply", "_Apply")]);
        dialog.set_response_appearance("apply", adw::ResponseAppearance::Suggested);
        dialog.set_close_response("cancel");
        let (weak, before) = (Rc::downgrade(self), html.to_string());
        dialog.connect_response(Some("apply"), move |_, _| {
            let (start, end) = text.buffer().bounds();
            let html = text.buffer().text(&start, &end, true);
            if let Some(e) = weak.upgrade().filter(|_| html != before) {
                e.send(id, "DOM.setOuterHTML", json!({ "outerHTML": html.as_str() }));
            }
        });
        dialog.present(Some(&self.root));
    }

    /// Goes to the next node the search finds.
    fn find(self: &Rc<Self>) {
        let words = self.search.text().trim().to_string();
        if words.is_empty() {
            return;
        }
        if self.found.borrow().as_ref().is_some_and(|f| f.words == words) {
            return self.next_found();
        }
        for (number, id, _) in self.found.take().into_iter().flat_map(|f| f.results) {
            self.session(number).send("DOM.discardSearchResults", json!({ "searchId": id }));
        }
        *self.found.borrow_mut() = Some(Found { words: words.clone(), results: Vec::new(), next: 0 });
        // (the page first, then the frames in it)
        self.search_in(0, words);
    }

    fn search_in(self: &Rc<Self>, number: i64, words: String) {
        if number > self.others.borrow().len() as i64 {
            return self.next_found();
        }
        let weak = Rc::downgrade(self);
        self.session(number).call("DOM.performSearch", json!({ "query": words }), move |r| {
            let Some(e) = weak.upgrade() else { return };
            let count = r.as_ref().ok().and_then(|r| r.get("resultCount")?.as_i64()).unwrap_or(0);
            match &mut *e.found.borrow_mut() {
                Some(f) if f.words == words => {
                    if let Ok(r) = r {
                        f.results.push((number, str_of(&r, "searchId").to_string(), count));
                    }
                }
                _ => return,
            }
            e.search_in(number + 1, words);
        });
    }

    fn next_found(self: &Rc<Self>) {
        let (number, id, at) = {
            let mut found = self.found.borrow_mut();
            let Some(f) = &mut *found else { return };
            let count: i64 = f.results.iter().map(|r| r.2).sum();
            if count == 0 {
                return self.search_count.set_label("0 of 0");
            }
            let mut at = f.next;
            f.next = (at + 1) % count;
            self.search_count.set_label(&format!("{} of {count}", at + 1));
            let there = f.results.iter().find(|r| {
                let here = at < r.2;
                at -= if here { 0 } else { r.2 };
                here
            });
            let Some((number, id, _)) = there else { return };
            (*number, id.clone(), at)
        };
        let weak = Rc::downgrade(self);
        let params = json!({ "searchId": id, "fromIndex": at, "toIndex": at + 1 });
        self.session(number).call("DOM.getSearchResults", params, move |r| {
            let (Some(e), Ok(r)) = (weak.upgrade(), r) else { return };
            if let Some(id) = r.pointer("/nodeIds/0").and_then(Value::as_i64) {
                e.reveal(number * OF_SESSION + id);
            }
        });
    }

    /// The session of that number; the page's when its frame is gone.
    fn session(&self, number: i64) -> Rc<DevTools> {
        let others = self.others.borrow();
        let other = number.checked_sub(1).and_then(|n| others.get(n as usize));
        other.map_or_else(|| self.page.session.clone(), |(s, _)| s.clone())
    }

    /// Whose node that is, and what it is called there.
    fn on(&self, id: i64) -> (Rc<DevTools>, i64) {
        (self.session(id / OF_SESSION), id % OF_SESSION)
    }

    /// The number of a session.
    fn number(&self, session: &DevTools) -> i64 {
        let at = self.others.borrow().iter().position(|(s, _)| s.id() == session.id());
        at.map_or(0, |at| at as i64 + 1)
    }

    /// Tells the session of a node to do something with it.
    fn send(&self, id: i64, method: &str, mut params: Value) {
        let (session, id) = self.on(id);
        params["nodeId"] = id.into();
        session.send(method, params);
    }

    /// A frame of another site came: its document goes below its element.
    pub fn attached(self: &Rc<Self>, frame: &Frame) {
        if frame.worker {
            return;
        }
        // (a number is not used again: its nodes may be asked for still)
        self.others.borrow_mut().push((frame.session.clone(), frame.id.clone()));
        if self.picker.is_active() {
            let params = json!({ "mode": "searchForNode", "highlightConfig": highlight_config() });
            frame.session.send("Overlay.setInspectMode", params);
        }
        self.graft(&frame.id);
    }

    pub fn detached(self: &Rc<Self>, frame: &Frame) {
        let number = self.number(&frame.session);
        if number == 0 {
            return;
        }
        self.others.borrow_mut()[number as usize - 1].1.clear();
        if self.selected.get() / OF_SESSION == number {
            self.selection.set_selected(gtk::INVALID_LIST_POSITION);
        }
        self.nodes.borrow_mut().retain(|id, _| id / OF_SESSION != number);
        if let Some(owner) = self.owner(&frame.id) {
            owner.children.remove_all();
            owner.child_count.set(0);
            owner.shadow_free.set(true);
            self.renew(&owner);
        }
    }

    /// The `<iframe>` that shows a frame.
    fn owner(&self, frame: &str) -> Option<Rc<Node>> {
        self.nodes
            .borrow()
            .values()
            .find(|n| n.kind == 1 && n.name != "HTML" && !frame.is_empty() && n.frame == frame)
            .cloned()
    }

    /// Puts the document of another site's frame below its element.
    fn graft(self: &Rc<Self>, frame: &str) {
        if self.owner(frame).is_none() {
            return;
        }
        let at = self.others.borrow().iter().position(|(_, id)| id == frame);
        let Some(number) = at.map(|at| at as i64 + 1) else { return };
        let (weak, frame) = (Rc::downgrade(self), frame.to_string());
        self.session(number).call("DOM.getDocument", json!({ "depth": 3 }), move |r| {
            let (Some(e), Ok(r)) = (weak.upgrade(), r) else { return };
            let (Some(root), Some(owner)) = (r.get("root"), e.owner(&frame)) else { return };
            e.nodes.borrow_mut().retain(|id, _| id / OF_SESSION != number);
            let document = e.parse_in(number * OF_SESSION, root, owner.id, None);
            owner.children.remove_all();
            owner.children.append(&glib::BoxedAnyObject::new(document));
            owner.child_count.set(1);
            owner.shadow_free.set(false);
            owner.loaded.set(true);
            e.renew(&owner);
        });
    }

    /// Holds the selected element in the states that are checked.
    fn force_states(self: &Rc<Self>) {
        let id = self.selected.get();
        let on: Vec<&'static str> =
            STATES.iter().zip(&self.states).filter(|(_, b)| b.is_active()).map(|(s, _)| *s).collect();
        // (the boxes also change when another element is selected)
        if id == 0 || self.forced.borrow().get(&id).map_or(&[][..], |f| f) == on {
            return;
        }
        self.send(id, "CSS.forcePseudoState", json!({ "forcedPseudoClasses": on }));
        self.forced.borrow_mut().insert(id, on);
        self.load_styles(id);
    }

    fn highlight(&self, id: i64) {
        self.send(id, "Overlay.highlightNode", json!({ "highlightConfig": highlight_config() }));
    }

    /// Reads a protocol Node (and the children it carries) into the tree.
    fn parse(&self, v: &Value, parent: i64, store: Option<gio::ListStore>) -> Rc<Node> {
        self.parse_in(parent - parent % OF_SESSION, v, parent, store)
    }

    /// `base`: of its session's numbers.
    fn parse_in(&self, base: i64, v: &Value, parent: i64, store: Option<gio::ListStore>) -> Rc<Node> {
        let node = Rc::new(Node {
            id: base + v.get("nodeId").and_then(Value::as_i64).unwrap_or(0),
            parent: Cell::new(parent),
            kind: v.get("nodeType").and_then(Value::as_i64).unwrap_or(0),
            name: str_of(v, "nodeName").to_string(),
            local: str_of(v, "localName").to_string(),
            value: RefCell::new(str_of(v, "nodeValue").to_string()),
            attrs: RefCell::new(attributes(v)),
            child_count: Cell::new(v.get("childNodeCount").and_then(Value::as_i64).unwrap_or(0)),
            children: store.unwrap_or_else(gio::ListStore::new::<glib::BoxedAnyObject>),
            loaded: Cell::new(false),
            requested: Cell::new(false),
            label: glib::WeakRef::new(),
            shadow: match str_of(v, "shadowRootType") {
                "" => "#shadow-root".into(),
                t => format!("#shadow-root ({t})"),
            },
            shadow_free: Cell::new(v.get("shadowRoots").is_none() && v.get("contentDocument").is_none()),
            frame: str_of(v, "frameId").to_string(),
        });
        // (a document has one as well; and one of the page's own process
        // comes with it)
        if node.kind == 1
            && node.name != "HTML"
            && self.others.borrow().iter().any(|(_, id)| *id == node.frame && !id.is_empty())
        {
            let (me, frame) = (self.me.clone(), node.frame.clone());
            glib::idle_add_local_once(move || {
                if let Some(e) = me.upgrade() {
                    e.graft(&frame);
                }
            });
        }
        self.nodes.borrow_mut().insert(node.id, node.clone());
        let mut kids: Vec<Value> = Vec::new();
        if let Some(shadow) = v.get("shadowRoots").and_then(Value::as_array) {
            kids.extend(shadow.iter().cloned());
        }
        if let Some(doc) = v.get("contentDocument") {
            kids.push(doc.clone());
        }
        let has_children = v.get("children").is_some();
        if let Some(children) = v.get("children").and_then(Value::as_array) {
            kids.extend(children.iter().cloned());
        }
        if has_children || !kids.is_empty() {
            self.set_children(&node, &kids);
            if kids.len() as i64 > node.child_count.get() {
                node.child_count.set(kids.len() as i64);
            }
        }
        node
    }

    fn set_children(&self, node: &Rc<Node>, kids: &[Value]) {
        let items: Vec<glib::Object> = kids
            .iter()
            .map(|k| self.parse(k, node.id, None))
            .filter(|n| !n.is_blank_text())
            .map(|n| glib::BoxedAnyObject::new(n).upcast())
            .collect();
        node.children.splice(0, node.children.n_items(), &items);
        node.loaded.set(true);
    }

    /// Asks for a node's children once (they come as DOM.setChildNodes).
    fn request_children(&self, node: &Node) {
        if node.loaded.get() || node.requested.replace(true) {
            return;
        }
        self.send(node.id, "DOM.requestChildNodes", json!({ "depth": 1 }));
    }

    /// Shows a node's row again. The row stays: open, and chosen.
    fn redraw(&self, node: &Node) {
        if let Some(label) = node.label.upgrade() {
            label.set_markup(&node.markup());
        }
    }

    /// Makes a node's row anew: whether a row can be opened is only asked
    /// when it is made.
    fn renew(&self, node: &Rc<Node>) {
        let parent = self.nodes.borrow().get(&node.parent.get()).cloned();
        let Some(parent) = parent else { return };
        let store = &parent.children;
        for i in 0..store.n_items() {
            if store.item(i).and_then(|o| node_of(&o)).is_some_and(|n| Rc::ptr_eq(&n, node)) {
                let chosen = self.selected.get() == node.id;
                store.items_changed(i, 1, 1);
                // (the chosen row went with the old one)
                if chosen && let Some(at) = self.position_where(|n| n.id == node.id) {
                    self.selection.set_selected(at);
                }
                return;
            }
        }
    }

    /// Shows what changed of a node (`before`: its shape until now).
    fn reshape(&self, node: &Rc<Node>, before: (bool, Option<String>)) {
        let (expandable, text) = node.shape();
        if expandable != before.0 {
            self.renew(node);
        } else if text != before.1 {
            self.redraw(node);
        }
    }

    /// The attributes of a node changed: its row, and its styles when those
    /// are shown.
    fn attributes_changed(self: &Rc<Self>, node: &Node) {
        self.redraw(node);
        if node.id == self.selected.get() {
            self.load_styles(node.id);
        }
    }

    pub fn load_document(self: &Rc<Self>) {
        if self.loading.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        self.page.session.call("DOM.getDocument", json!({ "depth": 3 }), move |r| {
            let Some(e) = weak.upgrade() else { return };
            e.loading.set(false);
            let Ok(r) = r else { return };
            let Some(root) = r.get("root") else { return };
            e.nodes.borrow_mut().clear();
            // (they were the old document's)
            e.forced.borrow_mut().clear();
            e.found.take();
            e.top.remove_all();
            e.parse(root, 0, Some(e.top.clone()));
            e.expand_default();
            let pending = e.pending_reveal.take();
            if let Some((session, id)) = pending {
                e.reveal_backend(&session, id);
            }
        });
    }

    /// Opens <html> and <body>, and selects <body>, as Chrome does.
    fn expand_default(&self) {
        for name in ["HTML", "BODY"] {
            if let Some(pos) = self.position_where(|n| n.name == name) {
                if let Some(row) = self.tree.row(pos) {
                    row.set_expanded(true);
                }
                if name == "BODY" {
                    self.selection.set_selected(pos);
                }
            }
        }
    }

    fn position_where(&self, f: impl Fn(&Node) -> bool) -> Option<u32> {
        (0..self.tree.n_items())
            .find(|&i| self.tree.row(i).and_upcast::<glib::Object>().and_then(|r| node_of(&r)).is_some_and(|n| f(&n)))
    }

    /// Opens the tree down to a node and selects it.
    fn reveal(&self, mut id: i64) {
        let mut path = Vec::new();
        let mut at = id;
        while let Some(node) = self.nodes.borrow().get(&at).cloned() {
            path.push(node.id);
            at = node.parent.get();
        }
        path.reverse();
        for ancestor in &path[..path.len().saturating_sub(1)] {
            if let Some(pos) = self.position_where(|n| n.id == *ancestor)
                && let Some(row) = self.tree.row(pos)
            {
                row.set_expanded(true);
            }
        }
        let mut position = self.position_where(|n| n.id == id);
        // (a short text is in its element's row)
        if position.is_none()
            && let Some(node) = self.nodes.borrow().get(&id).cloned()
        {
            id = node.parent.get();
            position = self.position_where(|n| n.id == id);
        }
        if let Some(pos) = position {
            self.selection.set_selected(pos);
            self.list.scroll_to(pos, gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT, None);
        }
    }

    /// The node a picker or the page's "Inspect" points at.
    pub fn reveal_backend(self: &Rc<Self>, session: &Rc<DevTools>, backend: i64) {
        if self.top.n_items() == 0 {
            *self.pending_reveal.borrow_mut() = Some((session.clone(), backend));
            self.load_document();
            return;
        }
        let weak = Rc::downgrade(self);
        let number = self.number(session);
        session.call("DOM.pushNodesByBackendIdsToFrontend", json!({ "backendNodeIds": [backend] }), move |r| {
            let (Some(e), Ok(r)) = (weak.upgrade(), r) else { return };
            if let Some(id) = r.pointer("/nodeIds/0").and_then(Value::as_i64) {
                e.reveal(number * OF_SESSION + id);
            }
        });
    }

    /// Inspect the element at a point of the page (CSS pixels).
    pub fn inspect_at(self: &Rc<Self>, x: i32, y: i32) {
        self.inspect_in(self.page.session.clone(), x, y);
    }

    fn inspect_in(self: &Rc<Self>, session: Rc<DevTools>, x: i32, y: i32) {
        let (weak, s) = (Rc::downgrade(self), session.clone());
        let params = json!({ "x": x, "y": y, "includeUserAgentShadowDOM": false, "ignorePointerEventsNone": true });
        session.call("DOM.getNodeForLocation", params, move |r| {
            let (Some(e), Ok(r)) = (weak.upgrade(), r) else { return };
            let Some(backend) = r.get("backendNodeId").and_then(Value::as_i64) else { return };
            if e.others.borrow().is_empty() {
                return e.reveal_backend(&s, backend);
            }
            // a frame of another site knows itself what is there
            let node = json!({ "backendNodeId": backend });
            let session = s.clone();
            session.clone().call("DOM.describeNode", node.clone(), move |r| {
                let Some(e) = weak.upgrade() else { return };
                let frame = r.ok().and_then(|r| Some(r.pointer("/node/frameId")?.as_str()?.to_string()));
                let inner = e.others.borrow().iter().find(|(_, id)| Some(id) == frame.as_ref()).map(|(s, _)| s.clone());
                let Some(inner) = inner else { return e.reveal_backend(&s, backend) };
                session.call("DOM.getBoxModel", node, move |r| {
                    let Some(e) = weak.upgrade() else { return };
                    let r = r.unwrap_or_default();
                    let of = |n: usize| r["model"]["content"][n].as_f64().unwrap_or(0.0) as i32;
                    e.inspect_in(inner, x - of(0), y - of(1));
                });
            });
        });
    }

    fn select(self: &Rc<Self>, node: &Rc<Node>) {
        self.selected.set(node.id);
        self.editing.set(false);
        let forced = self.forced.borrow().get(&node.id).cloned().unwrap_or_default();
        for (state, button) in STATES.iter().zip(&self.states) {
            // (not taken for a click: `selected` has no states to compare to)
            self.selected.set(0);
            button.set_active(forced.contains(state));
            self.selected.set(node.id);
        }
        if node.expandable() {
            self.request_children(node);
        }
        while let Some(c) = self.rules.first_child() {
            self.rules.remove(&c);
        }
        self.computed.remove_all();
        if node.kind != 1 {
            return;
        }
        // $0 in the console
        self.send(node.id, "DOM.setInspectedNode", json!({}));
        self.load_styles(node.id);
        let (session, id) = self.on(node.id);
        self.on_select.borrow().iter().for_each(|f| f(&session, id));
    }

    /// The styles again, a moment from now: once for all that changes until
    /// then.
    fn reload_styles(self: &Rc<Self>) {
        if self.reload_due.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(100), move || {
            let Some(e) = weak.upgrade() else { return };
            e.reload_due.set(false);
            let id = e.selected.get();
            if e.nodes.borrow().get(&id).is_some_and(|n| n.kind == 1) {
                e.load_styles(id);
            }
        });
    }

    fn load_styles(self: &Rc<Self>, id: i64) {
        if self.editing.get() {
            return self.stale.set(true);
        }
        let request = self.style_request.get() + 1;
        self.style_request.set(request);
        let (session, id) = self.on(id);
        let weak: Weak<Self> = Rc::downgrade(self);
        session.call("CSS.getMatchedStylesForNode", json!({ "nodeId": id }), move |r| {
            let (Some(e), Ok(r)) = (weak.upgrade(), r) else { return };
            if e.style_request.get() == request {
                // (typing began since it was asked)
                if e.editing.get() { e.stale.set(true) } else { e.show_rules(&r) }
            }
        });
        let weak: Weak<Self> = Rc::downgrade(self);
        session.call("CSS.getComputedStyleForNode", json!({ "nodeId": id }), move |r| {
            let (Some(e), Ok(r)) = (weak.upgrade(), r) else { return };
            if e.style_request.get() == request {
                e.show_computed(&r);
            }
        });
    }

    /// An entry in place of `instead` for a declaration. Enter, or going
    /// elsewhere, keeps what was typed (`done` gets it); Escape does not.
    fn type_in(self: &Rc<Self>, instead: &gtk::Widget, text: &str, done: impl Fn(&Rc<Self>, &str) + 'static) {
        let Some(row) = instead.parent().and_downcast::<gtk::Box>() else { return };
        self.editing.set(true);
        let entry = gtk::Entry::builder().text(text).hexpand(true).css_classes(["monospace"]).build();
        entry.update_property(&[gtk::accessible::Property::Label("Declaration")]);
        entry.set_placeholder_text(Some("property: value"));
        instead.set_visible(false);
        row.insert_child_after(&entry, Some(instead));
        entry.grab_focus();
        let (weak, before, instead) = (Rc::downgrade(self), text.to_string(), instead.downgrade());
        let finished = Cell::new(false);
        let finish = Rc::new(move |entry: &gtk::Entry, keep: bool| {
            if finished.replace(true) {
                return;
            }
            let text = entry.text().trim().to_string();
            // (out of the entry's own handlers)
            let (entry, instead) = (entry.clone(), instead.clone());
            glib::idle_add_local_once(move || {
                if let Some(row) = entry.parent().and_downcast::<gtk::Box>() {
                    row.remove(&entry);
                }
                if let Some(instead) = instead.upgrade() {
                    instead.set_visible(true);
                }
            });
            let Some(e) = weak.upgrade() else { return };
            e.editing.set(false);
            if keep && text != before {
                e.stale.set(false);
                done(&e, &text);
            } else if e.stale.take() {
                e.reload_styles();
            }
        });
        let f = finish.clone();
        entry.connect_activate(move |entry| f(entry, true));
        let keys = gtk::EventControllerKey::new();
        let f = finish.clone();
        keys.connect_key_pressed(move |keys, key, _, _| {
            if key != gdk::Key::Escape {
                return glib::Propagation::Proceed;
            }
            if let Some(entry) = keys.widget().and_downcast::<gtk::Entry>() {
                f(&entry, false);
            }
            glib::Propagation::Stop
        });
        entry.add_controller(keys);
        let focus = gtk::EventControllerFocus::new();
        focus.connect_leave(move |focus| {
            // (another window in front: still typing)
            if let Some(entry) = focus.widget().and_downcast::<gtk::Entry>()
                && entry.root().and_downcast::<gtk::Window>().is_none_or(|w| w.is_active())
            {
                finish(&entry, true);
            }
        });
        entry.add_controller(focus);
    }

    /// Writes a rule's declarations anew.
    fn set_style(self: &Rc<Self>, style: &Value, text: Option<String>) {
        let Some(text) = text else { return self.reload_styles() };
        let edit = json!({ "styleSheetId": style["styleSheetId"], "range": style["range"], "text": text });
        let weak = Rc::downgrade(self);
        self.on(self.selected.get()).0.call("CSS.setStyleTexts", json!({ "edits": [edit] }), move |r| {
            if let Err(e) = r {
                log::debug!("devtools: style not changed: {e}");
            }
            if let Some(e) = weak.upgrade() {
                e.reload_styles();
            }
        });
    }

    /// A rule with its declarations. `counts` tells whether the n-th of them
    /// does (or a stronger rule sets the same), `shown` which to show.
    fn rule_block(
        self: &Rc<Self>,
        rule: &Rule,
        counts: impl Fn(usize, &Value) -> bool,
        shown: impl Fn(&Value) -> bool,
    ) -> Option<gtk::Box> {
        let props: Vec<(usize, &Value)> =
            declarations(rule.style).into_iter().enumerate().filter(|(_, p)| shown(p)).collect();
        if props.is_empty() && rule.selector != "element.style" {
            return None;
        }
        let editable = rule.style.get("styleSheetId").is_some() && rule.style.get("range").is_some();
        let block = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(3)
            .css_classes(["card", "devtools-rule"])
            .build();
        if !rule.media.is_empty() {
            block.append(
                &gtk::Label::builder()
                    .label(&rule.media)
                    .xalign(0.0)
                    .margin_start(12)
                    .margin_end(12)
                    .margin_top(6)
                    .wrap(true)
                    .css_classes(["monospace", "caption", "dim-label"])
                    .build(),
            );
        }
        let head = gtk::Box::builder().spacing(6).margin_start(12).margin_end(12).margin_top(6).build();
        head.append(
            &gtk::Label::builder()
                .label(format!("{} {{", rule.selector))
                .xalign(0.0)
                .hexpand(true)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .selectable(true)
                .css_classes(["monospace", "heading"])
                .build(),
        );
        if !rule.origin.is_empty() {
            head.append(
                &gtk::Label::builder()
                    .label(&rule.origin)
                    .valign(gtk::Align::Start)
                    .ellipsize(gtk::pango::EllipsizeMode::Start)
                    .max_width_chars(28)
                    .css_classes(["caption", "dim-label"])
                    .build(),
            );
        }
        block.append(&head);
        for (n, p) in props {
            let important = if is(p, "important") { " !important" } else { "" };
            let value = str_of(p, "value").trim_end_matches("!important").trim();
            let declaration = format!("{}: {value}{important}", str_of(p, "name"));
            let text = format!("{declaration};");
            let label = gtk::Label::builder()
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .css_classes(["monospace"])
                .build();
            if counts(n, p) {
                label.set_label(&text);
            } else {
                label.set_markup(&format!("<s>{}</s>", esc(&text)));
                label.add_css_class("dim-label");
            }
            if !is(p, "disabled") && !holds(p) {
                label.set_tooltip_text(Some("Unknown property or value"));
            }
            let row = gtk::Box::builder().spacing(6).margin_start(12).margin_end(12).build();
            if !(editable && p.get("range").is_some()) {
                row.set_margin_start(24);
                label.set_selectable(true);
                row.append(&label);
                block.append(&row);
                continue;
            }
            let on = gtk::CheckButton::builder()
                .active(!is(p, "disabled"))
                .tooltip_text(format!("Use {declaration}"))
                .valign(gtk::Align::Start)
                .build();
            let (weak, style, property) = (Rc::downgrade(self), rule.style.clone(), p.clone());
            on.connect_toggled(move |b| {
                if let Some(e) = weak.upgrade() {
                    e.set_style(&style, styles::switched(&style, &property, b.is_active()));
                }
            });
            row.append(&on);
            let button = gtk::Button::builder()
                .child(&label)
                .hexpand(true)
                .css_classes(["flat", "devtools-declaration"])
                .build();
            let (weak, style, property) = (Rc::downgrade(self), rule.style.clone(), p.clone());
            button.connect_clicked(move |b| {
                let Some(e) = weak.upgrade() else { return };
                let (style, property) = (style.clone(), property.clone());
                e.type_in(b.upcast_ref(), &declaration, move |e, text| {
                    e.set_style(&style, styles::replaced(&style, &property, text));
                });
            });
            row.append(&button);
            block.append(&row);
        }
        let foot = gtk::Box::builder().spacing(6).margin_start(12).margin_end(12).margin_bottom(6).build();
        foot.append(&gtk::Label::builder().label("}").css_classes(["monospace", "heading"]).build());
        if editable {
            let add = gtk::Button::builder()
                .icon_name("list-add-symbolic")
                .tooltip_text(format!("Add Declaration to {}", rule.selector))
                .css_classes(["flat", "devtools-declaration"])
                .build();
            let (weak, style) = (Rc::downgrade(self), rule.style.clone());
            add.connect_clicked(move |b| {
                let Some(e) = weak.upgrade() else { return };
                let style = style.clone();
                e.type_in(b.upcast_ref(), "", move |e, text| e.set_style(&style, styles::added(&style, text)));
            });
            foot.append(&add);
        }
        block.append(&foot);
        Some(block)
    }

    /// The rules in the protocol's list of matches, the strongest first.
    fn rules_in<'a>(&self, matches: Option<&'a Value>) -> Vec<Rule<'a>> {
        let matches = matches.and_then(Value::as_array).into_iter().flatten().rev();
        matches.filter_map(|m| self.rule_in(m)).collect()
    }

    fn rule_in<'a>(&self, m: &'a Value) -> Option<Rule<'a>> {
        let rule = m.get("rule")?;
        // the selectors that match this element, not the whole list
        let selectors = rule.pointer("/selectorList/selectors").and_then(Value::as_array);
        let matching: Vec<&str> = m
            .get("matchingSelectors")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|i| selectors?.get(i.as_u64()? as usize))
            .map(|sel| str_of(sel, "text"))
            .collect();
        let selector = if matching.is_empty() {
            rule.pointer("/selectorList/text").and_then(Value::as_str).unwrap_or("").to_string()
        } else {
            matching.join(", ")
        };
        let origin = match str_of(rule, "origin") {
            "user-agent" => "user agent stylesheet".to_string(),
            _ => {
                let sheet = str_of(rule, "styleSheetId");
                let url = self
                    .sheets
                    .borrow()
                    .get(&(self.selected.get() / OF_SESSION, sheet.to_string()))
                    .cloned()
                    .unwrap_or_default();
                let name = url.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
                let name = if name.is_empty() { "<style>".to_string() } else { name };
                match rule.pointer("/style/range/startLine").and_then(Value::as_i64) {
                    Some(line) => format!("{name}:{}", line + 1),
                    None => name,
                }
            }
        };
        let media = rule.get("media").and_then(Value::as_array).into_iter().flatten().rev();
        let media: Vec<String> = media.map(|m| format!("@media {}", str_of(m, "text"))).collect();
        Some(Rule { selector, origin, media: media.join(" "), style: rule.get("style")? })
    }

    fn show_rules(self: &Rc<Self>, r: &Value) {
        while let Some(c) = self.rules.first_child() {
            self.rules.remove(&c);
        }
        let mut rules = Vec::new();
        if r.get("inlineStyle").is_some() {
            rules.push(Rule {
                selector: "element.style".into(),
                origin: String::new(),
                media: String::new(),
                style: &r["inlineStyle"],
            });
        }
        // most specific first, as Chrome shows them
        rules.extend(self.rules_in(r.get("matchedCSSRules")));
        self.append_rules(None, &rules, |_| true);
        let heading = |text: &str| {
            gtk::Label::builder().label(text).xalign(0.0).margin_top(6).css_classes(["heading", "dim-label"]).build()
        };
        for pseudo in r.get("pseudoElements").and_then(Value::as_array).into_iter().flatten() {
            let mut rules = self.rules_in(pseudo.get("matches"));
            // (only when the page has something to say about it)
            if rules.iter().any(|r| r.origin != "user agent stylesheet") {
                rules.retain(|r| r.origin != "user agent stylesheet");
                let title = heading(&format!("Pseudo ::{}", str_of(pseudo, "pseudoType")));
                self.append_rules(Some(title), &rules, |_| true);
            }
        }
        let mut parent = self.nodes.borrow().get(&self.selected.get()).map_or(0, |n| n.parent.get());
        for ancestor in r.get("inherited").and_then(Value::as_array).into_iter().flatten() {
            // (a shadow root is none of them)
            let mut node = self.nodes.borrow().get(&parent).cloned();
            while let Some(n) = node.clone().filter(|n| n.kind != 1) {
                node = self.nodes.borrow().get(&n.parent.get()).cloned();
            }
            parent = node.as_ref().map_or(0, |n| n.parent.get());
            let mut rules = Vec::new();
            if ancestor.get("inlineStyle").is_some() {
                rules.push(Rule {
                    selector: "style attribute".into(),
                    origin: String::new(),
                    media: String::new(),
                    style: &ancestor["inlineStyle"],
                });
            }
            rules.extend(self.rules_in(ancestor.get("matchedCSSRules")));
            rules.retain(|r| r.origin != "user agent stylesheet");
            let name = node.map_or("parent".into(), |n| n.local.clone());
            let title = heading(&format!("Inherited from {name}"));
            self.append_rules(Some(title), &rules, |p| styles::inherited(str_of(p, "name")));
        }
        if self.rules.first_child().is_none() {
            self.rules.append(&gtk::Label::builder().label("No styles").css_classes(["dim-label"]).build());
        }
    }

    /// `rules` below `title`, which goes with them when none has anything.
    fn append_rules(self: &Rc<Self>, title: Option<gtk::Label>, rules: &[Rule], shown: impl Fn(&Value) -> bool) {
        let won = winners(rules);
        let mut title = title;
        for (r, rule) in rules.iter().enumerate() {
            let counts = |n: usize, p: &Value| holds(p) && won.get(str_of(p, "name")) == Some(&(r, n));
            if let Some(block) = self.rule_block(rule, counts, &shown) {
                if let Some(title) = title.take() {
                    self.rules.append(&title);
                }
                self.rules.append(&block);
            }
        }
    }

    fn show_computed(&self, r: &Value) {
        self.computed.remove_all();
        let mut props: Vec<(String, String)> = r
            .get("computedStyle")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|p| (str_of(p, "name").to_string(), str_of(p, "value").to_string())).collect())
            .unwrap_or_default();
        props.sort();
        for (name, value) in props {
            let row =
                gtk::Box::builder().spacing(6).margin_start(6).margin_end(6).margin_top(3).margin_bottom(3).build();
            row.append(
                &gtk::Label::builder()
                    .label(&name)
                    .xalign(0.0)
                    .width_chars(22)
                    .max_width_chars(22)
                    .wrap(true)
                    .wrap_mode(gtk::pango::WrapMode::WordChar)
                    .css_classes(["monospace", "dim-label"])
                    .build(),
            );
            row.append(
                &gtk::Label::builder()
                    .label(&value)
                    .xalign(0.0)
                    .hexpand(true)
                    .wrap(true)
                    .wrap_mode(gtk::pango::WrapMode::WordChar)
                    .selectable(true)
                    .css_classes(["monospace"])
                    .build(),
            );
            let list_row = gtk::ListBoxRow::builder().child(&row).activatable(false).build();
            list_row.set_widget_name(&format!("{name} {}", value.to_lowercase()));
            self.computed.append(&list_row);
        }
    }

    /// The protocol's DOM, CSS and Overlay events.
    pub fn on_event(self: &Rc<Self>, from: &Rc<DevTools>, method: &str, p: &Value) {
        let number = self.number(from);
        let base = number * OF_SESSION;
        let id_of = |key: &str| base + p.get(key).and_then(Value::as_i64).unwrap_or(0);
        let node = |key: &str| self.nodes.borrow().get(&id_of(key)).cloned();
        match method {
            "DOM.documentUpdated" => match number {
                0 => self.load_document(),
                _ => {
                    let frame = self.others.borrow()[number as usize - 1].1.clone();
                    self.graft(&frame);
                }
            },
            "DOM.setChildNodes" => {
                if let (Some(parent), Some(kids)) = (node("parentId"), p.get("nodes").and_then(Value::as_array)) {
                    let shape = parent.shape();
                    self.set_children(&parent, kids);
                    self.reshape(&parent, shape);
                }
            }
            "DOM.childNodeInserted" => {
                let Some(parent) = node("parentNodeId") else { return };
                let shape = parent.shape();
                parent.child_count.set(parent.child_count.get() + 1);
                if !parent.loaded.get() {
                    return self.reshape(&parent, shape);
                }
                let Some(v) = p.get("node") else { return };
                let child = self.parse(v, parent.id, None);
                if child.is_blank_text() {
                    return;
                }
                let previous = id_of("previousNodeId");
                let store = &parent.children;
                let at = (0..store.n_items())
                    .find(|&i| store.item(i).and_then(|o| node_of(&o)).is_some_and(|n| n.id == previous))
                    .map_or(0, |i| i + 1);
                store.insert(at, &glib::BoxedAnyObject::new(child));
                self.reshape(&parent, shape);
            }
            "DOM.childNodeRemoved" => {
                let Some(parent) = node("parentNodeId") else { return };
                let shape = parent.shape();
                let id = id_of("nodeId");
                let store = &parent.children;
                if let Some(i) =
                    (0..store.n_items()).find(|&i| store.item(i).and_then(|o| node_of(&o)).is_some_and(|n| n.id == id))
                {
                    store.remove(i);
                }
                self.nodes.borrow_mut().remove(&id);
                parent.child_count.set((parent.child_count.get() - 1).max(0));
                self.reshape(&parent, shape);
            }
            "DOM.childNodeCountUpdated" => {
                if let Some(n) = node("nodeId") {
                    let shape = n.shape();
                    n.child_count.set(id_of("childNodeCount") - base);
                    self.reshape(&n, shape);
                }
            }
            "DOM.attributeModified" => {
                if let Some(n) = node("nodeId") {
                    let (name, value) = (str_of(p, "name").to_string(), str_of(p, "value").to_string());
                    {
                        let mut attrs = n.attrs.borrow_mut();
                        match attrs.iter_mut().find(|(k, _)| *k == name) {
                            Some(a) => a.1 = value,
                            None => attrs.push((name, value)),
                        }
                    }
                    self.attributes_changed(&n);
                }
            }
            "DOM.attributeRemoved" => {
                if let Some(n) = node("nodeId") {
                    let name = str_of(p, "name");
                    n.attrs.borrow_mut().retain(|(k, _)| k != name);
                    self.attributes_changed(&n);
                }
            }
            "DOM.characterDataModified" => {
                if let Some(n) = node("nodeId") {
                    // (short text is shown in its element's row)
                    let parent = self.nodes.borrow().get(&n.parent.get()).cloned();
                    let shape = parent.as_ref().map(|p| p.shape());
                    *n.value.borrow_mut() = str_of(p, "characterData").to_string();
                    self.redraw(&n);
                    if let (Some(parent), Some(shape)) = (parent, shape) {
                        self.reshape(&parent, shape);
                    }
                }
            }
            // a script set `element.style`: what it is now has to be asked
            "DOM.inlineStyleInvalidated" => {
                for id in p.get("nodeIds").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_i64) {
                    let weak = Rc::downgrade(self);
                    from.call("DOM.getAttributes", json!({ "nodeId": id }), move |r| {
                        let id = base + id;
                        let (Some(e), Ok(r)) = (weak.upgrade(), r) else { return };
                        let Some(n) = e.nodes.borrow().get(&id).cloned() else { return };
                        *n.attrs.borrow_mut() = attributes(&r);
                        e.attributes_changed(&n);
                    });
                }
            }
            "CSS.styleSheetAdded" => {
                if let Some(h) = p.get("header") {
                    self.sheets
                        .borrow_mut()
                        .insert((number, str_of(h, "styleSheetId").to_string()), str_of(h, "sourceURL").to_string());
                }
            }
            "CSS.styleSheetChanged" => self.reload_styles(),
            "Overlay.inspectNodeRequested" => {
                self.picker.set_active(false);
                if let Some(backend) = p.get("backendNodeId").and_then(Value::as_i64) {
                    self.reveal_backend(from, backend);
                }
            }
            "Overlay.inspectModeCanceled" => self.picker.set_active(false),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn rows_are_marked_up() {
        let v = json!({"nodeId": 5, "nodeType": 1, "nodeName": "DIV", "localName": "div", "childNodeCount": 0,
                       "attributes": ["class", "a&b", "hidden", ""]});
        let attrs = v["attributes"].as_array().unwrap();
        assert_eq!(attrs.len(), 4);
        assert_eq!(super::truncate(&"x".repeat(130)).chars().count(), super::MAX_TEXT + 1);
        assert_eq!(super::esc("a&b<"), "a&amp;b&lt;");
    }

    #[test]
    fn the_strongest_counts() {
        use super::*;
        let style = |props: Value| json!({ "cssProperties": props });
        let p = |name: &str, important: bool, more: &str| json!({"name": name, "important": important, "range": {}, "disabled": more == "off", "parsedOk": more != "bad"});
        let first =
            style(json!([p("color", false, ""), p("top", false, ""), p("top", false, ""), p("left", false, "off")]));
        let second =
            style(json!([p("color", true, ""), p("left", false, ""), p("right", false, "bad"), {"name": "rest"}]));
        let rule = |style| Rule { selector: String::new(), origin: String::new(), media: String::new(), style };
        let won = winners(&[rule(&first), rule(&second)]);
        assert_eq!((won["color"], won["top"], won["left"]), ((1, 0), (0, 2), (1, 1)));
        assert_eq!(won.len(), 3);
    }

    #[gtk::test]
    fn every_kind_of_row() {
        use super::*;
        adw::init().unwrap();
        let node = |kind, name: &str, value: &str, shadow: &str| Node {
            id: 1,
            parent: Cell::new(0),
            kind,
            name: name.into(),
            local: String::new(),
            value: RefCell::new(value.into()),
            attrs: RefCell::default(),
            child_count: Cell::new(0),
            children: gio::ListStore::new::<glib::BoxedAnyObject>(),
            loaded: Cell::new(false),
            requested: Cell::new(false),
            label: glib::WeakRef::new(),
            shadow: shadow.into(),
            shadow_free: Cell::new(true),
            frame: String::new(),
        };
        let manager = adw::StyleManager::default();
        for scheme in [adw::ColorScheme::ForceDark, adw::ColorScheme::ForceLight] {
            manager.set_color_scheme(scheme);
            let p = palette();
            assert_eq!(node(9, "", "", "").markup(), "#document");
            assert!(node(11, "", "", "#shadow-root (open)").markup().contains("#shadow-root (open)"));
            assert_eq!(node(7, "a&b", "", "").markup(), "a&amp;b");
            assert!(node(3, "", " hi ", "").markup().contains("\"hi\""));
            assert!(node(8, "", "note", "").markup().contains(p.comment));
            assert!(node(10, "html", "", "").markup().contains("&lt;!DOCTYPE html"));
            assert!(node(1, "BR", "", "").markup().ends_with("&gt;</span>"));
        }
        assert_ne!(
            {
                manager.set_color_scheme(adw::ColorScheme::ForceDark);
                palette().tag
            },
            {
                manager.set_color_scheme(adw::ColorScheme::ForceLight);
                palette().tag
            }
        );
        manager.set_color_scheme(adw::ColorScheme::Default);
    }

    #[gtk::test]
    fn a_frame_of_another_site() {
        use super::*;
        adw::init().unwrap();
        let page = Page::new(DevTools::without_page());
        let e = Elements::new(page.clone());
        let target = json!({"sessionId": "s", "targetInfo": {"targetId": "F", "type": "iframe", "url": "u"}});
        let frame = page.attached(&target).unwrap();
        e.attached(&frame);
        let v = json!({"nodeId": 1, "nodeType": 1, "nodeName": "IFRAME", "localName": "iframe", "frameId": "F"});
        let owner = e.parse(&v, 0, None);
        assert_eq!((e.number(&frame.session), e.owner("F").map(|n| n.id)), (1, Some(1)));
        let inner = json!({"nodeId": 1, "nodeType": 9, "nodeName": "#document", "childNodeCount": 1,
                           "children": [{"nodeId": 2, "nodeType": 1, "nodeName": "B", "localName": "b"}]});
        let document = e.parse_in(OF_SESSION, &inner, owner.id, None);
        assert_eq!((document.id, document.parent.get()), (OF_SESSION + 1, 1));
        assert_eq!(e.on(OF_SESSION + 2).1, 2);
        assert_eq!(e.on(OF_SESSION + 2).0.id(), Some("s"));
        // the same number in the page is another node
        let changed = json!({"nodeId": 2, "name": "id", "value": "x"});
        e.on_event(&page.session, "DOM.attributeModified", &changed);
        assert!(e.nodes.borrow()[&(OF_SESSION + 2)].attrs.borrow().is_empty());
        e.on_event(&frame.session, "DOM.attributeModified", &changed);
        assert_eq!(e.nodes.borrow()[&(OF_SESSION + 2)].attrs.borrow().len(), 1);
        e.detached(&frame);
        assert_eq!(e.nodes.borrow().len(), 1);
        assert!(e.owner("F").is_some_and(|n| n.children.n_items() == 0));
    }
}
