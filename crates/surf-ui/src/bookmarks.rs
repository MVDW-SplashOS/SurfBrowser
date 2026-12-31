//! Bookmarks: pages, on the bookmarks bar or in folders on it (one level),
//! shared by every window of the process and kept in
//! `$XDG_DATA_HOME/surf-browser/bookmarks.json`.
//!
//! The interface pieces live here too: the star's "Bookmark added" popover,
//! the bookmarks bar under the address bar (with site icons, see
//! favicons.rs), and the edit dialogs.

use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio};
use serde_json::{Map, Value, json};
use surf_extensions::json_file;

use crate::{favicons, ui};

/// The folder extensions see as Chrome's "Other bookmarks".
const OTHER: &str = "Other bookmarks";

/// `text` without NUL characters, which GTK's strings can't hold (it panics).
fn no_nul(text: &str) -> String {
    text.replace('\0', "")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bookmark {
    pub title: String,
    pub url: String,
    /// The folder it is in; empty: on the bar itself.
    pub folder: String,
}

struct Inner {
    path: PathBuf,
    items: RefCell<Vec<Bookmark>>,
    folders: RefCell<Vec<String>>,
    bar: Cell<bool>,
    listeners: RefCell<Vec<Rc<dyn Fn()>>>,
}

/// The bookmark list. Clones share it.
#[derive(Clone)]
pub struct Bookmarks(Rc<Inner>);

thread_local! {
    static STORE: OnceCell<Bookmarks> = const { OnceCell::new() };
}

/// The process's bookmarks (`SURF_BOOKMARKS` names another file, for tests).
pub fn store() -> Bookmarks {
    STORE.with(|s| {
        s.get_or_init(|| {
            let path = std::env::var_os("SURF_BOOKMARKS")
                .map(PathBuf::from)
                .unwrap_or_else(|| crate::profiles::data_dir().join("bookmarks.json"));
            Bookmarks::at(&path)
        })
        .clone()
    })
}

impl Bookmarks {
    /// Bookmarks kept in `path` (missing or unreadable: none; a damaged file
    /// is kept beside the new one).
    pub fn at(path: &Path) -> Self {
        let value = json_file::read::<Map<String, Value>>(path).unwrap_or_else(|e| {
            log::warn!("bookmarks: {e}");
            None
        });
        let value = value.map_or(Value::Null, Value::Object);
        let mut folders: Vec<String> = value["folders"]
            .as_array()
            .map(|a| a.iter().filter_map(|f| f.as_str().map(no_nul)).filter(|f| !f.is_empty()).collect())
            .unwrap_or_default();
        let items: Vec<Bookmark> = value["bookmarks"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|b| {
                        let url = no_nul(b["url"].as_str()?);
                        let title = b["title"].as_str().map(no_nul).unwrap_or_else(|| url.clone());
                        let folder = no_nul(b["folder"].as_str().unwrap_or_default());
                        Some(Bookmark { title, url, folder })
                    })
                    .collect()
            })
            .unwrap_or_default();
        for b in &items {
            if !b.folder.is_empty() && !folders.contains(&b.folder) {
                folders.push(b.folder.clone());
            }
        }
        Self(Rc::new(Inner {
            path: path.to_path_buf(),
            items: RefCell::new(items),
            folders: RefCell::new(folders),
            bar: Cell::new(value["show-bar"].as_bool().unwrap_or(false)),
            listeners: RefCell::new(Vec::new()),
        }))
    }

    pub fn items(&self) -> Vec<Bookmark> {
        self.0.items.borrow().clone()
    }

    /// The bookmarks in `folder` ("" for the bar itself).
    pub fn items_in(&self, folder: &str) -> Vec<Bookmark> {
        self.0.items.borrow().iter().filter(|b| b.folder == folder).cloned().collect()
    }

    pub fn folders(&self) -> Vec<String> {
        self.0.folders.borrow().clone()
    }

    /// Makes a folder named `name` (numbered if taken); returns its name.
    pub fn add_folder(&self, name: &str) -> String {
        let base = if name.trim().is_empty() { "New Folder" } else { name.trim() };
        let name = {
            let mut folders = self.0.folders.borrow_mut();
            let name = (1..)
                .map(|i| if i == 1 { base.to_string() } else { format!("{base} ({i})") })
                .find(|n| !folders.contains(n))
                .unwrap_or_default();
            folders.push(name.clone());
            name
        };
        self.changed();
        name
    }

    /// Renames a folder (false when the new name is taken or empty).
    pub fn rename_folder(&self, old: &str, new: &str) -> bool {
        let new = new.trim();
        {
            let mut folders = self.0.folders.borrow_mut();
            if new.is_empty() || (new != old && folders.iter().any(|f| f == new)) {
                return false;
            }
            for f in folders.iter_mut().filter(|f| *f == old) {
                *f = new.to_string();
            }
            for b in self.0.items.borrow_mut().iter_mut().filter(|b| b.folder == old) {
                b.folder = new.to_string();
            }
        }
        self.changed();
        true
    }

    /// Deletes a folder and the bookmarks in it.
    pub fn remove_folder(&self, name: &str) {
        self.0.folders.borrow_mut().retain(|f| f != name);
        self.0.items.borrow_mut().retain(|b| b.folder != name);
        self.changed();
    }

    /// Moves `url`'s bookmark to the end of `folder` ("" for the bar).
    pub fn move_to(&self, url: &str, folder: &str) {
        {
            let mut items = self.0.items.borrow_mut();
            let Some(i) = items.iter().position(|b| b.url == url) else { return };
            if items[i].folder == folder {
                return;
            }
            let mut b = items.remove(i);
            b.folder = folder.to_string();
            items.push(b);
            if !folder.is_empty() && !self.0.folders.borrow().iter().any(|f| f == folder) {
                self.0.folders.borrow_mut().push(folder.to_string());
            }
        }
        self.changed();
    }

    pub fn find(&self, url: &str) -> Option<Bookmark> {
        self.0.items.borrow().iter().find(|b| b.url == url).cloned()
    }

    pub fn contains(&self, url: &str) -> bool {
        self.find(url).is_some()
    }

    /// Adds `url` at the end, or renames it if it is there.
    pub fn add(&self, title: &str, url: &str) {
        let title = if title.trim().is_empty() { url } else { title.trim() };
        {
            let mut items = self.0.items.borrow_mut();
            match items.iter_mut().find(|b| b.url == url) {
                Some(b) => b.title = title.to_string(),
                None => items.push(Bookmark { title: title.to_string(), url: url.to_string(), folder: String::new() }),
            }
        }
        self.changed();
    }

    /// Changes the bookmark of `url` (its name and address).
    pub fn update(&self, url: &str, title: &str, new_url: &str) {
        {
            let mut items = self.0.items.borrow_mut();
            let Some(i) = items.iter().position(|b| b.url == url) else { return };
            // the new address may already be a bookmark: keep one
            if new_url != url {
                items.retain(|b| b.url != new_url);
            }
            let i = items.iter().position(|b| b.url == url).unwrap_or(i.min(items.len().saturating_sub(1)));
            if let Some(b) = items.get_mut(i) {
                b.title = if title.trim().is_empty() { new_url.to_string() } else { title.trim().to_string() };
                b.url = new_url.to_string();
            }
        }
        self.changed();
    }

    /// Adds another browser's bookmarks (title, url, folder; "" is the bar)
    /// that are not here yet, after the ones here; their folders are made
    /// or joined. The bar shows when some went on it. Returns how many.
    pub fn import(&self, bookmarks: &[(String, String, String)]) -> usize {
        let mut added = 0;
        let mut on_bar = false;
        {
            let mut items = self.0.items.borrow_mut();
            let mut folders = self.0.folders.borrow_mut();
            for (title, url, folder) in bookmarks {
                let (title, url, folder) = (&no_nul(title), &no_nul(url), &no_nul(folder));
                if items.iter().any(|b| &b.url == url) {
                    continue;
                }
                if !folder.is_empty() && !folders.contains(folder) {
                    folders.push(folder.clone());
                }
                on_bar |= folder.is_empty();
                items.push(Bookmark { title: title.clone(), url: url.clone(), folder: folder.clone() });
                added += 1;
            }
        }
        if on_bar {
            self.0.bar.set(true);
        }
        if added > 0 {
            self.changed();
        }
        added
    }

    /// The list as extensions see it (chrome.bookmarks): the bar with its
    /// folders, and the folder "Other bookmarks" as Chrome's place for those
    /// not on the bar.
    pub fn for_extensions(&self) -> Value {
        let entries = |folder: &str| -> Vec<Value> {
            self.items_in(folder).iter().map(|b| json!({"title": b.title, "url": b.url})).collect()
        };
        let mut bar: Vec<Value> = self
            .folders()
            .iter()
            .filter(|f| *f != OTHER)
            .map(|f| json!({"title": f, "children": entries(f)}))
            .collect();
        bar.extend(entries(""));
        json!({"type": "bookmarks", "bar": bar, "other": entries(OTHER)})
    }

    /// An extension changed the list (`folders`, `items`); `merge` only adds.
    /// Listeners run in any case: extensions get back what it became.
    pub fn replace_from_extensions(&self, list: &Value, merge: bool) {
        let text = |v: &Value, k: &str| no_nul(v[k].as_str().unwrap_or_default());
        let items: Vec<Bookmark> = list["items"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|b| Bookmark { title: text(b, "title"), url: text(b, "url"), folder: text(b, "folder") })
            .filter(|b| !b.url.is_empty())
            .map(|b| if b.title.is_empty() { Bookmark { title: b.url.clone(), ..b } } else { b })
            .collect();
        if merge {
            let new: Vec<_> = items.into_iter().map(|b| (b.title, b.url, b.folder)).collect();
            self.import(&new);
            return;
        }
        {
            let mut seen = std::collections::HashSet::new();
            let mut folders: Vec<String> = Vec::new();
            for f in list["folders"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                let f = no_nul(f);
                if !f.is_empty() && !folders.contains(&f) {
                    folders.push(f);
                }
            }
            *self.0.items.borrow_mut() = items.into_iter().filter(|b| seen.insert(b.url.clone())).collect();
            *self.0.folders.borrow_mut() = folders;
        }
        self.changed();
    }

    pub fn remove(&self, url: &str) {
        self.0.items.borrow_mut().retain(|b| b.url != url);
        self.changed();
    }

    pub fn bar_visible(&self) -> bool {
        self.0.bar.get()
    }

    pub fn set_bar_visible(&self, visible: bool) {
        if self.0.bar.replace(visible) != visible {
            self.changed();
        }
    }

    /// `f` runs after every change (from any window).
    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        self.0.listeners.borrow_mut().push(Rc::new(f));
    }

    fn changed(&self) {
        if let Err(e) = self.save() {
            log::warn!("cannot save bookmarks: {e}");
        }
        let listeners: Vec<_> = self.0.listeners.borrow().clone();
        for f in listeners {
            f();
        }
    }

    fn save(&self) -> Result<(), String> {
        let items: Vec<Value> = self
            .0
            .items
            .borrow()
            .iter()
            .map(|b| json!({ "title": b.title, "url": b.url, "folder": b.folder }))
            .collect();
        let all = Map::from_iter([
            ("show-bar".to_string(), json!(self.0.bar.get())),
            ("folders".to_string(), json!(*self.0.folders.borrow())),
            ("bookmarks".to_string(), items.into()),
        ]);
        json_file::write(&self.0.path, &all)
    }
}

