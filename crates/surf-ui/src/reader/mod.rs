//! Reader view, as Firefox's and Chrome's reading mode: the page's article
//! alone, in a plain layout with its text size and colours to choose. A
//! book button shows in the address bar on pages that look like articles
//! (Mozilla's Readability, as in Firefox: `Readability*.js`, Apache-2.0);
//! it, or Ctrl+Alt+R, puts the article in place of the page, and again
//! loads the page back.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use surf_engine::WebView;

const READABILITY: &str = include_str!("Readability.js");
const READERABLE: &str = include_str!("Readability-readerable.js");
const READER: &str = include_str!("reader.js");

#[derive(Clone, Copy, Default, PartialEq)]
struct Page {
    /// It looks like an article.
    readerable: bool,
    /// The reader view is shown.
    active: bool,
}

type Listener = Rc<dyn Fn(&WebView)>;

thread_local! {
    static PAGES: RefCell<Vec<(glib::WeakRef<WebView>, Page)>> = const { RefCell::new(Vec::new()) };
    static LISTENERS: RefCell<Vec<Listener>> = const { RefCell::new(Vec::new()) };
}

fn page(view: &WebView) -> Page {
    PAGES
        .with_borrow(|p| p.iter().find(|(v, _)| v.upgrade().as_ref() == Some(view)).map(|(_, p)| *p))
        .unwrap_or_default()
}

fn update(view: &WebView, f: impl FnOnce(&mut Page)) {
    let changed = PAGES.with_borrow_mut(|pages| {
        pages.retain(|(v, _)| v.upgrade().is_some());
        let entry = match pages.iter().position(|(v, _)| v.upgrade().as_ref() == Some(view)) {
            Some(i) => &mut pages[i].1,
            None => {
                pages.push((view.downgrade(), Page::default()));
                &mut pages.last_mut().expect("pushed").1
            }
        };
        let before = *entry;
        f(entry);
        before != *entry
    });
    if changed {
        let listeners: Vec<_> = LISTENERS.with_borrow(|l| l.clone());
        for f in listeners {
            f(view);
        }
    }
}

/// The check for an article, as an expression.
fn readerable_script() -> String {
    format!("(function(){{{READERABLE}\nreturn String(isProbablyReaderable(document));}})()")
}

/// The reader view, as an expression ("ok" or "none").
fn reader_script(dark: bool) -> String {
    format!("(function(){{{READABILITY}\n{READERABLE}\n{READER}\nreturn surfReaderView({dark});}})()")
}

/// Follows a tab's pages: each loaded one is checked for an article.
pub fn watch(view: &WebView) {
    view.connect_is_loading_notify(|view| {
        if view.is_loading() {
            update(view, |p| *p = Page::default());
            return;
        }
        let uri = view.uri();
        if !(uri.starts_with("http://") || uri.starts_with("https://") || uri.starts_with("file:")) {
            return;
        }
        let weak = view.downgrade();
        view.evaluate(&readerable_script(), move |v| {
            if let Some(view) = weak.upgrade().filter(|v| !v.is_loading() && v.uri() == uri) {
                let readerable = v.as_deref() == Some("true");
                update(&view, |p| p.readerable = readerable);
            }
        });
    });
}

/// Shows the article in place of the page, or the page again.
pub fn toggle(view: &WebView) {
    if page(view).active {
        view.reload();
        return;
    }
    let weak = view.downgrade();
    let dark = adw::StyleManager::default().is_dark();
    view.evaluate(&reader_script(dark), move |v| {
        let Some(view) = weak.upgrade() else { return };
        match v.as_deref() {
            Some("ok") => update(&view, |p| p.active = true),
            other => log::info!("reader view: no article here ({other:?})"),
        }
    });
}

/// The address bar's button of a window; `current` is its page.
pub fn button(current: impl Fn() -> Option<WebView> + 'static) -> gtk::Button {
    let button = gtk::Button::builder()
        .icon_name("surf-reader-symbolic")
        .tooltip_text("Reader View (Ctrl+Alt+R)")
        .visible(false)
        .build();
    let current = Rc::new(current);
    let c = current.clone();
    button.connect_clicked(move |_| {
        if let Some(view) = c() {
            toggle(&view);
        }
    });
    let weak = button.downgrade();
    LISTENERS.with_borrow_mut(|l| {
        l.push(Rc::new(move |view| {
            if let Some(button) = weak.upgrade().filter(|_| current().as_ref() == Some(view)) {
                sync(&button, view);
            }
        }))
    });
    button
}

/// The window shows `view`.
pub fn sync(button: &gtk::Button, view: &WebView) {
    let p = page(view);
    button.set_visible(p.readerable || p.active);
    if p.active {
        button.add_css_class("accent");
        button.set_tooltip_text(Some("Close Reader View (Ctrl+Alt+R)"));
    } else {
        button.remove_css_class("accent");
        button.set_tooltip_text(Some("Reader View (Ctrl+Alt+R)"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_are_expressions() {
        let s = reader_script(true);
        assert!(s.starts_with("(function(){") && s.ends_with("return surfReaderView(true);})()"));
        assert!(s.contains("function Readability(") && s.contains("function surfReaderView("));
        assert!(readerable_script().contains("function isProbablyReaderable("));
    }
}
