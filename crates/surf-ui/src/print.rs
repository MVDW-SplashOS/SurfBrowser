//! Print (Ctrl+P, or a page's own button): the system's print dialog, then
//! the page as a PDF for the chosen paper. "Print to File" in that dialog
//! saves the PDF.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;

use adw::prelude::*;
use gtk::{gio, glib};
use surf_engine::{Paper, WebView};

thread_local! {
    /// The last choices, for the next time.
    static LAST: RefCell<Option<(gtk::PageSetup, gtk::PrintSettings)>> = const { RefCell::new(None) };
    static OPEN: Cell<bool> = const { Cell::new(false) };
}

/// Where the PDF waits for the printer: in memory, and only for this user.
fn pdf_path() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    glib::user_runtime_dir().join(format!("surf-print-{}-{n}.pdf", std::process::id()))
}

/// Prints `view`'s page, or (`html`) the document of one of its frames.
pub fn print(window: &gtk::Window, view: &WebView, html: &str) {
    // one dialog at a time: a page calling print() over and over
    if OPEN.replace(true) {
        return;
    }
    let dialog = gtk::PrintDialog::builder().title("Print").modal(true).build();
    let settings = LAST.with_borrow(|last| match last {
        Some((page, settings)) => {
            dialog.set_page_setup(page);
            settings.copy()
        }
        None => gtk::PrintSettings::new(),
    });
    // a file ("Print to File") has this page's name, in the folder of the
    // last one: not the last one's own name
    if let Some(folder) = settings.get("output-uri").and_then(|uri| gio::File::for_uri(&uri).parent()?.path()) {
        settings.set("output-dir", folder.to_str());
    }
    settings.set("output-uri", None);
    settings.set("output-basename", Some(&file_name(&view.title())));
    dialog.set_print_settings(&settings);
    // a page that prints and then closes itself waits for its PDF
    let hold = view.hold_open();
    let (w, v, d, html) = (window.clone(), view.clone(), dialog.clone(), html.to_owned());
    dialog.setup(Some(window), gio::Cancellable::NONE, move |chosen| {
        OPEN.set(false);
        let setup = match chosen {
            Ok(setup) => setup,
            Err(e) => {
                // cancelled; the portal calls Escape a failure
                log::info!("printing: no printer chosen ({})", e.message());
                return;
            }
        };
        LAST.set(Some((setup.page_setup(), setup.print_settings())));
        if html.is_empty() {
            send(&w, &d, setup, &v, move || drop(hold));
            return;
        }
        // a frame's document, in a page of its own that nobody sees
        let frame = v.new_sibling();
        // (it keeps itself alive until it has loaded)
        let (job, d) = (Cell::new(Some((setup, hold, frame.clone()))), d.clone());
        frame.connect_is_loading_notify(move |frame| {
            if frame.is_loading() {
                return;
            }
            if let Some((setup, hold, f)) = job.take() {
                send(&w, &d, setup, frame, move || {
                    drop(hold);
                    f.close();
                });
            }
        });
        frame.load_uri(&format!("data:text/html;charset=utf-8;base64,{}", glib::base64_encode(html.as_bytes())));
    });
}

/// The page as a PDF for the chosen paper, to the printer (or the file);
/// `made` runs once the page is no longer needed.
fn send(
    window: &gtk::Window,
    dialog: &gtk::PrintDialog,
    setup: gtk::PrintSetup,
    view: &WebView,
    made: impl FnOnce() + 'static,
) {
    let page = setup.page_setup();
    let paper = Paper { width: page.paper_width(gtk::Unit::Inch), height: page.paper_height(gtk::Unit::Inch) };
    let path = pdf_path();
    let (window, dialog, file) = (window.clone(), dialog.clone(), path.clone());
    view.print_to_pdf(&path, paper, move |ok| {
        // not inside CEF's callback
        glib::idle_add_local_once(move || {
            made();
            if !ok {
                log::warn!("printing: no PDF of the page");
                let _ = std::fs::remove_file(&file);
                return failed(&window, "The page could not be prepared for printing.");
            }
            let w = window.clone();
            dialog.print_file(
                Some(&window),
                Some(&setup),
                &gio::File::for_path(&file),
                gio::Cancellable::NONE,
                move |r| {
                    match r {
                        Ok(()) => log::info!("printed a page"),
                        Err(e) => failed(&w, e.message()),
                    }
                    let _ = std::fs::remove_file(&file);
                },
            );
        });
    });
}

fn failed(window: &gtk::Window, why: &str) {
    log::warn!("printing failed: {why}");
    let dialog = adw::AlertDialog::builder().heading("Could Not Print").body(why).build();
    dialog.add_response("close", "Close");
    dialog.present(Some(window));
}

/// A page title as a file name ("Print to File").
fn file_name(title: &str) -> String {
    let name: String =
        title.chars().map(|c| if c == '/' || c == '\\' || c.is_control() { ' ' } else { c }).take(80).collect();
    let name = name.trim().trim_start_matches('.').trim();
    if name.is_empty() { "Page".into() } else { name.into() }
}

#[cfg(test)]
mod tests {
    use super::file_name;

    #[test]
    fn page_titles_as_file_names() {
        assert_eq!(file_name("Invoice 12/2026"), "Invoice 12 2026");
        assert_eq!(file_name("  ../.. "), "..");
        assert_eq!(file_name(""), "Page");
    }
}