// ---- interface -------------------------------------------------------------

/// Where a bookmark opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Here,
    NewTab,
    NewWindow,
    PrivateWindow,
}

pub type Open = Rc<dyn Fn(&str, Target)>;

/// The star's popover: "Bookmark Added" with the name to edit, or "Edit
/// Bookmark" when the page already was one. `rect` is where it points in
/// `parent`.
pub fn star_popover(parent: &impl IsA<gtk::Widget>, rect: gdk::Rectangle, url: &str, title: &str) {
    let marks = store();
    let added = !marks.contains(url);
    if added {
        marks.add(title, url);
    }
    let name = gtk::Entry::builder().text(marks.find(url).map(|b| b.title).unwrap_or_default()).build();
    let folder = folder_chooser(&marks.find(url).map(|b| b.folder).unwrap_or_default());
    let heading = gtk::Label::builder()
        .label(if added { "Bookmark Added" } else { "Edit Bookmark" })
        .xalign(0.0)
        .css_classes(["heading"])
        .build();
    let remove = gtk::Button::with_label("Remove");
    let done = gtk::Button::builder().label("Done").css_classes(["suggested-action"]).build();
    let buttons = gtk::Box::builder().spacing(6).halign(gtk::Align::End).build();
    buttons.append(&remove);
    buttons.append(&done);
    let content = crate::ui::popover_content(crate::ui::POPOVER);
    content.append(&heading);
    content.append(&name);
    content.append(&folder.widget);
    content.append(&buttons);
    let popover = gtk::Popover::builder().child(&content).build();
    crate::ui::hang_from(&popover, parent);
    popover.set_pointing_to(Some(&rect));

    let url = url.to_string();
    let removed = Rc::new(Cell::new(false));
    let (p, r, u) = (popover.clone(), removed.clone(), url.clone());
    remove.connect_clicked(move |_| {
        r.set(true);
        store().remove(&u);
        p.popdown();
    });
    let p = popover.clone();
    done.connect_clicked(move |_| p.popdown());
    let p = popover.clone();
    name.connect_activate(move |_| p.popdown());
    popover.connect_closed(move |_| {
        if !removed.get() {
            let store = store();
            if store.contains(&url) {
                store.add(&name.text(), &url);
                store.move_to(&url, &folder.selected());
            }
        }
    });
    popover.popup();
    content.grab_focus();
}

