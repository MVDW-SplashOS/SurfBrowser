//! The page's right-click menu, as in Chrome: what is offered depends on
//! what was clicked (a link, an image, selected text, a text field, or the
//! page itself). Editing goes straight to the page; everything that opens
//! or saves something goes back to the window as a [`Command`].

use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use surf_engine::{ContextMenu, MediaKind, WebView};

use crate::window::Session;

/// What the window does for a menu item.
pub enum Command {
    NewTab(String),
    NewWindow(String),
    PrivateWindow(String),
    TorWindow(String),
    /// Search the web for the words, in a new tab.
    Search(String),
    /// These paragraphs as a page, translated: when it is not clear from what
    /// language, or to which.
    Translate(Vec<String>),
    BookmarkPage,
    SavePage,
    Print,
    /// DevTools on the element at this point of the view.
    Inspect(i32, i32),
}

/// Longest selection quoted in "Search for …".
const QUOTE_CHARS: usize = 24;

fn quote(text: &str) -> String {
    let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() > QUOTE_CHARS {
        format!("{}…", text.chars().take(QUOTE_CHARS).collect::<String>())
    } else {
        text
    }
}

/// Builds the menu for `menu` and shows it at the click. In private
/// windows there is no "Open in Private Window" (links open as new private
/// tabs anyway), in Tor windows no "Open in Tor Window".
pub fn show(view: &WebView, menu: &ContextMenu, session: Session, run: Rc<dyn Fn(Command)>) {
    let private = session.is_private();
    let model = gio::Menu::new();
    let actions = gio::SimpleActionGroup::new();
    let add = |section: &gio::Menu, label: &str, name: &str, enabled: bool, f: Box<dyn Fn()>| {
        let action = gio::SimpleAction::new(name, None);
        action.set_enabled(enabled);
        action.connect_activate(move |_, _| f());
        actions.add_action(&action);
        section.append(Some(label), Some(&format!("ctx.{name}")));
    };
    let v = view.clone();
    let cmd = |c: fn(String) -> Command, arg: String| {
        let run = run.clone();
        Box::new(move || run(c(arg.clone()))) as Box<dyn Fn()>
    };

    if let Some(link) = &menu.link_url {
        let s = gio::Menu::new();
        add(&s, "Open Link in New Tab", "link-tab", true, cmd(Command::NewTab, link.clone()));
        add(&s, "Open Link in New Window", "link-window", true, cmd(Command::NewWindow, link.clone()));
        if !private {
            add(&s, "Open Link in Private Window", "link-private", true, cmd(Command::PrivateWindow, link.clone()));
        }
        if session != Session::Tor {
            add(&s, "Open Link in Tor Window", "link-tor", true, cmd(Command::TorWindow, link.clone()));
        }
        model.append_section(None, &s);
        let s = gio::Menu::new();
        let (v1, l1) = (v.clone(), link.clone());
        add(&s, "Save Link As…", "link-save", true, Box::new(move || v1.download_url(&l1)));
        let (v2, l2) = (v.clone(), link.clone());
        add(&s, "Copy Link Address", "link-copy", true, Box::new(move || v2.copy_text(&l2)));
        model.append_section(None, &s);
    }

    if let Some(translation) = view.image_translation() {
        let s = gio::Menu::new();
        if let Some(text) = crate::translate::of_image(&translation) {
            let v1 = v.clone();
            add(&s, "Copy Translation", "copy-translation", true, Box::new(move || v1.copy_text(&text)));
        }
        add(
            &s,
            "Show Original",
            "show-original",
            true,
            Box::new(move || crate::translate::restore_image(&translation)),
        );
        model.append_section(None, &s);
    }

    // (Chromium finds the image below its selected text too: it is about the text)
    let words = view.image_selection(&menu.selection).filter(|_| !menu.selection.trim().is_empty());
    if let Some(media) = menu.media.as_ref().filter(|_| words.is_none()) {
        let noun = match media.kind {
            MediaKind::Image => "Image",
            MediaKind::Video => "Video",
            MediaKind::Audio => "Audio",
        };
        let s = gio::Menu::new();
        let src = media.source_url.clone();
        // data: and blob: sources only make sense on their page
        let openable = src.starts_with("http://") || src.starts_with("https://");
        add(&s, &format!("Open {noun} in New Tab"), "media-tab", openable, cmd(Command::NewTab, src.clone()));
        let (v1, s1) = (v.clone(), src.clone());
        add(&s, &format!("Save {noun} As…"), "media-save", true, Box::new(move || v1.download_url(&s1)));
        if media.kind == MediaKind::Image {
            let (v4, s4) = (v.clone(), src.clone());
            add(
                &s,
                "Copy Image",
                "image-copy",
                true,
                Box::new(move || {
                    v4.copy_image(&s4, |r| {
                        if let Err(e) = r {
                            log::warn!("copy image: {e}");
                        }
                    })
                }),
            );
        }
        let (v2, s2) = (v.clone(), src.clone());
        add(&s, &format!("Copy {noun} Address"), "media-copy", openable, Box::new(move || v2.copy_text(&s2)));
        if media.kind == MediaKind::Video {
            let (v3, s3) = (v.clone(), src.clone());
            add(&s, "Picture-in-Picture", "media-pip", true, Box::new(move || v3.toggle_picture_in_picture(Some(&s3))));
        }
        model.append_section(None, &s);
    }

    if let Some(word) = menu.misspelled.as_ref().filter(|_| menu.editable) {
        let s = gio::Menu::new();
        for (i, suggestion) in menu.suggestions.iter().take(5).enumerate() {
            let (v1, w) = (v.clone(), suggestion.clone());
            add(&s, suggestion, &format!("spelling-{i}"), true, Box::new(move || v1.replace_misspelling(&w)));
        }
        if menu.suggestions.is_empty() {
            add(&s, "No Suggestions", "spelling-none", false, Box::new(|| {}));
        }
        model.append_section(None, &s);
        let s = gio::Menu::new();
        let (v1, w) = (v.clone(), word.clone());
        let label = format!("Add “{}” to Dictionary", quote(word));
        add(&s, &label, "spelling-add", true, Box::new(move || v1.add_word_to_dictionary(&w)));
        model.append_section(None, &s);
    }

    if menu.editable {
        let s = gio::Menu::new();
        let v1 = v.clone();
        add(&s, "Undo", "undo", menu.can_undo, Box::new(move || v1.undo()));
        let v1 = v.clone();
        add(&s, "Redo", "redo", menu.can_redo, Box::new(move || v1.redo()));
        model.append_section(None, &s);
        let s = gio::Menu::new();
        let v1 = v.clone();
        add(&s, "Cut", "cut", menu.can_cut, Box::new(move || v1.cut()));
        let (v1, sel) = (v.clone(), menu.selection.clone());
        add(&s, "Copy", "copy", menu.can_copy, Box::new(move || v1.copy_text(&sel)));
        let v1 = v.clone();
        add(&s, "Paste", "paste", true, Box::new(move || v1.paste()));
        let v1 = v.clone();
        add(&s, "Delete", "delete", menu.can_delete, Box::new(move || v1.delete_selection()));
        model.append_section(None, &s);
        let s = gio::Menu::new();
        let v1 = v.clone();
        add(&s, "Select All", "select-all", menu.can_select_all, Box::new(move || v1.select_all()));
        model.append_section(None, &s);
        if let Some(s) = crate::passwords::others::item(view, &actions) {
            model.append_section(None, &s);
        }
    } else if !menu.selection.trim().is_empty() {
        let s = gio::Menu::new();
        let (v1, sel) = (v.clone(), menu.selection.clone());
        add(&s, "Copy", "copy", true, Box::new(move || v1.copy_text(&sel)));
        let label = format!("Search the Web for “{}”", quote(&menu.selection));
        add(&s, &label, "search", true, cmd(Command::Search, menu.selection.clone()));
        // text of an image is not translated with its page
        if let Some(words) = words.filter(|_| session != Session::Tor) {
            let run1 = run.clone();
            let translate = move || {
                let paragraphs = splash_ocr_client::joined(words.parts.clone());
                let run1 = run1.clone();
                // (a page of its own asks what language it is)
                crate::translate::translate_image(&words, move || run1(Command::Translate(paragraphs)));
            };
            add(&s, "Translate", "translate", true, Box::new(translate));
        }
        model.append_section(None, &s);
    }

    if menu.link_url.is_none() && menu.media.is_none() && !menu.editable && menu.selection.trim().is_empty() {
        let s = gio::Menu::new();
        let v1 = v.clone();
        add(&s, "Back", "back", v.can_go_back(), Box::new(move || v1.go_back()));
        let v1 = v.clone();
        add(&s, "Forward", "forward", v.can_go_forward(), Box::new(move || v1.go_forward()));
        let v1 = v.clone();
        add(&s, "Reload", "reload", true, Box::new(move || v1.reload()));
        model.append_section(None, &s);
        let s = gio::Menu::new();
        let run1 = run.clone();
        add(&s, "Save Page As…", "save-page", true, Box::new(move || run1(Command::SavePage)));
        let run1 = run.clone();
        add(&s, "Print…", "print", true, Box::new(move || run1(Command::Print)));
        let run1 = run.clone();
        add(&s, "Bookmark This Page", "bookmark", true, Box::new(move || run1(Command::BookmarkPage)));
        let v1 = v.clone();
        add(&s, "Select All", "page-select-all", true, Box::new(move || v1.select_all()));
        model.append_section(None, &s);
        let s = gio::Menu::new();
        let page = menu.page_url.clone();
        let viewable = page.starts_with("http://") || page.starts_with("https://") || page.starts_with("file:");
        add(&s, "View Page Source", "source", viewable, cmd(Command::NewTab, format!("view-source:{page}")));
        model.append_section(None, &s);
    }

    // the extensions' own items (contextMenus API, SplashOS's CEF)
    if !private && let Some(items) = extension_items(view, menu) {
        let section = gio::Menu::new();
        add_extension_items(&section, &items, &actions);
        if section.n_items() > 0 {
            model.append_section(None, &section);
        }
    }

    // as in Chrome, last in every menu
    let s = gio::Menu::new();
    let (run1, x, y) = (run.clone(), menu.x, menu.y);
    add(&s, "Inspect", "inspect", true, Box::new(move || run1(Command::Inspect(x, y))));
    model.append_section(None, &s);

    let popover = gtk::PopoverMenu::from_model(Some(&model));
    popover.insert_action_group("ctx", Some(&actions));
    crate::ui::hang_from(&popover, view);
    popover.set_has_arrow(false);
    popover.set_halign(gtk::Align::Start);
    popover.set_position(gtk::PositionType::Bottom);
    popover.set_pointing_to(Some(&gdk::Rectangle::new(menu.x, menu.y, 1, 1)));
    popover.connect_closed(glib::clone!(
        #[weak]
        view,
        move |_| {
            view.grab_focus();
        }
    ));
    popover.popup();
    // fit it to its rows once they have their real size (it came out short
    // and scrolled)
    let p = popover.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(p) = p.upgrade() {
            p.present();
        }
    });
}

