//! The Elements panel: the page's DOM as a tree (loaded as it is opened and
//! kept current from the page's DOM events), the element under the pointer
//! highlighted in the page, a picker, and the selected element's matched
//! and computed styles.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use serde_json::{Value, json};
use surf_engine::DevTools;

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

pub(crate) struct Elements {
    pub root: gtk::Box,
    session: Rc<DevTools>,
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
    /// Stylesheet id → its URL (CSS.styleSheetAdded).
    sheets: RefCell<HashMap<String, String>>,
    selected: Cell<i64>,
    /// Counts style requests: an older reply is dropped.
    style_request: Cell<u64>,
    /// A node to reveal once the document has loaded.
    pending_reveal: Cell<Option<i64>>,
    loading: Cell<bool>,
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
    pub fn new(session: Rc<DevTools>) -> Rc<Self> {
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
        bar.append(
            &gtk::Label::builder().label("Elements").css_classes(["dim-label"]).hexpand(true).xalign(0.0).build(),
        );

        let rules = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .margin_start(8)
            .margin_end(8)
            .margin_top(8)
            .margin_bottom(8)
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
            .margin_top(4)
            .margin_bottom(4)
            .build();
        let styles = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        styles.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        styles.append(&switcher);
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

        let elements = Rc::new(Self {
            root,
            session,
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
            pending_reveal: Cell::new(None),
            loading: Cell::new(false),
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
                e.session
                    .send("Overlay.setInspectMode", json!({ "mode": mode, "highlightConfig": highlight_config() }));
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
        // leaving the tree: no element highlighted
        let motion = gtk::EventControllerMotion::new();
        let s = Rc::downgrade(&elements);
        motion.connect_leave(move |_| {
            if let Some(e) = s.upgrade() {
                e.session.send("Overlay.hideHighlight", json!({}));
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

    /// `el.copy-html`, `el.scroll`, `el.delete` (a node id each).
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
            e.session.call("DOM.getOuterHTML", json!({ "nodeId": id }), move |r| {
                if let Ok(r) = r {
                    root.clipboard().set_text(str_of(&r, "outerHTML"));
                }
            });
        });
        add("scroll", |e, id| e.session.send("DOM.scrollIntoViewIfNeeded", json!({ "nodeId": id })));
        add("delete", |e, id| e.session.send("DOM.removeNode", json!({ "nodeId": id })));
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
        menu.append_item(&item("Copy outerHTML", "el.copy-html"));
        menu.append_item(&item("Scroll into View", "el.scroll"));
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

    fn highlight(&self, id: i64) {
        self.session.send("Overlay.highlightNode", json!({ "nodeId": id, "highlightConfig": highlight_config() }));
    }

    /// Reads a protocol Node (and the children it carries) into the tree.
    fn parse(&self, v: &Value, parent: i64, store: Option<gio::ListStore>) -> Rc<Node> {
        let node = Rc::new(Node {
            id: v.get("nodeId").and_then(Value::as_i64).unwrap_or(0),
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
        });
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
        self.session.send("DOM.requestChildNodes", json!({ "nodeId": node.id, "depth": 1 }));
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
        self.session.call("DOM.getDocument", json!({ "depth": 3 }), move |r| {
            let Some(e) = weak.upgrade() else { return };
            e.loading.set(false);
            let Ok(r) = r else { return };
            let Some(root) = r.get("root") else { return };
            e.nodes.borrow_mut().clear();
            e.top.remove_all();
            e.parse(root, 0, Some(e.top.clone()));
            e.expand_default();
            if let Some(id) = e.pending_reveal.take() {
                e.reveal_backend(id);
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
    fn reveal(&self, id: i64) {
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
        if let Some(pos) = self.position_where(|n| n.id == id) {
            self.selection.set_selected(pos);
            self.list.scroll_to(pos, gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT, None);
        }
    }

    /// The node a picker or the page's "Inspect" points at.
    pub fn reveal_backend(self: &Rc<Self>, backend: i64) {
        if self.top.n_items() == 0 {
            self.pending_reveal.set(Some(backend));
            self.load_document();
            return;
        }
        let weak = Rc::downgrade(self);
        self.session.call("DOM.pushNodesByBackendIdsToFrontend", json!({ "backendNodeIds": [backend] }), move |r| {
            let (Some(e), Ok(r)) = (weak.upgrade(), r) else { return };
            if let Some(id) = r.pointer("/nodeIds/0").and_then(Value::as_i64) {
                e.reveal(id);
            }
        });
    }

    /// Inspect the element at a point of the page (CSS pixels).
    pub fn inspect_at(self: &Rc<Self>, x: i32, y: i32) {
        let weak = Rc::downgrade(self);
        self.session.call(
            "DOM.getNodeForLocation",
            json!({ "x": x, "y": y, "includeUserAgentShadowDOM": false, "ignorePointerEventsNone": true }),
            move |r| {
                let (Some(e), Ok(r)) = (weak.upgrade(), r) else { return };
                if let Some(backend) = r.get("backendNodeId").and_then(Value::as_i64) {
                    e.reveal_backend(backend);
                }
            },
        );
    }

    fn select(self: &Rc<Self>, node: &Rc<Node>) {
        self.selected.set(node.id);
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
        self.session.send("DOM.setInspectedNode", json!({ "nodeId": node.id }));
        self.load_styles(node.id);
    }

    fn load_styles(self: &Rc<Self>, id: i64) {
        let request = self.style_request.get() + 1;
        self.style_request.set(request);
        let weak: Weak<Self> = Rc::downgrade(self);
        self.session.call("CSS.getMatchedStylesForNode", json!({ "nodeId": id }), move |r| {
            let (Some(e), Ok(r)) = (weak.upgrade(), r) else { return };
            if e.style_request.get() == request {
                e.show_rules(&r);
            }
        });
        let weak: Weak<Self> = Rc::downgrade(self);
        self.session.call("CSS.getComputedStyleForNode", json!({ "nodeId": id }), move |r| {
            let (Some(e), Ok(r)) = (weak.upgrade(), r) else { return };
            if e.style_request.get() == request {
                e.show_computed(&r);
            }
        });
    }

    fn rule_block(&self, selector: &str, origin: &str, style: &Value) -> Option<gtk::Box> {
        let props = style.get("cssProperties").and_then(Value::as_array)?;
        // what the author wrote (with a source range); the user agent's all
        let authored: Vec<&Value> = props.iter().filter(|p| p.get("range").is_some()).collect();
        let shown: Vec<&Value> = if authored.is_empty() { props.iter().collect() } else { authored };
        if shown.is_empty() && selector != "element.style" {
            return None;
        }
        let block = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .css_classes(["card", "devtools-rule"])
            .build();
        let head = gtk::Box::builder().spacing(8).margin_start(8).margin_end(8).margin_top(6).build();
        head.append(
            &gtk::Label::builder()
                .label(format!("{selector} {{"))
                .xalign(0.0)
                .hexpand(true)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .selectable(true)
                .css_classes(["monospace", "heading"])
                .build(),
        );
        if !origin.is_empty() {
            head.append(
                &gtk::Label::builder()
                    .label(origin)
                    .valign(gtk::Align::Start)
                    .ellipsize(gtk::pango::EllipsizeMode::Start)
                    .max_width_chars(28)
                    .css_classes(["caption", "dim-label"])
                    .build(),
            );
        }
        block.append(&head);
        for p in shown {
            let important =
                if p.get("important").and_then(Value::as_bool).unwrap_or(false) { " !important" } else { "" };
            let value = str_of(p, "value").trim_end_matches("!important").trim();
            let text = format!("{}: {value}{important};", str_of(p, "name"));
            let label = gtk::Label::builder()
                .xalign(0.0)
                .margin_start(24)
                .margin_end(8)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .selectable(true)
                .css_classes(["monospace"])
                .build();
            if p.get("disabled").and_then(Value::as_bool).unwrap_or(false) {
                label.set_markup(&format!("<s>{}</s>", esc(&text)));
                label.add_css_class("dim-label");
            } else {
                label.set_label(&text);
            }
            block.append(&label);
        }
        block.append(
            &gtk::Label::builder()
                .label("}")
                .xalign(0.0)
                .margin_start(8)
                .margin_bottom(6)
                .css_classes(["monospace", "heading"])
                .build(),
        );
        Some(block)
    }

    fn show_rules(&self, r: &Value) {
        while let Some(c) = self.rules.first_child() {
            self.rules.remove(&c);
        }
        if let Some(inline) = r.get("inlineStyle")
            && let Some(b) = self.rule_block("element.style", "", inline)
        {
            self.rules.append(&b);
        }
        let matched = r.get("matchedCSSRules").and_then(Value::as_array).cloned().unwrap_or_default();
        // most specific first, as Chrome shows them
        for m in matched.iter().rev() {
            let Some(rule) = m.get("rule") else { continue };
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
            let joined = matching.join(", ");
            let selector = if matching.is_empty() {
                rule.pointer("/selectorList/text").and_then(Value::as_str).unwrap_or("")
            } else {
                joined.as_str()
            };
            let origin = match str_of(rule, "origin") {
                "user-agent" => "user agent stylesheet".to_string(),
                _ => {
                    let sheet = str_of(rule, "styleSheetId");
                    let url = self.sheets.borrow().get(sheet).cloned().unwrap_or_default();
                    let name = url.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
                    let name = if name.is_empty() { "<style>".to_string() } else { name };
                    match rule.pointer("/style/range/startLine").and_then(Value::as_i64) {
                        Some(line) => format!("{name}:{}", line + 1),
                        None => name,
                    }
                }
            };
            if let Some(style) = rule.get("style")
                && let Some(b) = self.rule_block(selector, &origin, style)
            {
                self.rules.append(&b);
            }
        }
        if self.rules.first_child().is_none() {
            self.rules.append(&gtk::Label::builder().label("No styles").css_classes(["dim-label"]).build());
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
                gtk::Box::builder().spacing(8).margin_start(8).margin_end(8).margin_top(1).margin_bottom(1).build();
            row.append(
                &gtk::Label::builder()
                    .label(&name)
                    .xalign(0.0)
                    .width_chars(22)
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
    pub fn on_event(self: &Rc<Self>, method: &str, p: &Value) {
        let id_of = |key: &str| p.get(key).and_then(Value::as_i64).unwrap_or(0);
        let node = |key: &str| self.nodes.borrow().get(&id_of(key)).cloned();
        match method {
            "DOM.documentUpdated" => {
                self.load_document();
            }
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
                    n.child_count.set(id_of("childNodeCount"));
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
                    self.session.call("DOM.getAttributes", json!({ "nodeId": id }), move |r| {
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
                        .insert(str_of(h, "styleSheetId").to_string(), str_of(h, "sourceURL").to_string());
                }
            }
            "Overlay.inspectNodeRequested" => {
                self.picker.set_active(false);
                if let Some(backend) = p.get("backendNodeId").and_then(Value::as_i64) {
                    self.reveal_backend(backend);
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
}