/// Choosing a folder ("Bookmarks Bar" or one of the folders), with a button
/// to make a new one.
struct FolderChooser {
    widget: gtk::Box,
    dropdown: gtk::DropDown,
}

impl FolderChooser {
    /// The chosen folder ("" for the bar).
    fn selected(&self) -> String {
        match self.dropdown.selected() {
            0 | gtk::INVALID_LIST_POSITION => String::new(),
            i => store().folders().get(i as usize - 1).cloned().unwrap_or_default(),
        }
    }
}

fn folder_chooser(current: &str) -> FolderChooser {
    let names = |folders: &[String]| {
        let mut names = vec!["Bookmarks Bar".to_string()];
        names.extend(folders.iter().cloned());
        gtk::StringList::new(&names.iter().map(String::as_str).collect::<Vec<_>>())
    };
    let folders = store().folders();
    let dropdown = gtk::DropDown::builder().model(&names(&folders)).hexpand(true).build();
    let at = folders.iter().position(|f| f == current).map_or(0, |i| i as u32 + 1);
    dropdown.set_selected(at);
    let new = gtk::Button::builder().icon_name("folder-new-symbolic").tooltip_text("New Folder").build();
    let d = dropdown.clone();
    new.connect_clicked(move |button| {
        let d = d.clone();
        name_dialog(button, "New Folder", "", move |name| {
            let made = store().add_folder(&name);
            let folders = store().folders();
            d.set_model(Some(&names(&folders)));
            d.set_selected(folders.iter().position(|f| *f == made).map_or(0, |i| i as u32 + 1));
        });
    });
    let widget = gtk::Box::builder().spacing(6).build();
    widget.append(&dropdown);
    widget.append(&new);
    FolderChooser { widget, dropdown }
}

