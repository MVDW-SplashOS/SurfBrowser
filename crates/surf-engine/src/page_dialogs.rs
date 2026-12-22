//! Questions Chromium asks in a dialog of its own over a page: whether a
//! folder's files may be uploaded, whether a site may edit files. A
//! windowless page has no window for those (Chromium crashed over it), so
//! Surf's CEF (from 158.0.7.20) sends them here: "dialog" with the words,
//! again when they change, and "dialog_gone" at the end; Surf answers with
//! [`page_dialog_action`].

use std::cell::RefCell;

use gtk::glib;
use serde_json::{Value, json};

use crate::extension_tabs::{post_host_message, query_host};
use crate::webview::{WebView, view_by_browser_id};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageDialog {
    pub title: String,
    pub text: String,
    /// The buttons ("" for none).
    pub ok: String,
    pub cancel: String,
}

type Handler = Box<dyn Fn(&WebView, i64, Option<PageDialog>)>;

thread_local! {
    static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
}

/// `f` hears a page's dialogs (by id), again when one changes, and None
/// when one ends.
pub fn set_page_dialog_handler(f: impl Fn(&WebView, i64, Option<PageDialog>) + 'static) {
    HANDLER.with_borrow_mut(|h| *h = Some(Box::new(f)));
}

/// Whether the engine sends its dialogs here. One that does not crashes when
/// a folder was chosen for a page.
pub fn has_page_dialogs() -> bool {
    query_host(&json!({"type": "extension_runtime"})).is_some_and(|v| v["features"].as_i64() >= Some(7))
}

fn dialog(m: &Value) -> Option<PageDialog> {
    let text = |k: &str| m[k].as_str().unwrap_or_default().to_string();
    (m["type"] == "dialog").then(|| PageDialog {
        title: text("title"),
        text: text("text"),
        ok: text("ok"),
        cancel: text("cancel"),
    })
}

/// "dialog" and "dialog_gone"
pub(crate) fn on_message(message: &Value) {
    let (Some(browser), Some(id)) = (message["browser"].as_i64(), message["dialog"].as_i64()) else { return };
    let dialog = dialog(message);
    // not inside Chromium's own call
    glib::idle_add_local_once(move || {
        let asked = dialog.is_some();
        let handled = view_by_browser_id(browser as i32)
            .is_some_and(|view| HANDLER.with_borrow(|h| h.as_ref().map(|h| h(&view, id, dialog)).is_some()));
        if !handled && asked {
            page_dialog_action(id, "close");
        }
    });
}

/// The user's answer to dialog `id`: "ok", "cancel", or "close" (neither).
pub fn page_dialog_action(id: i64, action: &str) {
    post_host_message(&json!({"type": "dialog_action", "dialog": id, "action": action}));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_dialog() {
        let m = json!({"type": "dialog", "dialog": 2, "browser": 1, "title": "Upload 2 files to this site?",
            "text": "All of “a”", "ok": "Upload"});
        let d = dialog(&m).unwrap();
        assert_eq!(
            (d.title.as_str(), d.ok.as_str(), d.cancel.as_str()),
            ("Upload 2 files to this site?", "Upload", "")
        );
        assert_eq!(dialog(&json!({"type": "dialog_gone", "dialog": 2, "browser": 1})), None);
    }
}
