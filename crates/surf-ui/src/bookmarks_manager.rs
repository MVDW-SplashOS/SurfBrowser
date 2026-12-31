//! The Bookmarks dialog (Ctrl+Shift+O): all of them, by folder or searched,
//! and the bookmarks file of other browsers.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::bookmarks::{self, Bookmark, Open, store};
use crate::history::bare;
use crate::{bookmarks_file, favicons, ui};

const BAR: &str = "Bookmarks Bar";

fn matches(b: &Bookmark, query: &str) -> bool {
    let text = format!("{} {} {}", b.title, b.url, b.folder).to_lowercase();
    query.to_lowercase().split_whitespace().all(|w| text.contains(w))
}

/// `open` opens a bookmark; a private window offers no other kind.
pub fn show(parent: &impl IsA<gtk::Widget>, open: Open, private: bool) {
    let search = crate::ui::search_entry("Search Bookmarks");
    let menu = gio::Menu::new();
    menu.append(Some("New Folder…"), Some("marks.new-folder"));
    let file = gio::Menu::new();
    file.append(Some("Import from File…"), Some("marks.import"));
    file.append(Some("Export to File…"), Some("marks.export"));
    menu.append_section(None, &file);
    let more = gtk::MenuButton::builder()
        .icon_name("view-more-symbolic")
        .tooltip_text("More Options")
        .menu_model(&menu)
        .build();
    let header = adw::HeaderBar::builder().title_widget(&search).build();
    header.pack_end(&more);

    let folders = gtk::ListBox::builder().css_classes(["navigation-sidebar"]).build();
    let side = gtk::ScrolledWindow::builder().child(&folders).hscrollbar_policy(gtk::PolicyType::Never).build();

    let model = gio::ListStore::new::<glib::BoxedAnyObject>();
    let factory = gtk::SignalListItemFactory::new();
    let o = open.clone();
    factory.connect_bind(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        if let Some(b) = item.item().and_downcast::<glib::BoxedAnyObject>() {
            let (bookmark, with_folder) = &*b.borrow::<(Bookmark, bool)>();
            item.set_child(Some(&row(bookmark, *with_folder, &o, private)));
        }
    });
    factory.connect_unbind(|_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            item.set_child(None::<&gtk::Widget>);
        }
    });
    let list = gtk::ListView::builder()
        .model(&gtk::NoSelection::new(Some(model.clone())))
        .factory(&factory)
        .single_click_activate(true)
        .css_classes(["navigation-sidebar"])
        .build();
    let scroller = gtk::ScrolledWindow::builder()
        .child(&list)
        .hexpand(true)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let empty = ui::empty_page(
        "user-bookmarks-symbolic",
        "No Bookmarks",
        "The star in the address bar adds the page you are on",
    );
    let stack = gtk::Stack::new();
    stack.add_named(&scroller, Some("list"));
    stack.add_named(&empty, Some("empty"));
    stack.add_named(&ui::nothing_found(), Some("none"));

    let view = adw::ToolbarView::builder().content(&stack).build();
    view.add_top_bar(&header);
    let side_view = adw::ToolbarView::builder().content(&side).build();
    side_view.add_top_bar(&adw::HeaderBar::new());
    let panes = adw::NavigationSplitView::builder()
        .sidebar(&adw::NavigationPage::new(&side_view, "Bookmarks"))
        .content(&adw::NavigationPage::new(&view, BAR))
        .min_sidebar_width(180.0)
        .max_sidebar_width(240.0)
        .show_content(true)
        .build();
    let (width, height) = ui::FOLDERS_DIALOG;
    let dialog = adw::Dialog::builder()
        .title("Bookmarks")
        .content_width(width)
        .content_height(height)
        // (the least it is asked to fit in: a narrow window's)
        .width_request(300)
        .height_request(200)
        .child(&panes)
        .build();
    // one of the two at a time where there is no room for both
    let narrow =
        adw::BreakpointCondition::new_length(adw::BreakpointConditionLengthType::MaxWidth, 560.0, adw::LengthUnit::Sp);
    let narrow = adw::Breakpoint::new(narrow);
    narrow.add_setter(&panes, "collapsed", Some(&true.to_value()));
    dialog.add_breakpoint(narrow);
    folders.connect_row_activated(move |_, _| panes.set_show_content(true));

    // the folder shown ("" is the bar), and the folder of each row
    let current = Rc::new(RefCell::new(String::new()));
    let names: Rc<RefCell<Vec<String>>> = Rc::default();
    let fill_list = {
        let (current, search, model, stack) = (current.clone(), search.clone(), model.clone(), stack.clone());
        let side = side.clone();
        Rc::new(move || {
            let query = search.text();
            let searching = !query.trim().is_empty();
            side.set_sensitive(!searching);
            let items = if searching {
                store().items().into_iter().filter(|b| matches(b, &query)).collect()
            } else {
                store().items_in(&current.borrow())
            };
            let rows: Vec<_> = items.into_iter().map(|b| glib::BoxedAnyObject::new((b, searching))).collect();
            stack.set_visible_child_name(match (rows.is_empty(), searching) {
                (false, _) => "list",
                (true, false) => "empty",
                (true, true) => "none",
            });
            model.splice(0, model.n_items(), &rows);
        })
    };
    let fill = {
        let (folders, names, current, fill_list) = (folders.clone(), names.clone(), current.clone(), fill_list.clone());
        Rc::new(move || {
            let mut all = vec![String::new()];
            all.extend(store().folders());
            let at = all.iter().position(|f| *f == *current.borrow()).unwrap_or(0);
            current.replace(all[at].clone());
            if *names.borrow() != all {
                // (selecting the row below fills the list; nothing to do yet)
                names.borrow_mut().clear();
                folders.remove_all();
                for f in &all {
                    folders.append(&folder_row(f));
                }
                names.replace(all);
                folders.select_row(folders.row_at_index(at as i32).as_ref());
            }
            fill_list();
        })
    };
    let (n, c, f) = (names.clone(), current.clone(), fill_list.clone());
    folders.connect_row_selected(move |_, row| {
        let name = row.and_then(|r| n.borrow().get(r.index() as usize).cloned());
        if let Some(name) = name
            && c.replace(name.clone()) != name
        {
            f();
        }
    });
    fill();
    search.connect_search_changed(move |_| fill_list());
    let f = Rc::downgrade(&fill);
    store().connect_changed(move || {
        if let Some(f) = f.upgrade() {
            f();
        }
    });
    // the dialog keeps `fill`, so the bookmarks' listener ends with it
    dialog.connect_closed(move |_| {
        let _ = &fill;
    });
    let d = dialog.downgrade();
    list.connect_activate(move |_, i| {
        let Some(b) = model.item(i).and_downcast::<glib::BoxedAnyObject>() else { return };
        let url = b.borrow::<(Bookmark, bool)>().0.url.clone();
        if let Some(d) = d.upgrade() {
            d.close();
        }
        open(&url, bookmarks::Target::Here);
    });

    let actions = gio::SimpleActionGroup::new();
    for (name, f) in [("new-folder", new_folder as fn(&adw::Dialog)), ("import", import), ("export", export)] {
        let action = gio::SimpleAction::new(name, None);
        let d = dialog.downgrade();
        action.connect_activate(move |_, _| {
            if let Some(d) = d.upgrade() {
                f(&d);
            }
        });
        actions.add_action(&action);
    }
    dialog.insert_action_group("marks", Some(&actions));
    dialog.present(Some(parent));
    search.grab_focus();
}