/// What CEF's extensions add to this menu: [{label, command, kind, checked,
/// enabled, items}].
fn extension_items(view: &WebView, menu: &ContextMenu) -> Option<Vec<serde_json::Value>> {
    let browser = view.browser_id()?;
    let media = match menu.media.as_ref().map(|m| &m.kind) {
        Some(MediaKind::Image) => "image",
        Some(MediaKind::Video) => "video",
        Some(MediaKind::Audio) => "audio",
        None => "",
    };
    let answer = surf_engine::query_host(&serde_json::json!({
        "type": "context_menu",
        "browser": browser,
        "page_url": menu.page_url,
        "frame_url": menu.frame_url,
        "link_url": menu.link_url.clone().unwrap_or_default(),
        "src_url": menu.media.as_ref().map(|m| m.source_url.clone()).unwrap_or_default(),
        "media": media,
        "selection": menu.selection,
        "editable": menu.editable,
    }))?;
    answer.get("items")?.as_array().cloned()
}

fn add_extension_items(section: &gio::Menu, items: &[serde_json::Value], actions: &gio::SimpleActionGroup) {
    // separators split a gio menu into sections
    let mut current = gio::Menu::new();
    let flush = |current: &gio::Menu| {
        if current.n_items() > 0 {
            section.append_section(None, current);
        }
    };
    for item in items {
        let text = |k: &str| item.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
        let flag = |k: &str, d: bool| item.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
        // Chrome's labels escape "&" as "&&" (mnemonics)
        let label = text("label").replace("&&", "\u{1}").replace('&', "").replace('\u{1}', "&");
        let command = item.get("command").and_then(|v| v.as_i64()).unwrap_or(0);
        match text("kind").as_str() {
            "separator" => {
                flush(&current);
                current = gio::Menu::new();
            }
            "submenu" => {
                let sub = gio::Menu::new();
                if let Some(children) = item.get("items").and_then(|v| v.as_array()) {
                    add_extension_items(&sub, children, actions);
                }
                current.append_submenu(Some(&label), &sub);
            }
            kind => {
                let name = format!("ext-{command}");
                let action = if kind == "checkbox" || kind == "radio" {
                    gio::SimpleAction::new_stateful(&name, None, &flag("checked", false).to_variant())
                } else {
                    gio::SimpleAction::new(&name, None)
                };
                action.set_enabled(flag("enabled", true));
                action.connect_activate(move |_, _| {
                    surf_engine::post_host_message(
                        &serde_json::json!({"type": "context_menu_click", "command": command}),
                    );
                });
                actions.add_action(&action);
                current.append(Some(&label), Some(&format!("ctx.{name}")));
            }
        }
    }
    flush(&current);
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_selections_are_cut_off() {
        assert_eq!(super::quote("  two\n words "), "two words");
        let long = super::quote(&"é".repeat(super::QUOTE_CHARS + 1));
        assert_eq!(long.chars().count(), super::QUOTE_CHARS + 1);
        assert!(long.ends_with('…'));
    }

    /// The menu shown for `menu`: its actions' names, each run once.
    fn run_all(menu: &surf_engine::ContextMenu) -> Vec<String> {
        use super::*;
        let view = WebView::new();
        let window = adw::Window::builder().content(&view).build();
        window.present();
        show(&view, menu, Session::Normal, Rc::new(|_| {}));
        let children: Vec<_> = view.observe_children().iter::<glib::Object>().flatten().collect();
        let popover =
            children.into_iter().filter_map(|c| c.downcast::<gtk::PopoverMenu>().ok()).next().expect("a menu");
        let model = popover.menu_model().unwrap();
        let mut names = Vec::new();
        for i in 0..model.n_items() {
            let Some(section) = model.item_link(i, gio::MENU_LINK_SECTION) else { continue };
            for j in 0..section.n_items() {
                let action = section.item_attribute_value(j, gio::MENU_ATTRIBUTE_ACTION, None);
                names.extend(action.and_then(|a| a.get::<String>()));
            }
        }
        for name in names.iter().filter(|n| n.contains("spelling")) {
            let _ = popover.activate_action(name, None);
        }
        window.destroy();
        names
    }

    #[gtk::test]
    fn spelling() {
        adw::init().unwrap();
        let mut menu = surf_engine::ContextMenu {
            editable: true,
            misspelled: Some("helo".into()),
            suggestions: (0..7).map(|i| format!("hello{i}")).collect(),
            ..Default::default()
        };
        let count = |names: &[String]| names.iter().filter(|n| n.starts_with("ctx.spelling-")).count();
        // five of them, and the dictionary
        assert_eq!(count(&run_all(&menu)), 6);
        menu.suggestions.clear();
        assert!(run_all(&menu).contains(&"ctx.spelling-none".to_string()));
        menu.editable = false;
        assert_eq!(count(&run_all(&menu)), 0);
    }
}
