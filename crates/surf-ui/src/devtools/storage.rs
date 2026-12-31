//! The Application panel: what the page keeps on this computer. Its local
//! and session storage, cookies, databases, caches and service workers, to
//! look at, change and delete.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use serde_json::{Value, json};
use surf_engine::DevTools;

use super::page::Page;
use super::{network, remote};

/// Entries read of a database's store or a cache.
const PAGE: usize = 500;
/// Largest value shown.
const MAX_VALUE: usize = 200_000;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Local,
    Session,
    Cookies,
    Databases,
    Caches,
    Workers,
}

const KINDS: [(Kind, &str); 6] = [
    (Kind::Local, "Local Storage"),
    (Kind::Session, "Session Storage"),
    (Kind::Cookies, "Cookies"),
    (Kind::Databases, "IndexedDB"),
    (Kind::Caches, "Cache Storage"),
    (Kind::Workers, "Service Workers"),
];

/// Where entries of a kind are: a frame's storage, a database's store, a
/// cache.
#[derive(Clone, Debug, PartialEq)]
struct Place {
    label: String,
    data: Value,
    /// The session of the frame it is of; None: the page's.
    session: Option<String>,
}

#[derive(Clone, Default)]
struct Entry {
    key: String,
    /// One line of it.
    value: String,
    /// All that is known.
    details: String,
    /// What the protocol calls it by.
    data: Value,
    /// A JavaScript value, to open.
    object: Option<Value>,
}

pub(crate) struct Storage {
    pub root: gtk::Box,
    page_sessions: Rc<Page>,
    kinds: gtk::DropDown,
    places: gtk::DropDown,
    place_names: gtk::StringList,
    place_list: RefCell<Vec<Place>>,
    store: gio::ListStore,
    selection: gtk::SingleSelection,
    filter: gtk::SearchEntry,
    empty: gtk::Label,
    usage: gtk::Label,
    add: gtk::Button,
    details: gtk::Box,
    detail: gtk::Box,
    edit: gtk::Button,
    /// The page: its frame, URL and origin.
    page: RefCell<(String, String, String)>,
    /// Its frames, one for each origin.
    frames: RefCell<Vec<Place>>,
    /// Counts what is asked for: older replies are dropped.
    request: Cell<u64>,
    refresh_due: Cell<bool>,
    /// The page's service workers: registration id → itself, its newest
    /// version.
    workers: RefCell<Vec<(Value, Value)>>,
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn list<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    v.get(key).and_then(Value::as_array).into_iter().flatten()
}

fn entry_of(item: &glib::Object) -> Entry {
    item.downcast_ref::<glib::BoxedAnyObject>().expect("an entry").borrow::<Entry>().clone()
}

/// The first line of a text, as much as a row can show.
fn one_line(text: &str) -> String {
    text.chars().take(200).map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// JSON with its lines, anything else as it is.
fn pretty(text: &str) -> String {
    let structured = text.trim_start().starts_with(['{', '[']);
    let json = structured.then(|| serde_json::from_str::<Value>(text).ok()).flatten();
    json.and_then(|v| serde_json::to_string_pretty(&v).ok()).unwrap_or_else(|| text.to_string())
}

fn date(seconds: f64) -> String {
    let date = glib::DateTime::from_unix_local(seconds as i64).and_then(|d| d.format("%x %X"));
    date.map_or_else(|_| seconds.to_string(), |d| d.to_string())
}

fn cookie_entry(c: &Value) -> Entry {
    let mut details = pretty(str_of(c, "value"));
    details.push_str(&format!("\n\nDomain: {}\nPath: {}", str_of(c, "domain"), str_of(c, "path")));
    let expires = c.get("expires").and_then(Value::as_f64).filter(|e| *e > 0.0);
    details.push_str(&format!("\nExpires: {}", expires.map_or("with the session".into(), date)));
    let flag = |key: &str| c.get(key).and_then(Value::as_bool).unwrap_or(false);
    for (key, label) in [("secure", "Secure"), ("httpOnly", "HttpOnly")] {
        details.push_str(&format!("\n{label}: {}", if flag(key) { "yes" } else { "no" }));
    }
    if !str_of(c, "sameSite").is_empty() {
        details.push_str(&format!("\nSameSite: {}", str_of(c, "sameSite")));
    }
    Entry { key: str_of(c, "name").into(), value: one_line(str_of(c, "value")), details, data: c.clone(), object: None }
}

/// What `Network.setCookie` takes for a cookie like `c`: one for its host
/// alone has no domain, but the URL of that host.
fn cookie_params(c: &Value) -> Value {
    let mut p = json!({});
    for key in ["name", "value", "path", "secure", "httpOnly", "sameSite", "partitionKey"] {
        if let Some(v) = c.get(key).filter(|v| **v != json!("")) {
            p[key] = v.clone();
        }
    }
    let domain = str_of(c, "domain");
    let scheme = if c.get("secure") == Some(&json!(true)) { "https" } else { "http" };
    p["url"] = format!("{scheme}://{}{}", domain.trim_start_matches('.'), str_of(c, "path")).into();
    if domain.starts_with('.') {
        p["domain"] = domain.into();
    }
    if let Some(expires) = c.get("expires").filter(|e| e.as_f64().is_some_and(|e| e > 0.0)) {
        p["expires"] = expires.clone();
    }
    p
}

/// A key of a database as `IndexedDB.deleteObjectStoreEntries` takes it;
/// None for the kinds the panel does not delete by.
fn key_range(key: &Value) -> Option<Value> {
    let key = match str_of(key, "type") {
        "number" => json!({ "type": "number", "number": key.get("value")?.as_f64()? }),
        "string" => json!({ "type": "string", "string": key.get("value")?.as_str()? }),
        _ => return None,
    };
    Some(json!({ "lower": key, "upper": key, "lowerOpen": false, "upperOpen": false }))
}

/// Whether a page of this origin can keep anything: one without an origin of
/// its own (sandboxed, `data:`) has `://`.
fn keeps(origin: &str) -> bool {
    origin.find("://").is_some_and(|at| at > 0)
}

/// The frames in a session's tree, one for each origin.
fn origins(tree: &Value, session: Option<&str>, found: &mut Vec<Place>) {
    let frame = &tree["frame"];
    let origin = str_of(frame, "securityOrigin");
    if keeps(origin) && !found.iter().any(|p| p.label == origin) {
        found.push(Place {
            label: origin.into(),
            data: json!({ "frame": str_of(frame, "id"), "url": str_of(frame, "url") }),
            session: session.map(str::to_string),
        });
    }
    list(tree, "childFrames").for_each(|f| origins(f, session, found));
}

fn factory() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let row = gtk::Box::builder().spacing(8).homogeneous(true).margin_start(8).margin_end(8).build();
        let (key, value) = (super::code::line(""), super::code::line(""));
        value.add_css_class("dim-label");
        row.append(&key);
        row.append(&value);
        item.set_child(Some(&row));
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let (Some(row), Some(entry)) = (item.child(), item.item().map(|i| entry_of(&i))) else { return };
        item.set_accessible_label(&entry.key);
        if let Some(key) = row.first_child().and_downcast::<gtk::Label>() {
            key.set_label(&one_line(&entry.key));
            if let Some(value) = key.next_sibling().and_downcast::<gtk::Label>() {
                value.set_label(&entry.value);
            }
        }
    });
    factory
}