fn new_folder(dialog: &adw::Dialog) {
    bookmarks::name_dialog(dialog, "New Folder", "", |name| {
        store().add_folder(&name);
    });
}

fn folder_row(name: &str) -> gtk::ListBoxRow {
    let label = if name.is_empty() { BAR } else { name };
    let line = gtk::Box::builder().spacing(12).margin_start(6).margin_end(6).build();
    line.append(&gtk::Image::from_icon_name(if name.is_empty() { "starred-symbolic" } else { "folder-symbolic" }));
    line.append(&gtk::Label::builder().label(label).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build());
    let row = gtk::ListBoxRow::builder().child(&line).build();
    // bookmarks are dropped on a folder
    row.add_controller(bookmarks::drop_target(name.to_string()));
    if !name.is_empty() {
        let click = gtk::GestureClick::builder().button(3).build();
        let name = name.to_string();
        click.connect_pressed(move |g, _, x, y| {
            g.set_state(gtk::EventSequenceState::Claimed);
            if let Some(w) = g.widget() {
                bookmarks::folder_menu(&w, x, y, &name);
            }
        });
        row.add_controller(click);
    }
    row
}

fn row(b: &Bookmark, with_folder: bool, open: &Open, private: bool) -> gtk::Box {
    let line = gtk::Box::builder().spacing(12).margin_start(6).build();
    line.append(&favicons::image(&b.url));
    let text = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .margin_top(6)
        .margin_bottom(6)
        .build();
    let label = |t: &str, classes: &[&str]| {
        gtk::Label::builder()
            .label(t)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(classes.to_vec())
            .build()
    };
    text.append(&label(&b.title, &[]));
    text.append(&label(bare(&b.url), &["dim-label", "caption"]));
    line.append(&text);
    if with_folder {
        line.append(&label(if b.folder.is_empty() { BAR } else { &b.folder }, &["dim-label", "caption"]));
    }
    let edit = ui::row_button("document-edit-symbolic", "Edit");
    let remove = ui::row_button("user-trash-symbolic", "Delete");
    for (button, f) in [(&edit, edit_it as fn(&gtk::Button, &str)), (&remove, |_, url| store().remove(url))] {
        let url = b.url.clone();
        button.connect_clicked(move |b| f(b, &url));
        line.append(button);
    }
    bookmarks::drag_source(&line, &b.url);
    let click = gtk::GestureClick::builder().button(3).build();
    let (open, url) = (open.clone(), b.url.clone());
    click.connect_pressed(move |g, _, x, y| {
        g.set_state(gtk::EventSequenceState::Claimed);
        if let Some(w) = g.widget() {
            bookmarks::bookmark_menu(&w, x, y, &url, open.clone(), private);
        }
    });
    line.add_controller(click);
    line
}

