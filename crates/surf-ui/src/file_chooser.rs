//! File choosers for pages (`<input type=file>`): GTK's file dialog. On
//! SplashOS the browser makes GTK use the desktop portal (see
//! [`use_portal`]), so SplashOS's file chooser (SplashFiles) shows it.

use std::path::{Path, PathBuf};

use gtk::prelude::*;
use gtk::{gio, glib};
use surf_engine::{FileChooserMode, FileChooserRequest, WebView};

/// On SplashOS: GTK asks the desktop portal for file choosers (and for
/// opening files), as it does inside Flatpak. Call before GTK starts.
pub fn use_portal() {
    if !crate::on_splashos() {
        return;
    }
    let mut debug = std::env::var("GDK_DEBUG").unwrap_or_default();
    if debug.split([',', ':', ' ']).any(|f| f == "portals") {
        return;
    }
    if !debug.is_empty() {
        debug.push(',');
    }
    debug.push_str("portals");
    // SAFETY: called first thing in main, before any other thread starts.
    unsafe { std::env::set_var("GDK_DEBUG", debug) };
}

/// Install the handler (once per process).
pub fn install() {
    surf_engine::set_file_chooser(|view, request| show(view.as_ref(), request));
}

/// What the page accepts (`image/*`, `.pdf`): (MIME types, extensions).
fn accepted(accept: &[String]) -> (Vec<&str>, Vec<&str>) {
    let mut mimes = Vec::new();
    let mut suffixes = Vec::new();
    for a in accept.iter().map(|a| a.trim()) {
        if let Some(ext) = a.strip_prefix('.').filter(|e| !e.is_empty()) {
            suffixes.push(ext);
        } else if a.contains('/') {
            mimes.push(a);
        }
    }
    (mimes, suffixes)
}

/// The filter for what the page accepts, if it says.
pub fn filter(accept: &[String]) -> Option<gtk::FileFilter> {
    let (mimes, suffixes) = accepted(accept);
    if mimes.is_empty() && suffixes.is_empty() {
        return None;
    }
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("Accepted Files"));
    mimes.iter().for_each(|m| filter.add_mime_type(m));
    suffixes.iter().for_each(|e| filter.add_suffix(e));
    Some(filter)
}

fn show(view: Option<&WebView>, request: FileChooserRequest) {
    if request.mode == FileChooserMode::OpenFolder && !surf_engine::has_page_dialogs() {
        request.cancel();
        return crate::page_dialogs::no_folders(view);
    }
    let parent = view.and_then(|v| v.root()).and_downcast::<gtk::Window>();
    let title = match (request.title.as_str(), request.mode) {
        ("", FileChooserMode::OpenMultiple) => "Choose Files",
        ("", FileChooserMode::OpenFolder) => "Choose a Folder",
        ("", FileChooserMode::Save) => "Save File",
        ("", FileChooserMode::Open) => "Choose a File",
        (t, _) => t,
    };
    let dialog = gtk::FileDialog::builder().title(title).modal(true).build();
    if let Some(f) = filter(&request.accept) {
        let all = gtk::FileFilter::new();
        all.set_name(Some("All Files"));
        all.add_pattern("*");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&f);
        filters.append(&all);
        dialog.set_filters(Some(&filters));
        dialog.set_default_filter(Some(&f));
    }
    if !request.default_path.is_empty() {
        let path = Path::new(&request.default_path);
        if path.is_dir() {
            dialog.set_initial_folder(Some(&gio::File::for_path(path)));
        } else if path.is_absolute() {
            dialog.set_initial_file(Some(&gio::File::for_path(path)));
        } else if let Some(name) = path.file_name() {
            dialog.set_initial_name(Some(&name.to_string_lossy()));
        }
    }
    let parent = parent.as_ref();
    let none = None::<&gio::Cancellable>;
    let one = |r: Result<gio::File, glib::Error>| r.ok().and_then(|f| f.path()).into_iter().collect::<Vec<PathBuf>>();
    match request.mode {
        FileChooserMode::Open => dialog.open(parent, none, move |r| request.choose(&one(r))),
        FileChooserMode::OpenFolder => dialog.select_folder(parent, none, move |r| request.choose(&one(r))),
        FileChooserMode::Save => dialog.save(parent, none, move |r| request.choose(&one(r))),
        FileChooserMode::OpenMultiple => dialog.open_multiple(parent, none, move |r| {
            let paths = r
                .ok()
                .map(|files| {
                    files.iter::<gio::File>().filter_map(|f| f.ok().and_then(|f| f.path())).collect::<Vec<_>>()
                })
                .unwrap_or_default();
            request.choose(&paths)
        }),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn accepts() {
        let list = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(super::accepted(&[]), (vec![], vec![]));
        assert_eq!(super::accepted(&list(&["", ".", "nonsense"])), (vec![], vec![]));
        assert_eq!(super::accepted(&list(&["image/*", " .pdf"])), (vec!["image/*"], vec!["pdf"]));
    }
}