impl Storage {
    pub fn new(page: Rc<Page>) -> Rc<Self> {
        let labels: Vec<&str> = KINDS.iter().map(|(_, l)| *l).collect();
        let kinds = gtk::DropDown::from_strings(&labels);
        super::name(&kinds, "Storage");
        let place_names = gtk::StringList::new(&[]);
        let places = gtk::DropDown::builder()
            .model(&place_names)
            .factory(&super::sources::file_factory())
            .hexpand(true)
            .visible(false)
            .build();
        super::name(&places, "Where");
        let button = |icon: &str, tooltip: &str| {
            let b = crate::ui::icon_button(icon, tooltip);
            b.add_css_class("flat");
            b
        };
        let add = button("list-add-symbolic", "Add Entry");
        let refresh = button("view-refresh-symbolic", "Refresh");
        let clear = button("user-trash-symbolic", "Delete All of These");
        let bar = gtk::Box::builder().spacing(6).margin_start(6).margin_end(6).margin_top(6).margin_bottom(6).build();
        bar.append(&kinds);
        bar.append(&gtk::Box::builder().hexpand(true).build());
        for b in [&add, &refresh, &clear] {
            bar.append(b);
        }
        let filter = gtk::SearchEntry::builder().placeholder_text("Filter").hexpand(true).build();
        let second = gtk::Box::builder().spacing(6).margin_start(6).margin_end(6).margin_bottom(6).build();
        second.append(&filter);
        second.append(&places);

        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let f = filter.clone();
        let shown = gtk::CustomFilter::new(move |item| {
            let (words, entry) = (f.text().to_lowercase(), entry_of(item));
            words.is_empty() || format!("{}\n{}", entry.key, entry.value).to_lowercase().contains(&words)
        });
        let filtered = gtk::FilterListModel::new(Some(store.clone()), Some(shown.clone()));
        filter.connect_search_changed(move |_| shown.changed(gtk::FilterChange::Different));
        let selection = gtk::SingleSelection::builder().model(&filtered).autoselect(false).can_unselect(true).build();
        selection.set_selected(gtk::INVALID_LIST_POSITION);
        let view =
            gtk::ListView::builder().model(&selection).factory(&factory()).css_classes(["devtools-network"]).build();
        let empty = gtk::Label::builder().wrap(true).css_classes(["dim-label"]).can_target(false).build();
        let overlay = gtk::Overlay::builder()
            .child(&gtk::ScrolledWindow::builder().child(&view).hscrollbar_policy(gtk::PolicyType::Never).build())
            .vexpand(true)
            .build();
        overlay.add_overlay(&empty);

        let edit = gtk::Button::with_label("Edit…");
        let delete = gtk::Button::builder().label("Delete").css_classes(["destructive-action"]).build();
        let close = button("window-close-symbolic", "Close");
        let detail_bar = gtk::Box::builder().spacing(6).margin_start(6).margin_end(6).margin_top(6).build();
        detail_bar.append(&edit);
        detail_bar.append(&delete);
        detail_bar.append(&gtk::Box::builder().hexpand(true).build());
        detail_bar.append(&close);
        let detail = gtk::Box::builder().orientation(gtk::Orientation::Vertical).vexpand(true).build();
        let details = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).visible(false).build();
        details.append(&detail_bar);
        details.append(&detail);

