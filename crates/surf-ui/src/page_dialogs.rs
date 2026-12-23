//! The engine's own questions about a page (surf-engine's page_dialogs.rs):
//! uploading a folder, a site that wants to edit files.

use std::cell::RefCell;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use surf_engine::{PageDialog, WebView, page_dialog_action};

/// A page can bring the question under a click or a key press meant for
/// something else: "yes" waits this long (as in Chrome).
const UNINTENDED: Duration = Duration::from_millis(500);

thread_local! {
    static OPEN: RefCell<Vec<(i64, adw::AlertDialog)>> = const { RefCell::new(Vec::new()) };
}

pub fn install() {
    surf_engine::set_page_dialog_handler(|view, id, dialog| {
        let open = OPEN.with_borrow(|o| o.iter().find(|(i, _)| *i == id).map(|(_, d)| d.clone()));
        match (open, dialog) {
            (Some(open), Some(dialog)) => fill(&open, &dialog),
            (Some(open), None) => {
                OPEN.with_borrow_mut(|o| o.retain(|(i, _)| *i != id));
                open.force_close();
            }
            (None, Some(dialog)) => ask(view, id, &dialog),
            (None, None) => {}
        }
    });
}

fn fill(dialog: &adw::AlertDialog, words: &PageDialog) {
    dialog.set_heading(Some(&words.title));
    dialog.set_body(&words.text);
}

fn ask(view: &WebView, id: i64, words: &PageDialog) {
    log::info!("the page's dialog {id}: {}", words.title);
    let dialog = adw::AlertDialog::new(None, None);
    fill(&dialog, words);
    let cancel = match words.cancel.as_str() {
        "" if words.ok.is_empty() => "Close",
        "" => "Cancel",
        label => label,
    };
    dialog.add_response("cancel", cancel);
    if !words.ok.is_empty() {
        dialog.add_response("ok", &words.ok);
        dialog.set_response_enabled("ok", false);
        let d = dialog.downgrade();
        glib::timeout_add_local_once(UNINTENDED, move || {
            if let Some(d) = d.upgrade() {
                d.set_response_enabled("ok", true);
            }
        });
    }
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("close");
    dialog.connect_response(None, move |_, response| {
        // (closed because the engine's is gone: it has its answer)
        let asked = OPEN.with_borrow_mut(|o| {
            let before = o.len();
            o.retain(|(i, _)| *i != id);
            o.len() < before
        });
        if asked {
            log::info!("the page's dialog {id}: {response}");
            page_dialog_action(id, response);
        }
    });
    OPEN.with_borrow_mut(|o| o.push((id, dialog.clone())));
    dialog.present(Some(view));
}

/// A page wants a folder, and the engine is one that crashes over it.
pub(crate) fn no_folders(view: Option<&WebView>) {
    let dialog = adw::AlertDialog::builder()
        .heading("Folders Cannot Be Uploaded")
        .body(
            "This version of the browser engine cannot give a site a folder. Update Surf, or choose the files instead.",
        )
        .build();
    dialog.add_response("close", "Close");
    dialog.present(view);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gtk::test]
    fn a_folder_for_a_stock_engine() {
        adw::init().unwrap();
        let view = WebView::new();
        let window = adw::Window::builder().content(&view).build();
        window.present();
        no_folders(Some(&view));
        let dialog = window.visible_dialog().and_downcast::<adw::AlertDialog>().unwrap();
        assert_eq!(dialog.heading().as_deref(), Some("Folders Cannot Be Uploaded"));
        dialog.force_close();
        window.destroy();
    }
}