/// Asks for a name; `done` gets it when the user confirms.
pub(crate) fn name_dialog(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    current: &str,
    done: impl Fn(String) + 'static,
) {
    let entry = gtk::Entry::builder().text(current).activates_default(true).placeholder_text("Name").build();
    let dialog = adw::AlertDialog::builder().heading(heading).extra_child(&entry).build();
    dialog.add_responses(&[("cancel", "Cancel"), ("ok", "Save")]);
    dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("ok"));
    dialog.set_close_response("cancel");
    let e = entry.clone();
    dialog.connect_response(Some("ok"), move |_, _| {
        let name = e.text().trim().to_string();
        if !name.is_empty() {
            done(name);
        }
    });
    dialog.present(Some(parent));
    dialog.set_focus(Some(&entry));
}

/// A dialog to change a bookmark's name and address.
pub fn edit_dialog(parent: &impl IsA<gtk::Widget>, url: &str) {
    let Some(bookmark) = store().find(url) else { return };
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let name = adw::EntryRow::builder().title("Name").text(&bookmark.title).build();
    let address = adw::EntryRow::builder().title("Address").text(&bookmark.url).build();
    list.append(&name);
    list.append(&address);
    let folder = folder_chooser(&bookmark.folder);
    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
    content.append(&list);
    content.append(&folder.widget);
    let dialog = adw::AlertDialog::builder().heading("Edit Bookmark").extra_child(&content).build();
    dialog.add_responses(&[("cancel", "Cancel"), ("save", "Save")]);
    dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("save"));
    dialog.set_close_response("cancel");
    let old = bookmark.url.clone();
    dialog.connect_response(Some("save"), move |_, _| {
        let new_url = address.text().trim().to_string();
        if !new_url.is_empty() {
            store().update(&old, &name.text(), &new_url);
            store().move_to(&new_url, &folder.selected());
        }
    });
    dialog.present(Some(parent));
}

/// The bookmarks bar: a row of buttons under the address bar, shown when
/// the user turned it on (Ctrl+Shift+B, as in Chrome).
pub fn bar(open: Open, private: bool) -> gtk::Widget {
    let row = gtk::Box::builder().spacing(3).build();
    let scroller = gtk::ScrolledWindow::builder()
        .child(&row)
        .hscrollbar_policy(gtk::PolicyType::External)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .css_classes(["toolbar", "bookmarks-bar"])
        .build();
    let fill = {
        // (weak: the store, which tells of changes, outlives the window)
        let (row, scroller) = (row.downgrade(), scroller.downgrade());
        move || {
            let (Some(row), Some(scroller)) = (row.upgrade(), scroller.upgrade()) else { return };
            while let Some(child) = row.first_child() {
                row.remove(&child);
            }
            let store = store();
            scroller.set_visible(store.bar_visible());
            let folders = store.folders();
            let items = store.items_in("");
            for f in &folders {
                row.append(&folder_button(f, open.clone(), private));
            }
            if items.is_empty() && folders.is_empty() {
                let hint = gtk::Label::builder()
                    .label("Bookmark pages with the star in the address bar")
                    .css_classes(["dim-label"])
                    .margin_start(6)
                    .build();
                row.append(&hint);
            }
            for b in items {
                row.append(&bar_button(&b, open.clone(), private));
            }
        }
    };
    fill();
    let fill = Rc::new(fill);
    let f = fill.clone();
    store().connect_changed(move || f());
    // a site's icon arriving later: only the icons change, the buttons stay
    // (rebuilding them replaced the one under the pointer; KWin then sent
    // the next click nowhere)
    let r = row.downgrade();
    favicons::connect_changed(move || {
        if let Some(row) = r.upgrade() {
            refresh_icons(row.upcast_ref());
        }
    });
    // right click on the bar itself: its menu
    let click = gtk::GestureClick::builder().button(3).build();
    click.connect_pressed(|g, _, x, y| {
        g.set_state(gtk::EventSequenceState::Claimed);
        if let Some(w) = g.widget() {
            bar_menu(&w, x, y);
        }
    });
    scroller.add_controller(click);
    // a bookmark dropped on the bar's free space leaves its folder
    scroller.add_controller(drop_target(String::new()));
    scroller.upcast()
}

