//! Keyboard Shortcuts (Ctrl+?): what every key does. The keys are asked of
//! the application, so the list cannot be behind the browser.

use adw::prelude::*;

type Section = (&'static str, &'static [(&'static str, &'static str)]);

/// Heading, and what each action does; one with keys instead of an action's
/// name is not an action (the tab bar's own, the page's).
const SECTIONS: [Section; 5] = [
    (
        "Tabs and Windows",
        &[
            ("New Tab", "win.new-tab"),
            ("Close Tab", "win.close-tab"),
            ("Reopen Closed Tab", "win.reopen-tab"),
            ("Search Tabs", "win.search-tabs"),
            ("Next Tab", "<Control>Tab"),
            ("Previous Tab", "<Control><Shift>Tab"),
            ("New Window", "app.new-window"),
            ("New Private Window", "app.new-private-window"),
            ("New Tor Window", "app.new-tor-window"),
            ("Close Window", "win.close-window"),
            ("Full Screen", "win.fullscreen"),
        ],
    ),
    (
        "Getting Around",
        &[
            ("Address Bar", "win.focus-address"),
            ("Back", "win.back"),
            ("Forward", "win.forward"),
            ("Reload", "win.reload"),
            ("Reload Without Cache", "win.hard-reload"),
        ],
    ),
    (
        "Page",
        &[
            ("Find in Page", "win.find"),
            ("Next Match", "win.find-next"),
            ("Previous Match", "win.find-previous"),
            ("Zoom In", "win.zoom-in"),
            ("Zoom Out", "win.zoom-out"),
            ("Reset Zoom", "win.zoom-reset"),
            ("Reader View", "win.reader"),
            ("Picture-in-Picture", "win.picture-in-picture"),
            ("Print", "win.print"),
            ("Save Page", "win.save-page"),
        ],
    ),
    (
        "Bookmarks, History and Downloads",
        &[
            ("Bookmark Page", "win.bookmark-page"),
            ("Bookmarks Bar", "win.bookmarks-bar"),
            ("Bookmarks", "win.bookmarks"),
            ("History", "win.history"),
            ("Downloads", "win.downloads"),
            ("Clear Browsing Data", "win.clear-data"),
        ],
    ),
    (
        "Tools",
        &[
            ("Main Menu", "F10"),
            ("Settings", "win.settings"),
            ("Keyboard Shortcuts", "win.shortcuts"),
            ("Task Manager", "win.task-manager"),
            ("Developer Tools", "win.devtools"),
            ("Console", "win.devtools-console"),
            ("Select an Element", "win.devtools-pick"),
        ],
    ),
];

/// The keys of an entry: its own, or the action's.
fn keys_of(app: &gtk::Application, entry: &str) -> Vec<String> {
    if entry.starts_with("win.") || entry.starts_with("app.") {
        return app.accels_for_action(entry).iter().map(|k| k.to_string()).collect();
    }
    vec![entry.to_string()]
}

pub fn show(window: &adw::ApplicationWindow) {
    let Some(app) = window.application() else { return };
    let page = adw::PreferencesPage::new();
    for (title, entries) in SECTIONS {
        let group = adw::PreferencesGroup::builder().title(title).build();
        for (name, entry) in entries {
            // (an action this window does not have, as in a Tor window)
            let keys = keys_of(&app, entry);
            let Some(first) = keys.first() else { continue };
            let row = adw::ActionRow::builder().title(*name).build();
            row.add_suffix(&gtk::ShortcutLabel::builder().accelerator(first).valign(gtk::Align::Center).build());
            group.add(&row);
        }
        page.add(&group);
    }
    let view = adw::ToolbarView::builder().content(&page).build();
    view.add_top_bar(&adw::HeaderBar::new());
    let (width, height) = crate::ui::LIST_DIALOG;
    let dialog = adw::Dialog::builder()
        .title("Keyboard Shortcuts")
        .content_width(width)
        .content_height(height)
        .child(&view)
        .build();
    dialog.present(Some(window));
}