        let usage = gtk::Label::builder().xalign(0.0).hexpand(true).css_classes(["caption", "dim-label"]).build();
        let clear_site = gtk::Button::builder().label("Clear Site Data…").css_classes(["flat"]).build();
        let footer =
            gtk::Box::builder().spacing(6).margin_start(8).margin_end(6).margin_top(2).margin_bottom(2).build();
        footer.append(&usage);
        footer.append(&clear_site);

        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        root.append(&bar);
        root.append(&second);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&super::split(&overlay, &details, 55));
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&footer);

        let storage = Rc::new(Self {
            root,
            page_sessions: page,
            kinds,
            places,
            place_names,
            place_list: RefCell::default(),
            store,
            selection,
            filter,
            empty,
            usage,
            add,
            details,
            detail,
            edit,
            page: RefCell::default(),
            frames: RefCell::default(),
            request: Cell::new(0),
            refresh_due: Cell::new(false),
            workers: RefCell::default(),
        });
        let on = |f: fn(&Rc<Storage>)| {
            let weak = Rc::downgrade(&storage);
            move || {
                if let Some(s) = weak.upgrade() {
                    f(&s);
                }
            }
        };
        let f = on(|s| {
            // (told of by events, from when they are turned on)
            s.page_sessions.send_documents("DOMStorage.enable", json!({}));
            s.page_sessions.session.send("ServiceWorker.enable", json!({}));
            s.refresh();
        });
        storage.root.connect_map(move |_| f());
        let f = on(|s| {
            s.place_list.borrow_mut().clear();
            s.filter.set_text("");
            s.refresh();
        });
        storage.kinds.connect_selected_notify(move |_| f());
        let f = on(|s| s.load());
        storage.places.connect_selected_notify(move |_| f());
        let f = on(|s| s.refresh());
        refresh.connect_clicked(move |_| f());
        let f = on(|s| s.clear());
        clear.connect_clicked(move |_| f());
        let f = on(|s| s.edit_entry(None));
        storage.add.connect_clicked(move |_| f());
        let f = on(|s| s.edit_entry(s.selected()));
        storage.edit.connect_clicked(move |_| f());
        let f = on(|s| {
            if let Some(entry) = s.selected() {
                s.delete(&entry);
            }
        });
        delete.connect_clicked(move |_| f());
        let f = on(|s| s.selection.set_selected(gtk::INVALID_LIST_POSITION));
        close.connect_clicked(move |_| f());
        let f = on(|s| s.show_details());
        storage.selection.connect_selected_item_notify(move |_| f());
        let f = on(|s| s.clear_site());
        clear_site.connect_clicked(move |_| f());
        storage
    }

    /// The session of that id; the page's when its frame is gone.
    fn session(&self, id: Option<&str>) -> Rc<DevTools> {
        self.page_sessions.of(id).unwrap_or_else(|| self.page_sessions.session.clone())
    }

    /// A frame of another site came or went.
    pub fn frames_changed(self: &Rc<Self>) {
        if self.root.is_mapped() {
            self.page_sessions.send_documents("DOMStorage.enable", json!({}));
        }
        self.refresh_soon();
    }

    fn kind(&self) -> Kind {
        KINDS[(self.kinds.selected() as usize).min(KINDS.len() - 1)].0
    }

    fn selected(&self) -> Option<Entry> {
        self.selection.selected_item().map(|i| entry_of(&i))
    }

    /// The session of the place chosen.
    fn place_session(&self) -> Rc<DevTools> {
        self.session(self.place().and_then(|p| p.session).as_deref())
    }

    fn place(&self) -> Option<Place> {
        self.place_list.borrow().get(self.places.selected() as usize).cloned()
    }

    /// Asks for something; its answer comes unless something newer was
    /// asked for meanwhile.
    fn ask(self: &Rc<Self>, method: &str, params: Value, f: impl FnOnce(&Rc<Self>, Value) + 'static) {
        self.ask_in(None, method, params, f);
    }

    /// [`Storage::ask`] of a frame's session.
    fn ask_in(
        self: &Rc<Self>,
        session: Option<&str>,
        method: &str,
        params: Value,
        f: impl FnOnce(&Rc<Self>, Value) + 'static,
    ) {
        let (weak, request) = (Rc::downgrade(self), self.request.get());
        self.session(session).call(method, params, move |r| {
            let Some(s) = weak.upgrade().filter(|s| s.request.get() == request) else { return };
            match r {
                Ok(r) => f(&s, r),
                Err(e) => s.show(Vec::new(), &e),
            }
        });
    }

    /// All of it anew: the page, the places, the entries.
    fn refresh(self: &Rc<Self>) {
        self.request.set(self.request.get() + 1);
        self.add.set_sensitive(matches!(self.kind(), Kind::Local | Kind::Session | Kind::Cookies));
        self.ask("Page.getFrameTree", json!({}), |s, r| {
            let mut frames = Vec::new();
            origins(&r["frameTree"], None, &mut frames);
            let frame = &r["frameTree"]["frame"];
            let of = |key: &str| str_of(frame, key).to_string();
            *s.page.borrow_mut() = (of("id"), of("url"), of("securityOrigin"));
            s.show_usage();
            // the frames of other sites tell of themselves
            let others = s.page_sessions.documents().iter().filter_map(|d| d.id().map(str::to_string)).collect();
            s.find_frames(others, frames);
        });
    }

    fn find_frames(self: &Rc<Self>, mut sessions: Vec<String>, mut found: Vec<Place>) {
        let Some(session) = sessions.pop() else { return self.frames_there(found) };
        let (weak, request) = (Rc::downgrade(self), self.request.get());
        // (one may go meanwhile: the others are listed all the same)
        self.session(Some(&session)).call("Page.getFrameTree", json!({}), move |r| {
            let Some(s) = weak.upgrade().filter(|s| s.request.get() == request) else { return };
            if let Ok(r) = r {
                origins(&r["frameTree"], Some(&session), &mut found);
            }
            s.find_frames(sessions, found);
        });
    }

    fn frames_there(self: &Rc<Self>, frames: Vec<Place>) {
        if frames.is_empty() {
            self.set_places(Vec::new());
            return self.show(Vec::new(), "This page cannot keep anything");
        }
        *self.frames.borrow_mut() = frames.clone();
        match self.kind() {
            Kind::Local | Kind::Session => {
                self.set_places(frames);
                self.load();
            }
            Kind::Cookies | Kind::Workers => {
                self.set_places(Vec::new());
                self.load();
            }
            Kind::Databases | Kind::Caches => self.find_places(frames, Vec::new()),
        }
    }

    /// The databases or caches of each frame, one frame after the other.
    fn find_places(self: &Rc<Self>, mut frames: Vec<Place>, mut found: Vec<Place>) {
        if frames.is_empty() {
            // (Chromium tells them in no order)
            found.sort_by(|a, b| a.label.cmp(&b.label));
            self.set_places(found);
            return self.load();
        }
        let frame = frames.remove(0);
        // (whose it is: when that is not the page itself)
        let of = if frame.label == self.page.borrow().2 { String::new() } else { format!("{}: ", frame.label) };
        let databases = self.kind() == Kind::Databases;
        let method = if databases { "IndexedDB.requestDatabaseNames" } else { "CacheStorage.requestCacheNames" };
        let session = frame.session.clone();
        let params = json!({ "frameId": frame.data["frame"] });
        self.ask_in(session.clone().as_deref(), "Storage.getStorageKeyForFrame", params, move |s, r| {
            let key = r["storageKey"].clone();
            let params = json!({ "storageKey": key });
            s.ask_in(session.clone().as_deref(), method, params, move |s, r| {
                if databases {
                    let names = list(&r, "databaseNames").filter_map(|n| Some(n.as_str()?.into())).collect();
                    let of = Place { label: of, data: key, session };
                    return s.find_stores(of, names, found, frames);
                }
                found.extend(list(&r, "caches").map(|c| Place {
                    label: format!("{of}{}", str_of(c, "cacheName")),
                    data: c.clone(),
                    session: session.clone(),
                }));
                s.find_places(frames, found);
            });
        });
    }

    /// The stores of each database, one database after the other.
    fn find_stores(self: &Rc<Self>, of: Place, mut names: Vec<String>, mut found: Vec<Place>, frames: Vec<Place>) {
        if names.is_empty() {
            return self.find_places(frames, found);
        }
        let name = names.remove(0);
        let params = json!({ "storageKey": of.data, "databaseName": name });
        self.ask_in(of.session.clone().as_deref(), "IndexedDB.requestDatabase", params, move |s, r| {
            for store in list(&r["databaseWithObjectStores"], "objectStores") {
                let store = str_of(store, "name");
                found.push(Place {
                    label: format!("{}{name} › {store}", of.label),
                    data: json!({ "storageKey": of.data, "databaseName": name, "objectStoreName": store }),
                    session: of.session.clone(),
                });
            }
            s.find_stores(of, names, found, frames);
        });
    }

    fn set_places(&self, places: Vec<Place>) {
        self.places.set_visible(
            places.len() > 1 || matches!(self.kind(), Kind::Databases | Kind::Caches) && !places.is_empty(),
        );
        if *self.place_list.borrow() == places {
            return;
        }
        let labels: Vec<&str> = places.iter().map(|p| p.label.as_str()).collect();
        // (which selects the first, and asks for its entries: once more than
        // needed, with the list there is by then)
        *self.place_list.borrow_mut() = places.clone();
        self.place_names.splice(0, self.place_names.n_items(), &labels);
    }

    /// The entries of the place chosen.
    fn load(self: &Rc<Self>) {
        self.request.set(self.request.get() + 1);
        let place = self.place();
        match self.kind() {
            kind @ (Kind::Local | Kind::Session) => {
                let Some(place) = place else { return self.show(Vec::new(), "") };
                let session = place.session.clone();
                self.with_storage(kind, &place, move |s, id| {
                    s.ask_in(
                        session.as_deref(),
                        "DOMStorage.getDOMStorageItems",
                        json!({ "storageId": id }),
                        |s, r| {
                            let entries = list(&r, "entries").map(|e| {
                                let of = |i: usize| e.get(i).and_then(Value::as_str).unwrap_or("").to_string();
                                Entry {
                                    key: of(0),
                                    value: one_line(&of(1)),
                                    details: pretty(&of(1)),
                                    data: of(1).into(),
                                    object: None,
                                }
                            });
                            s.show(entries.collect(), "");
                        },
                    );
                });
            }
            Kind::Cookies => {
                let urls: Vec<Value> = self.frames.borrow().iter().map(|f| f.data["url"].clone()).collect();
                self.ask("Network.getCookies", json!({ "urls": urls }), |s, r| {
                    s.show(list(&r, "cookies").map(cookie_entry).collect(), "");
                });
            }
            Kind::Databases => {
                let Some(place) = place else { return self.show(Vec::new(), "") };
                let (mut params, session) = (place.data, place.session);
                params["skipCount"] = 0.into();
                params["pageSize"] = PAGE.into();
                self.ask_in(session.as_deref(), "IndexedDB.requestData", params, |s, r| {
                    let entries = list(&r, "objectStoreDataEntries").map(|e| Entry {
                        key: remote::short(&e["primaryKey"], false),
                        value: one_line(&remote::short(&e["value"], true)),
                        details: String::new(),
                        data: e["primaryKey"].clone(),
                        object: Some(e["value"].clone()),
                    });
                    s.show(entries.collect(), "");
                });
            }
            Kind::Caches => {
                let Some(place) = place else { return self.show(Vec::new(), "") };
                let params = json!({ "cacheId": place.data["cacheId"], "skipCount": 0, "pageSize": PAGE });
                self.ask_in(place.session.as_deref(), "CacheStorage.requestEntries", params, |s, r| {
                    let entries = list(&r, "cacheDataEntries").map(|e| {
                        let status = e["responseStatus"].as_i64().unwrap_or(0);
                        let mut details =
                            format!("{} {}\nStatus: {status}", str_of(e, "requestMethod"), str_of(e, "requestURL"));
                        for h in list(e, "responseHeaders") {
                            details.push_str(&format!("\n{}: {}", str_of(h, "name"), str_of(h, "value")));
                        }
                        Entry {
                            key: str_of(e, "requestURL").into(),
                            value: format!("{status} {}", str_of(e, "responseType")),
                            details,
                            data: e.clone(),
                            object: None,
                        }
                    });
                    s.show(entries.collect(), "");
                });
            }
            Kind::Workers => self.show_workers(),
        }
    }

    /// The protocol's name for the storage of a place.
    fn with_storage(self: &Rc<Self>, kind: Kind, place: &Place, f: impl FnOnce(&Rc<Self>, Value) + 'static) {
        let params = json!({ "frameId": place.data["frame"] });
        self.ask_in(place.session.as_deref(), "Storage.getStorageKeyForFrame", params, move |s, r| {
            f(s, json!({ "storageKey": r["storageKey"], "isLocalStorage": kind == Kind::Local }));
        });
    }

    fn show(self: &Rc<Self>, entries: Vec<Entry>, problem: &str) {
        let label = match problem {
            "" => "Nothing here",
            problem => problem,
        };
        self.empty.set_label(label);
        self.empty.set_visible(entries.is_empty());
        let before = self.selected().map(|e| (e.key, e.data));
        let items: Vec<glib::BoxedAnyObject> = entries.into_iter().map(glib::BoxedAnyObject::new).collect();
        self.store.splice(0, self.store.n_items(), &items);
        // (the same one stays chosen: a cookie by its place too)
        let same = |e: &Entry| {
            let place = |v: &Value| (str_of(v, "domain").to_string(), str_of(v, "path").to_string());
            before.as_ref().is_some_and(|(key, data)| e.key == *key && place(&e.data) == place(data))
        };
        let at = (0..self.selection.n_items()).find(|i| self.selection.item(*i).is_some_and(|e| same(&entry_of(&e))));
        self.selection.set_selected(at.unwrap_or(gtk::INVALID_LIST_POSITION));
        self.show_details();
    }

    fn show_usage(self: &Rc<Self>) {
        let origin = self.page.borrow().2.clone();
        self.usage.set_label("");
        if !keeps(&origin) {
            return;
        }
        let weak = Rc::downgrade(self);
        self.session(None).call("Storage.getUsageAndQuota", json!({ "origin": origin }), move |r| {
            if let (Some(s), Ok(r)) = (weak.upgrade(), r) {
                let usage = r["usage"].as_f64().unwrap_or(0.0);
                s.usage.set_label(&format!("{} used by this site", network::size_text(usage)));
            }
        });
    }

    fn show_details(self: &Rc<Self>) {
        while let Some(c) = self.detail.first_child() {
            self.detail.remove(&c);
        }
        let entry = self.selected();
        self.details.set_visible(entry.is_some());
        let Some(entry) = entry else { return };
        self.edit.set_visible(self.add.is_sensitive());
        if let Some(object) = &entry.object {
            let value = remote::widget(&self.place_session(), None, object, true);
            value.set_margin_start(8);
            value.set_margin_end(8);
            self.detail.append(&gtk::ScrolledWindow::builder().child(&value).vexpand(true).build());
            return;
        }
        let view = super::text_view(&cut(&entry.details));
        let buffer = view.buffer();
        self.detail.append(&gtk::ScrolledWindow::builder().child(&view).vexpand(true).build());
        if self.kind() != Kind::Caches {
            return;
        }
        // what was kept, below its headers
        let Some(place) = self.place() else { return };
        let headers: Vec<Value> = list(&entry.data, "requestHeaders").cloned().collect();
        let params = json!({ "cacheId": place.data["cacheId"], "requestURL": entry.key, "requestHeaders": headers });
        self.place_session().call("CacheStorage.requestCachedResponse", params, move |r| {
            let Ok(r) = r else { return };
            let body = glib::base64_decode(str_of(&r["response"], "body"));
            let text = match String::from_utf8(body) {
                Ok(text) => pretty(&text),
                Err(e) => format!("({} of data)", network::size_text(e.as_bytes().len() as f64)),
            };
            buffer.insert(&mut buffer.end_iter(), &format!("\n\n{}", cut(&text)));
        });
    }

    /// Deletes an entry, and asks for the list again.
    fn delete(self: &Rc<Self>, entry: &Entry) {
        let key = entry.key.clone();
        match self.kind() {
            kind @ (Kind::Local | Kind::Session) => {
                let Some(place) = self.place() else { return };
                let session = self.place_session();
                self.with_storage(kind, &place, move |s, id| {
                    session.send("DOMStorage.removeDOMStorageItem", json!({ "storageId": id, "key": key }));
                    s.refresh();
                });
                // (which asks for the list again when it has the answer)
                return;
            }
            Kind::Cookies => {
                let mut params = json!({ "name": key, "domain": entry.data["domain"], "path": entry.data["path"] });
                if let Some(partition) = entry.data.get("partitionKey") {
                    params["partitionKey"] = partition.clone();
                }
                self.session(None).send("Network.deleteCookies", params);
            }
            Kind::Databases => {
                let (Some(place), Some(range)) = (self.place(), key_range(&entry.data)) else { return };
                let mut params = place.data;
                params["keyRange"] = range;
                self.place_session().send("IndexedDB.deleteObjectStoreEntries", params);
            }
            Kind::Caches => {
                let Some(place) = self.place() else { return };
                let params = json!({ "cacheId": place.data["cacheId"], "request": key });
                self.place_session().send("CacheStorage.deleteEntry", params);
            }
            Kind::Workers => self.session(None).send("ServiceWorker.unregister", json!({ "scopeURL": key })),
        }
        self.refresh();
    }

    /// Deletes all the entries of the place chosen.
    fn clear(self: &Rc<Self>) {
        match (self.kind(), self.place()) {
            (kind @ (Kind::Local | Kind::Session), Some(place)) => {
                let session = self.place_session();
                self.with_storage(kind, &place, move |s, id| {
                    session.send("DOMStorage.clear", json!({ "storageId": id }));
                    s.refresh();
                });
                return;
            }
            (Kind::Databases, Some(place)) => self.place_session().send("IndexedDB.clearObjectStore", place.data),
            (Kind::Caches, Some(place)) => {
                self.place_session().send("CacheStorage.deleteCache", json!({ "cacheId": place.data["cacheId"] }));
            }
            (Kind::Cookies | Kind::Workers, _) => {
                let all: Vec<Entry> = self.store.iter::<glib::Object>().flatten().map(|i| entry_of(&i)).collect();
                return all.iter().for_each(|e| self.delete(e));
            }
            _ => return,
        }
        self.refresh();
    }

    /// Everything the site keeps, after asking.
    fn clear_site(self: &Rc<Self>) {
        let origin = self.page.borrow().2.clone();
        if !keeps(&origin) {
            return;
        }
        let dialog = adw::AlertDialog::builder()
            .heading("Clear Site Data?")
            .body(format!(
                "Everything {origin} keeps on this computer is deleted, also its cookies: you may be signed out."
            ))
            .build();
        dialog.add_responses(&[("cancel", "_Cancel"), ("clear", "C_lear")]);
        dialog.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
        dialog.set_close_response("cancel");
        let weak = Rc::downgrade(self);
        dialog.connect_response(Some("clear"), move |_, _| {
            let Some(s) = weak.upgrade() else { return };
            let weak = weak.clone();
            let params = json!({ "origin": origin, "storageTypes": "all" });
            s.session(None).call("Storage.clearDataForOrigin", params, move |_| {
                if let Some(s) = weak.upgrade() {
                    s.refresh();
                }
            });
        });
        dialog.present(Some(&self.root));
    }

    /// A dialog to change `entry`, or to make one.
    fn edit_entry(self: &Rc<Self>, entry: Option<Entry>) {
        let kind = self.kind();
        let field = |title: &str, text: &str| adw::EntryRow::builder().title(title).text(text).build();
        let old = entry.as_ref().map(|e| e.data.clone()).unwrap_or(Value::Null);
        let value = if kind == Kind::Cookies { str_of(&old, "value") } else { old.as_str().unwrap_or("") };
        let name = field("Name", entry.as_ref().map_or("", |e| &e.key));
        let value = field("Value", value);
        let rows = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        rows.append(&name);
        rows.append(&value);
        let host = self.page.borrow().1.clone();
        let host = glib::Uri::parse(&host, glib::UriFlags::NONE).ok().and_then(|u| u.host()).unwrap_or_default();
        let or =
            |key: &str, other: &str| Some(str_of(&old, key)).filter(|v| !v.is_empty()).unwrap_or(other).to_string();
        let (domain, path) = (field("Domain", &or("domain", &host)), field("Path", &or("path", "/")));
        let switch = |title: &str, key: &str| {
            let on = old.get(key).and_then(Value::as_bool).unwrap_or(false);
            adw::SwitchRow::builder().title(title).active(on).build()
        };
        let (secure, http_only) = (switch("Secure", "secure"), switch("HttpOnly", "httpOnly"));
        const SAME_SITE: [&str; 4] = ["", "Lax", "Strict", "None"];
        let same_site = adw::ComboRow::builder()
            .title("SameSite")
            .model(&gtk::StringList::new(&["Not Set", "Lax", "Strict", "None"]))
            .selected(SAME_SITE.iter().position(|s| *s == str_of(&old, "sameSite")).unwrap_or(0) as u32)
            .build();
        if kind == Kind::Cookies {
            rows.append(&domain);
            rows.append(&path);
            rows.append(&secure);
            rows.append(&http_only);
            rows.append(&same_site);
        }
        let heading = if entry.is_some() { "Edit Entry" } else { "Add Entry" };
        let dialog = adw::AlertDialog::builder().heading(heading).extra_child(&rows).prefer_wide_layout(true).build();
        dialog.set_content_width(440);
        dialog.add_responses(&[("cancel", "_Cancel"), ("save", "_Save")]);
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("save"));
        dialog.set_close_response("cancel");
        let (weak, place) = (Rc::downgrade(self), self.place());
        dialog.connect_response(Some("save"), move |_, _| {
            let Some(s) = weak.upgrade() else { return };
            let (key, value) = (name.text().to_string(), value.text().to_string());
            if kind == Kind::Cookies {
                let mut cookie = if old.is_object() { old.clone() } else { json!({}) };
                cookie["name"] = key.into();
                cookie["value"] = value.into();
                cookie["domain"] = domain.text().as_str().into();
                cookie["path"] = path.text().as_str().into();
                cookie["secure"] = secure.is_active().into();
                cookie["httpOnly"] = http_only.is_active().into();
                cookie["sameSite"] = SAME_SITE[same_site.selected() as usize].into();
                return s.save_cookie(entry.clone(), &cookie);
            }
            let (Some(place), old_key) = (&place, entry.as_ref().map(|e| e.key.clone())) else { return };
            let session = s.session(place.session.as_deref());
            s.with_storage(kind, place, move |s, id| {
                if let Some(old) = old_key.filter(|old| *old != key) {
                    session.send("DOMStorage.removeDOMStorageItem", json!({ "storageId": id, "key": old }));
                }
                let params = json!({ "storageId": id, "key": key, "value": value });
                session.send("DOMStorage.setDOMStorageItem", params);
                s.refresh();
            });
        });
        dialog.present(Some(&self.root));
    }

    fn save_cookie(self: &Rc<Self>, old: Option<Entry>, cookie: &Value) {
        let weak = Rc::downgrade(self);
        let place = |v: &Value| [str_of(v, "name"), str_of(v, "domain"), str_of(v, "path")].map(str::to_string);
        let moved = old.filter(|old| place(&old.data) != place(cookie));
        self.session(None).call("Network.setCookie", cookie_params(cookie), move |r| {
            let Some(s) = weak.upgrade() else { return };
            // (Chromium refuses some: SameSite=None that is not Secure)
            if r.is_ok_and(|r| r.get("success") != Some(&json!(false))) {
                return match &moved {
                    Some(old) => s.delete(old),
                    None => s.refresh(),
                };
            }
            let dialog = adw::AlertDialog::builder()
                .heading("Cookie Not Saved")
                .body("These settings do not go together for this site.")
                .build();
            dialog.add_response("ok", "_OK");
            dialog.present(Some(&s.root));
        });
    }

    fn show_workers(self: &Rc<Self>) {
        let origin = self.page.borrow().2.clone();
        let workers = self.workers.borrow().clone();
        let entries = workers.iter().filter_map(|(registration, version)| {
            let scope = str_of(registration, "scopeURL");
            if !scope.starts_with(&format!("{origin}/")) {
                return None;
            }
            let status = [str_of(version, "status"), str_of(version, "runningStatus")].join(", ");
            let details = format!("Scope: {scope}\nScript: {}\nStatus: {status}", str_of(version, "scriptURL"));
            Some(Entry { key: scope.into(), value: status, details, data: registration.clone(), object: None })
        });
        let entries = entries.collect();
        self.show(entries, "");
    }

    /// The protocol's DOMStorage and ServiceWorker events.
    pub fn on_event(self: &Rc<Self>, method: &str, p: &Value) {
        match method {
            "ServiceWorker.workerRegistrationUpdated" => {
                let mut workers = self.workers.borrow_mut();
                for r in list(p, "registrations") {
                    let id = str_of(r, "registrationId");
                    if r["isDeleted"] == json!(true) {
                        workers.retain(|(w, _)| str_of(w, "registrationId") != id);
                    } else if !workers.iter().any(|(w, _)| str_of(w, "registrationId") == id) {
                        workers.push((r.clone(), Value::Null));
                    }
                }
            }
            "ServiceWorker.workerVersionUpdated" => {
                let mut workers = self.workers.borrow_mut();
                for v in list(p, "versions").filter(|v| str_of(v, "status") != "redundant") {
                    let id = str_of(v, "registrationId");
                    if let Some(w) = workers.iter_mut().find(|(w, _)| str_of(w, "registrationId") == id) {
                        w.1 = v.clone();
                    }
                }
            }
            _ if method.starts_with("DOMStorage.") && matches!(self.kind(), Kind::Local | Kind::Session) => {}
            // another page
            "Page.frameNavigated" => {}
            _ => return,
        }
        if method.starts_with("ServiceWorker.") && self.kind() != Kind::Workers {
            return;
        }
        self.refresh_soon();
    }

    /// A moment from now: once for all that changes until then.
    fn refresh_soon(self: &Rc<Self>) {
        if !self.root.is_mapped() || self.refresh_due.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(200), move || {
            if let Some(s) = weak.upgrade() {
                s.refresh_due.set(false);
                s.refresh();
            }
        });
    }
}