/// Bookmarks are dragged as their address (a string): onto a folder on the
/// bar (into it), the bar's free space (out of its folder), or a window's
/// tab strip (a new tab, window.rs).
pub(crate) fn drag_source(button: &impl IsA<gtk::Widget>, url: &str) {
    let source = gtk::DragSource::builder().actions(gdk::DragAction::COPY | gdk::DragAction::MOVE).build();
    let url = url.to_string();
    source.connect_prepare(move |_, _, _| Some(gdk::ContentProvider::for_value(&url.to_value())));
    source.connect_drag_begin(|source, _| {
        if let Some(w) = source.widget() {
            source.set_icon(Some(&gtk::WidgetPaintable::new(Some(&w))), 0, 0);
        }
    });
    button.add_controller(source);
}

/// Takes bookmarks dropped here into `folder` ("" for the bar itself); an
/// address that is no bookmark yet becomes one.
pub(crate) fn drop_target(folder: String) -> gtk::DropTarget {
    let target = gtk::DropTarget::new(String::static_type(), gdk::DragAction::COPY | gdk::DragAction::MOVE);
    target.connect_drop(move |_, value, _, _| {
        let Ok(url) = value.get::<String>() else { return false };
        let url = url.trim().to_string();
        if !(url.contains("://") || url.starts_with("about:")) {
            return false;
        }
        let store = store();
        match store.find(&url) {
            Some(b) if b.folder == folder => return false,
            Some(_) => {}
            None => store.add("", &url),
        }
        store.move_to(&url, &folder);
        true
    });
    target
}

/// The bookmarks bar's own menu (right click on free space).
fn bar_menu(bar: &gtk::Widget, x: f64, y: f64) {
    let model = gio::Menu::new();
    let add = gio::Menu::new();
    add.append(Some("Bookmark This Page"), Some("win.bookmark-page"));
    add.append(Some("New Folder…"), Some("bar.new-folder"));
    model.append_section(None, &add);
    let show = gio::Menu::new();
    show.append(Some("Show Bookmarks Bar"), Some("win.bookmarks-bar"));
    model.append_section(None, &show);
    let actions = gio::SimpleActionGroup::new();
    let folder = gio::SimpleAction::new("new-folder", None);
    let b = bar.clone();
    folder.connect_activate(move |_, _| {
        name_dialog(&b, "New Folder", "", |name| {
            store().add_folder(&name);
        });
    });
    actions.add_action(&folder);
    let popover = gtk::PopoverMenu::from_model(Some(&model));
    popover.insert_action_group("bar", Some(&actions));
    popover.set_halign(gtk::Align::Start);
    ui::popup_at(&popover, bar, x, y);
}

/// Sets the site icon of every bookmark button in `widget` (folders'
/// popovers too) to the one known now.
fn refresh_icons(widget: &gtk::Widget) {
    if let Some(button) = widget.downcast_ref::<gtk::Button>()
        && button.has_css_class("bookmark")
        && let (Some(url), Some(image)) =
            (button.tooltip_text(), button.child().and_then(|c| c.first_child()).and_downcast::<gtk::Image>())
    {
        match favicons::get(&url) {
            Some(t) => image.set_paintable(Some(&t)),
            None => image.set_icon_name(Some("web-browser-symbolic")),
        }
        return;
    }
    let mut child = widget.first_child();
    while let Some(c) = child {
        refresh_icons(&c);
        child = c.next_sibling();
    }
}

pub(crate) fn icon_label(icon: &gtk::Image, text: &str) -> gtk::Box {
    let label = gtk::Label::builder().label(text).ellipsize(gtk::pango::EllipsizeMode::End).max_width_chars(24).build();
    let content = gtk::Box::builder().spacing(6).build();
    content.append(icon);
    content.append(&label);
    content
}

/// A folder's bookmarks.
fn folder_popover(name: &str, open: &Open, private: bool) -> gtk::Popover {
    let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).width_request(240).build();
    let scroller = gtk::ScrolledWindow::builder()
        .child(&list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(480)
        .build();
    let popover = gtk::Popover::builder()
        .child(&scroller)
        .has_arrow(false)
        .halign(gtk::Align::Start)
        .css_classes(["menu"])
        .build();
    let items = store().items_in(name);
    if items.is_empty() {
        list.append(
            &gtk::Label::builder()
                .label("This folder is empty")
                .css_classes(["dim-label"])
                .margin_top(12)
                .margin_bottom(12)
                .build(),
        );
    }
    for b in items {
        let button = bar_button(&b, open.clone(), private);
        if let Some(content) = button.child() {
            content.set_halign(gtk::Align::Start);
        }
        let p = popover.downgrade();
        button.connect_clicked(move |_| {
            if let Some(p) = p.upgrade() {
                p.popdown();
            }
        });
        list.append(&button);
    }
    popover
}