fn edit_it(button: &gtk::Button, url: &str) {
    bookmarks::edit_dialog(button, url);
}

fn chooser(title: &str) -> gtk::FileDialog {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("Bookmark files"));
    filter.add_suffix("html");
    filter.add_suffix("htm");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    gtk::FileDialog::builder().title(title).filters(&filters).build()
}

fn say(dialog: &adw::Dialog, heading: &str, body: &str) {
    let a = adw::AlertDialog::builder().heading(heading).body(body).build();
    a.add_response("close", "Close");
    a.present(Some(dialog));
}

fn import(dialog: &adw::Dialog) {
    let window = dialog.root().and_downcast::<gtk::Window>();
    let d = dialog.downgrade();
    chooser("Import Bookmarks").open(window.as_ref(), gio::Cancellable::NONE, move |file| {
        let (Some(dialog), Some(path)) = (d.upgrade(), file.ok().and_then(|f| f.path())) else { return };
        let text = match std::fs::read(&path) {
            Ok(data) => String::from_utf8_lossy(&data).into_owned(),
            Err(e) => return say(&dialog, "Could Not Open the File", &e.to_string()),
        };
        let found = bookmarks_file::read(&text);
        if found.is_empty() {
            return say(&dialog, "No Bookmarks in This File", "Choose an HTML file that a browser exported.");
        }
        let added = store().import(&found);
        let known = found.len() - added;
        let mut body = format!("{added} {} added.", if added == 1 { "bookmark" } else { "bookmarks" });
        if known > 0 {
            body += &format!(" {known} {} already there.", if known == 1 { "was" } else { "were" });
        }
        say(&dialog, "Bookmarks Imported", &body);
    });
}

fn export(dialog: &adw::Dialog) {
    let window = dialog.root().and_downcast::<gtk::Window>();
    let d = dialog.downgrade();
    let chooser = chooser("Export Bookmarks");
    chooser.set_initial_name(Some("bookmarks.html"));
    chooser.save(window.as_ref(), gio::Cancellable::NONE, move |file| {
        let (Some(dialog), Some(path)) = (d.upgrade(), file.ok().and_then(|f| f.path())) else { return };
        let items: Vec<_> = store().items().into_iter().map(|b| (b.title, b.url, b.folder)).collect();
        if let Err(e) = std::fs::write(&path, bookmarks_file::write(&store().folders(), &items)) {
            say(&dialog, "Could Not Export the Bookmarks", &e.to_string());
        }
    });
}