fn cut(text: &str) -> String {
    match text.char_indices().nth(MAX_VALUE) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookies() {
        let mut c = json!({"name": "a", "value": "1", "domain": "a.example", "path": "/x", "expires": -1, "secure": true,
                           "httpOnly": false, "session": true, "size": 2});
        let entry = cookie_entry(&c);
        assert!(entry.details.contains("Expires: with the session\nSecure: yes\nHttpOnly: no"));
        let expected = json!({"name": "a", "value": "1", "path": "/x", "secure": true, "httpOnly": false, "url": "https://a.example/x"});
        assert_eq!(cookie_params(&c), expected);
        c["domain"] = ".a.example".into();
        c["expires"] = 2e9.into();
        c["sameSite"] = "Lax".into();
        let p = cookie_params(&c);
        assert_eq!((&p["domain"], &p["expires"], &p["sameSite"]), (&json!(".a.example"), &json!(2e9), &json!("Lax")));
        assert!(cookie_entry(&c).details.contains("SameSite: Lax"));
    }

    #[test]
    fn keys_and_texts() {
        let range = key_range(&json!({"type": "number", "value": 3})).unwrap();
        assert_eq!(range["lower"], json!({"type": "number", "number": 3.0}));
        assert_eq!(key_range(&json!({"type": "string", "value": "k"})).unwrap()["upper"]["string"], "k");
        assert_eq!(key_range(&json!({"type": "object"})), None);
        assert_eq!(pretty("{\"a\":1}"), "{\n  \"a\": 1\n}");
        assert_eq!((pretty("12"), pretty("{no")), ("12".into(), "{no".into()));
        assert_eq!(one_line("a\nb"), "a b");
        assert_eq!(cut(&"é".repeat(MAX_VALUE + 1)).chars().count(), MAX_VALUE + 1);
    }

    #[test]
    fn one_place_for_an_origin() {
        let frame = |id: &str, origin: &str| json!({"id": id, "securityOrigin": origin});
        let tree = json!({"frame": frame("1", "https://a.example"), "childFrames": [
            {"frame": frame("2", "https://a.example")}, {"frame": frame("3", "://")}, {"frame": frame("4", "https://b.a.example")}]});
        let mut found = Vec::new();
        origins(&tree, None, &mut found);
        origins(&json!({"frame": frame("5", "https://c.example")}), Some("s"), &mut found);
        assert_eq!(found.pop().unwrap().session.as_deref(), Some("s"));
        assert_eq!(found.iter().map(|p| p.data["frame"].as_str().unwrap()).collect::<Vec<_>>(), ["1", "4"]);
    }

    #[gtk::test]
    fn service_workers() {
        adw::init().unwrap();
        let storage = Storage::new(Page::new(DevTools::without_page()));
        storage.kinds.set_selected(5);
        *storage.page.borrow_mut() = ("1".into(), "https://a.example/".into(), "https://a.example".into());
        let registration = |deleted: bool| json!({"registrations": [{"registrationId": "7", "scopeURL": "https://a.example/", "isDeleted": deleted}]});
        storage.on_event("ServiceWorker.workerRegistrationUpdated", &registration(false));
        let version = json!({"versions": [{"registrationId": "7", "status": "activated", "runningStatus": "running",
                                           "scriptURL": "https://a.example/sw.js"}]});
        storage.on_event("ServiceWorker.workerVersionUpdated", &version);
        storage.show_workers();
        storage.selection.set_selected(0);
        assert_eq!(storage.selected().unwrap().value, "activated, running");
        assert!(storage.details.is_visible() && !storage.edit.is_visible());
        storage.on_event("ServiceWorker.workerRegistrationUpdated", &registration(true));
        storage.show_workers();
        assert!(!storage.details.is_visible() && storage.empty.is_visible());
    }
}