/// A folder on the bar: its bookmarks in a popover, made when it opens.
fn folder_button(name: &str, open: Open, private: bool) -> gtk::MenuButton {
    let button = gtk::MenuButton::builder()
        .child(&icon_label(&gtk::Image::from_icon_name("folder-symbolic"), name))
        .tooltip_text(name)
        .css_classes(["flat"])
        .build();
    let folder = name.to_string();
    button.set_create_popup_func(move |button| button.set_popover(Some(&folder_popover(&folder, &open, private))));
    let click = gtk::GestureClick::builder().button(3).build();
    let name = name.to_string();
    button.add_controller(drop_target(name.clone()));
    click.connect_pressed(move |g, _, x, y| {
        g.set_state(gtk::EventSequenceState::Claimed);
        let Some(button) = g.widget() else { return };
        folder_menu(&button, x, y, &name);
    });
    button.add_controller(click);
    button
}

pub(crate) fn folder_menu(button: &gtk::Widget, x: f64, y: f64, name: &str) {
    let model = gio::Menu::new();
    let actions = gio::SimpleActionGroup::new();
    let rename = gio::SimpleAction::new("rename", None);
    let (b, n) = (button.clone(), name.to_string());
    rename.connect_activate(move |_, _| {
        let old = n.clone();
        name_dialog(&b, "Rename Folder", &n, move |new| {
            store().rename_folder(&old, &new);
        });
    });
    actions.add_action(&rename);
    let delete = gio::SimpleAction::new("delete", None);
    let (b, n) = (button.clone(), name.to_string());
    delete.connect_activate(move |_, _| {
        let count = store().items_in(&n).len();
        if count == 0 {
            store().remove_folder(&n);
            return;
        }
        let dialog = adw::AlertDialog::builder()
            .heading(format!("Delete “{n}”?"))
            .body(format!("The {count} bookmark{} in it are deleted too.", if count == 1 { "" } else { "s" }))
            .build();
        dialog.add_responses(&[("cancel", "Cancel"), ("delete", "Delete")]);
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        dialog.set_close_response("cancel");
        let n = n.clone();
        dialog.connect_response(Some("delete"), move |_, _| store().remove_folder(&n));
        dialog.present(Some(&b));
    });
    actions.add_action(&delete);
    model.append(Some("Rename…"), Some("folder.rename"));
    model.append(Some("Delete"), Some("folder.delete"));
    let popover = gtk::PopoverMenu::from_model(Some(&model));
    popover.insert_action_group("folder", Some(&actions));
    ui::popup_at(&popover, button, x, y);
}

fn bar_button(b: &Bookmark, open: Open, private: bool) -> gtk::Button {
    let button = gtk::Button::builder()
        .child(&icon_label(&favicons::image(&b.url), &b.title))
        .tooltip_text(&b.url)
        .css_classes(["flat", "bookmark"])
        .build();
    let (o, url) = (open.clone(), b.url.clone());
    button.connect_clicked(move |_| o(&url, Target::Here));
    drag_source(&button, &b.url);
    // middle click: a new tab; right click: the bookmark's menu
    let (o, url) = (open.clone(), b.url.clone());
    crate::ui::on_middle_click(&button, move || o(&url, Target::NewTab));
    let click = gtk::GestureClick::builder().button(gtk::gdk::BUTTON_SECONDARY).build();
    let url = b.url.clone();
    click.connect_pressed(move |g, _, x, y| {
        let Some(button) = g.widget() else { return };
        g.set_state(gtk::EventSequenceState::Claimed);
        bookmark_menu(&button, x, y, &url, open.clone(), private);
    });
    button.add_controller(click);
    button
}

pub(crate) fn bookmark_menu(button: &gtk::Widget, x: f64, y: f64, url: &str, open: Open, private: bool) {
    let model = gio::Menu::new();
    let actions = gio::SimpleActionGroup::new();
    let add = |section: &gio::Menu, label: &str, name: &str, f: Box<dyn Fn()>| {
        let action = gio::SimpleAction::new(name, None);
        action.connect_activate(move |_, _| f());
        actions.add_action(&action);
        section.append(Some(label), Some(&format!("bm.{name}")));
    };
    let s = gio::Menu::new();
    for (label, name, target) in [
        ("Open in New Tab", "tab", Target::NewTab),
        ("Open in New Window", "window", Target::NewWindow),
        ("Open in Private Window", "private", Target::PrivateWindow),
    ] {
        if private && target == Target::PrivateWindow {
            continue;
        }
        let (o, u) = (open.clone(), url.to_string());
        add(&s, label, name, Box::new(move || o(&u, target)));
    }
    model.append_section(None, &s);
    let s = gio::Menu::new();
    let (b, u) = (button.clone(), url.to_string());
    add(&s, "Edit…", "edit", Box::new(move || edit_dialog(&b, &u)));
    if store().find(url).is_some_and(|b| !b.folder.is_empty()) {
        let u = url.to_string();
        add(&s, "Move to Bookmarks Bar", "to-bar", Box::new(move || store().move_to(&u, "")));
    }
    let u = url.to_string();
    add(&s, "Delete", "delete", Box::new(move || store().remove(&u)));
    model.append_section(None, &s);

    let popover = gtk::PopoverMenu::from_model(Some(&model));
    popover.insert_action_group("bm", Some(&actions));
    ui::popup_at(&popover, button, x, y);
}

/// A bookmark's or folder's name in the main menu: short, as GTK sizes the
/// whole menu to its widest page; `_` is no mnemonic.
fn menu_label(text: &str) -> String {
    const MAX: usize = 32;
    let text = text.trim();
    let short = if text.chars().count() > MAX {
        format!("{}…", text.chars().take(MAX - 1).collect::<String>().trim_end())
    } else {
        text.to_string()
    };
    short.replace('_', "__")
}

/// Most entries of one list in the main menu; longer ones are split into
/// submenus ("1–200"). A menu much longer (1500 entries, 48000 pixels) did
/// not show at all.
const MENU_PAGE: usize = 200;

/// Bookmarks listed in the main menu (win.open-bookmark with the address).
pub fn fill_menu(menu: &gio::Menu) {
    menu.remove_all();
    let actions = gio::Menu::new();
    actions.append(Some("Bookmark This Page"), Some("win.bookmark-page"));
    actions.append(Some("All Bookmarks…"), Some("win.bookmarks"));
    actions.append(Some("Show Bookmarks Bar"), Some("win.bookmarks-bar"));
    menu.append_section(None, &actions);
    let entries = |folder: &str| {
        let items = store().items_in(folder);
        if items.is_empty() && !folder.is_empty() {
            let list = gio::Menu::new();
            // no action: shown dimmed
            list.append(Some("Empty"), Some("win.empty-folder"));
            return list;
        }
        let page = |items: &[Bookmark]| {
            let list = gio::Menu::new();
            for b in items {
                let title = if b.title.trim().is_empty() { &b.url } else { &b.title };
                let item = gio::MenuItem::new(Some(&menu_label(title)), None);
                item.set_action_and_target_value(Some("win.open-bookmark"), Some(&b.url.to_variant()));
                list.append_item(&item);
            }
            list
        };
        if items.len() <= MENU_PAGE {
            return page(&items);
        }
        let list = gio::Menu::new();
        for (i, items) in items.chunks(MENU_PAGE).enumerate() {
            let first = i * MENU_PAGE + 1;
            list.append_submenu(Some(&format!("{first}–{}", first + items.len() - 1)), &page(items));
        }
        list
    };
    let folders = gio::Menu::new();
    for f in store().folders() {
        folders.append_submenu(Some(&menu_label(&f)), &entries(&f));
    }
    menu.append_section(None, &folders);
    menu.append_section(None, &entries(""));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_labels() {
        assert_eq!(menu_label("a_b"), "a__b");
        let long = "x".repeat(60);
        assert_eq!(menu_label(&long).chars().count(), 32);
        assert!(menu_label(&long).ends_with('…'));
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("surf-bookmarks-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("bookmarks.json")
    }

    #[test]
    fn extensions_list_and_back() {
        let b = Bookmarks::at(&temp("extensions"));
        b.import(&[
            ("One".into(), "https://one.example/".into(), String::new()),
            ("Two".into(), "https://two.example/".into(), "News".into()),
            ("Three".into(), "https://three.example/".into(), OTHER.into()),
        ]);
        let v = b.for_extensions();
        assert_eq!(v["bar"][0]["title"], "News");
        assert_eq!(v["bar"][0]["children"][0]["title"], "Two");
        assert_eq!(v["bar"][1]["title"], "One");
        assert_eq!(v["other"][0]["title"], "Three");
        let entry = |t: &str, f: &str| json!({"title": t, "url": format!("https://{t}.example/"), "folder": f});
        // a merge keeps what is here
        b.replace_from_extensions(&json!({"folders": [], "items": [entry("four", "")]}), true);
        assert_eq!(b.items().len(), 4);
        // a change replaces it: an address once, an untitled one by its address
        let list = json!({"folders": ["New", "New"], "items": [entry("one", "New"), entry("one", ""), {"title": "", "url": "https://x.example/"}]});
        b.replace_from_extensions(&list, false);
        assert_eq!(b.folders(), vec!["New".to_string()]);
        let titles: Vec<String> = b.items().into_iter().map(|i| i.title).collect();
        assert_eq!(titles, ["one", "https://x.example/"]);
    }

    #[test]
    fn keeps_and_reloads() {
        let path = temp("reload");
        let b = Bookmarks::at(&path);
        assert!(b.items().is_empty());
        b.add("Example", "https://example.com/");
        b.add("", "https://two.example/");
        b.add("Example Domain", "https://example.com/"); // renames, no duplicate
        b.set_bar_visible(true);
        let again = Bookmarks::at(&path);
        assert_eq!(
            again.items(),
            vec![
                Bookmark { title: "Example Domain".into(), url: "https://example.com/".into(), folder: String::new() },
                Bookmark {
                    title: "https://two.example/".into(),
                    url: "https://two.example/".into(),
                    folder: String::new()
                },
            ]
        );
        assert!(again.bar_visible());
        again.remove("https://example.com/");
        assert!(!Bookmarks::at(&path).contains("https://example.com/"));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn edits_without_duplicates() {
        let path = temp("edit");
        let b = Bookmarks::at(&path);
        b.add("A", "https://a.example/");
        b.add("B", "https://b.example/");
        b.update("https://a.example/", "Renamed", "https://b.example/");
        assert_eq!(
            b.items(),
            vec![Bookmark { title: "Renamed".into(), url: "https://b.example/".into(), folder: String::new() }]
        );
        let changes = Rc::new(Cell::new(0));
        let c = changes.clone();
        b.connect_changed(move || c.set(c.get() + 1));
        b.remove("https://b.example/");
        assert_eq!(changes.get(), 1);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn folders() {
        let path = temp("folders");
        let b = Bookmarks::at(&path);
        b.add("A", "https://a.example/");
        b.add("B", "https://b.example/");
        assert_eq!(b.add_folder("Work"), "Work");
        assert_eq!(b.add_folder("Work"), "Work (2)");
        b.move_to("https://a.example/", "Work");
        assert!(b.rename_folder("Work", "Job"));
        assert!(!b.rename_folder("Job", "Work (2)"));
        let again = Bookmarks::at(&path);
        assert_eq!(again.folders(), vec!["Job".to_string(), "Work (2)".to_string()]);
        assert_eq!(again.items_in("Job").len(), 1);
        assert_eq!(again.items_in("")[0].url, "https://b.example/");
        again.remove_folder("Job");
        assert!(!Bookmarks::at(&path).contains("https://a.example/"));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn no_nul_characters() {
        let path = temp("nul");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let list = json!({"folders": ["a\0b"], "bookmarks": [{"title": "x\0y", "url": "https://n.example/\0", "folder": "a\0b"}]});
        std::fs::write(&path, list.to_string()).unwrap();
        let b = Bookmarks::at(&path);
        b.import(&[("i\0".into(), "https://i.example/".into(), "\0".into())]);
        let text = |b: &Bookmarks| {
            format!(
                "{:?}{:?}",
                b.folders(),
                b.items().iter().map(|b| (&b.title, &b.url, &b.folder)).collect::<Vec<_>>()
            )
        };
        assert_eq!(b.folders(), ["ab"]);
        assert_eq!(b.items()[0].title, "xy");
        assert!(!text(&b).contains("\\0"));
        b.replace_from_extensions(
            &json!({"folders": ["f\0"], "items": [{"title": "t\0", "url": "https://t.example/", "folder": "f\0"}]}),
            false,
        );
        assert_eq!((b.folders(), b.items()[0].folder.as_str()), (vec!["f".to_string()], "f"));
        assert!(!text(&b).contains("\\0"));
    }

    #[test]
    fn unreadable_file_means_none() {
        let path = temp("bad");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "not json").unwrap();
        let b = Bookmarks::at(&path);
        assert!(b.items().is_empty());
        b.add("New", "https://new.example/");
        assert_eq!(std::fs::read_to_string(json_file::damaged_copy(&path)).unwrap(), "not json");
        assert_eq!(Bookmarks::at(&path).items().len(), 1);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[gtk::test]
    fn a_folder_with_bookmarks_is_asked_about() {
        adw::init().unwrap();
        let button = gtk::Button::with_label("Full");
        let window = adw::Window::builder().content(&button).build();
        window.present();
        store().add_folder("Full");
        store().add("One", "https://one.full.example/");
        store().move_to("https://one.full.example/", "Full");
        let delete = || {
            folder_menu(button.upcast_ref(), 0.0, 0.0, "Full");
            let mut children = button.observe_children().iter::<gtk::glib::Object>().flatten().collect::<Vec<_>>();
            children.retain(|c| c.is::<gtk::PopoverMenu>());
            let menu = children.pop().and_downcast::<gtk::PopoverMenu>().unwrap();
            menu.activate_action("folder.delete", None).unwrap();
            window.visible_dialog().and_downcast::<adw::AlertDialog>()
        };
        let dialog = delete().unwrap();
        assert!(dialog.body().starts_with("The 1 bookmark in it"));
        crate::test_widgets::button(&dialog, "Delete").emit_clicked();
        assert!(!store().folders().contains(&"Full".to_string()));
        assert!(store().find("https://one.full.example/").is_none());
        dialog.force_close();
        store().add_folder("Full");
        assert!(delete().is_none());
        assert!(!store().folders().contains(&"Full".to_string()));
        window.destroy();
    }
}
