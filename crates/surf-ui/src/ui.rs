//! Small pieces every window needs.

use adw::prelude::*;
use gtk::{gdk, gio, glib};

/// The app's stylesheet, on top of SplashAdwaita.
pub fn style(css: &str) {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(css);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
}

/// Surf's logo, so windows and the About dialog have it also when it is not
/// installed (a build from source): copied into an icon folder of the cache.
pub fn install_icon() {
    const SVG: &[u8] = include_bytes!("../../../data/com.splashos.Surf.svg");
    const TRANSLATE: &[u8] = include_bytes!("../../../data/surf-translate-symbolic.svg");
    const READER: &[u8] = include_bytes!("../../../data/surf-reader-symbolic.svg");
    let dir = glib::user_cache_dir().join("surf-browser/icons");
    let icons = dir.join("hicolor/scalable");
    for (file, svg) in [
        (icons.join("apps").join(format!("{}.svg", crate::APP_ID)), SVG),
        (icons.join("actions/surf-translate-symbolic.svg"), TRANSLATE),
        (icons.join("actions/surf-reader-symbolic.svg"), READER),
    ] {
        if std::fs::read(&file).ok().as_deref() != Some(svg) {
            let written =
                file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&file, svg));
            if let Err(e) = written {
                log::warn!("cannot write the icon {}: {e}", file.display());
            }
        }
    }
    if let Some(display) = gdk::Display::default() {
        gtk::IconTheme::for_display(&display).add_search_path(&dir);
    }
    gtk::Window::set_default_icon_name(crate::APP_ID);
}

/// `app.about`, the same in every SplashOS app.
pub fn about(app: &adw::Application, id: &'static str, name: &'static str) {
    let action = gio::SimpleAction::new("about", None);
    let a = app.clone();
    action.connect_activate(move |_, _| {
        let dialog = adw::AboutDialog::builder()
            .application_icon(id)
            .application_name(name)
            .developer_name("SplashOS")
            .version(env!("CARGO_PKG_VERSION"))
            .website(env!("CARGO_PKG_REPOSITORY"))
            .issue_url(concat!(env!("CARGO_PKG_REPOSITORY"), "/issues"))
            .license_type(gtk::License::Gpl30)
            .build();
        dialog.present(a.active_window().as_ref());
    });
    app.add_action(&action);
}

/// An action without a parameter on `map`, with its shortcuts.
pub fn action(
    app: &adw::Application,
    map: &impl IsA<gio::ActionMap>,
    scope: &str,
    name: &str,
    keys: &[&str],
    f: impl Fn() + 'static,
) -> gio::SimpleAction {
    let action = gio::SimpleAction::new(name, None);
    action.connect_activate(move |_, _| f());
    map.add_action(&action);
    if !keys.is_empty() {
        app.set_accels_for_action(&format!("{scope}.{name}"), keys);
    }
    action
}

/// The search field in a dialog's header bar. Escape closes the dialog, as
/// it does the ones without (the field would keep the key for itself).
pub fn search_entry(placeholder: &str) -> gtk::SearchEntry {
    let search = gtk::SearchEntry::builder().placeholder_text(placeholder).hexpand(true).build();
    search.connect_stop_search(|s| {
        if let Some(dialog) = s.ancestor(adw::Dialog::static_type()).and_downcast::<adw::Dialog>() {
            dialog.close();
        }
    });
    search
}

// How large the dialogs are, so that one that opens from the same menu looks
// like the one before it: a list to look through, a few rows to fill in or
// read (as high as they need), and a list beside its folders.
pub(crate) const LIST_DIALOG: (i32, i32) = (640, 600);
pub(crate) const FORM_WIDTH: i32 = 460;
pub(crate) const FOLDERS_DIALOG: (i32, i32) = (860, 600);

/// A dialog's list, scrolled, with the edges and the width that
/// AdwPreferencesPage gives the others.
pub(crate) fn list_page(content: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    content.set_valign(gtk::Align::Start);
    let clamp = adw::Clamp::builder()
        .child(content)
        .maximum_size(600)
        .tightening_threshold(400)
        .margin_top(24)
        .margin_bottom(24)
        .margin_start(12)
        .margin_end(12)
        .build();
    gtk::ScrolledWindow::builder().child(&clamp).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build()
}

/// What a list shows in place of rows when there are none.
pub(crate) fn empty_page(icon: &str, title: &str, description: &str) -> adw::StatusPage {
    adw::StatusPage::builder().icon_name(icon).title(title).description(description).vexpand(true).hexpand(true).build()
}

/// What it shows when a search finds nothing.
pub(crate) fn nothing_found() -> adw::StatusPage {
    empty_page("edit-find-symbolic", "No Results Found", "Try a different search")
}

/// The row of a group that has nothing in it yet.
pub(crate) fn none_row(text: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder().title(text).css_classes(["dim-label"]).build();
    // (nothing to do with it: the keys go on to what there is)
    row.set_focusable(false);
    row
}

/// A button at the end of a row in a list.
pub fn row_button(icon: &str, tooltip: &str) -> gtk::Button {
    gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tooltip)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build()
}

// A toolbar popover's width: a few lines, or a list of things.
pub(crate) const POPOVER: i32 = 300;
pub(crate) const LIST_POPOVER: i32 = 360;

/// What a popover of the toolbar holds: the same edges and gaps in all.
/// (12 px from the edge: 8 are the popover's own.)
pub fn popover_content(width: i32) -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(4)
        .margin_bottom(4)
        .margin_start(4)
        .margin_end(4)
        .width_request(width)
        .build()
}

/// Something to do in a popover, looking like a menu's entry: its words begin
/// where the popover's others do (6 px in), and all of the line is clicked.
pub(crate) fn popover_button(label: &str) -> gtk::Button {
    static STYLED: std::sync::Once = std::sync::Once::new();
    STYLED.call_once(|| style("button.popover-button { padding: 0 6px; min-height: 32px; font-weight: normal; }"));
    let button = gtk::Button::builder().label(label).hexpand(true).css_classes(["flat", "popover-button"]).build();
    if let Some(label) = button.child().and_downcast::<gtk::Label>() {
        label.set_xalign(0.0);
    }
    button
}

/// A flat icon button for header bars.
pub fn icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    gtk::Button::builder().icon_name(icon).tooltip_text(tooltip).build()
}

/// `banner` with an X at its end that closes it (libadwaita's has none).
/// `closed` runs after that: whoever shows the banner keeps it closed.
pub(crate) fn closable(banner: &adw::Banner, closed: impl Fn() + 'static) -> gtk::Overlay {
    static STYLED: std::sync::Once = std::sync::Once::new();
    // (room for the X, in the banner's own colors)
    STYLED.call_once(|| {
        style(
            "overlay.closable > banner > revealer > widget:dir(ltr) { padding-right: 42px; }
             overlay.closable > banner > revealer > widget:dir(rtl) { padding-left: 42px; }
             overlay.closable > button { min-width: 24px; min-height: 24px; padding: 0; margin: 0 9px; }",
        );
    });
    let close = icon_button("window-close-symbolic", "Dismiss");
    close.set_css_classes(&["flat", "circular"]);
    close.set_focus_on_click(false);
    close.set_halign(gtk::Align::End);
    close.set_valign(gtk::Align::Center);
    banner.bind_property("revealed", &close, "visible").sync_create().build();
    let b = banner.downgrade();
    close.connect_clicked(move |_| {
        if let Some(b) = b.upgrade() {
            b.set_revealed(false);
        }
        closed();
    });
    let overlay = gtk::Overlay::builder().child(banner).css_classes(["closable"]).build();
    // (while the banner slides in and out)
    overlay.set_overflow(gtk::Overflow::Hidden);
    overlay.add_overlay(&close);
    overlay
}

/// Makes `popover` a child of `parent`, until it closes. A parent that goes
/// first (its tab or window closes) takes it along: GTK leaves that to us,
/// and a popover whose parent is gone crashes.
pub(crate) fn hang_from(popover: &impl IsA<gtk::Popover>, parent: &impl IsA<gtk::Widget>) {
    let (popover, parent) = (popover.as_ref(), parent.as_ref());
    popover.set_parent(parent);
    let p = popover.downgrade();
    let gone = parent.connect_destroy(move |_| {
        if let Some(p) = p.upgrade() {
            p.unparent();
        }
    });
    let (parent, gone) = (parent.downgrade(), std::cell::Cell::new(Some(gone)));
    popover.connect_closed(move |p| {
        // (after the chosen action has run)
        let (p, parent, gone) = (p.clone(), parent.clone(), gone.take());
        glib::idle_add_local_once(move || {
            p.unparent();
            if let (Some(parent), Some(gone)) = (parent.upgrade(), gone) {
                parent.disconnect(gone);
            }
        });
    });
}

/// Shows a right-click menu at (`x`, `y`) in `parent`, until it closes.
pub(crate) fn popup_at(popover: &gtk::PopoverMenu, parent: &gtk::Widget, x: f64, y: f64) {
    hang_from(popover, parent);
    popover.set_has_arrow(false);
    popover.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    arrows_stay_in(popover);
    popover.popup();
    // the parent (no menu button) does not lay the popover out again: once
    // its rows have their real size, fit it to them (else it came out short
    // and scrolled)
    let p = popover.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(p) = p.upgrade() {
            p.present();
        }
    });
}

/// The arrow keys stay in `menu`. GTK moves the focus from the window down,
/// and a menu that hangs from a tab or a list's row is no place their
/// containers know: Down went from the menu to the toolbar.
pub(crate) fn arrows_stay_in(menu: &gtk::PopoverMenu) {
    const NAME: &str = "surf-arrows";
    let controllers = menu.observe_controllers();
    let there = (0..controllers.n_items()).filter_map(|i| controllers.item(i).and_downcast::<gtk::EventController>());
    if there.into_iter().any(|c| c.name().as_deref() == Some(NAME)) {
        return;
    }
    let keys = gtk::EventControllerKey::builder().name(NAME).propagation_phase(gtk::PropagationPhase::Capture).build();
    keys.connect_key_pressed(|keys, key, _, _| {
        let to = match key {
            gtk::gdk::Key::Down | gtk::gdk::Key::KP_Down => gtk::DirectionType::Down,
            gtk::gdk::Key::Up | gtk::gdk::Key::KP_Up => gtk::DirectionType::Up,
            _ => return glib::Propagation::Proceed,
        };
        let Some(menu) = keys.widget() else { return glib::Propagation::Proceed };
        let before = menu.root().and_then(|r| r.focus());
        menu.child_focus(to);
        // a row of buttons (the zoom's) keeps the focus among its own
        if let Some(before) = before.filter(|b| b.is::<gtk::Button>() && b.is_ancestor(&menu)) {
            let down = to == gtk::DirectionType::Down;
            if let Some(next) = next_line(&menu, &before, down) {
                next.grab_focus();
            }
        }
        glib::Propagation::Stop
    });
    menu.add_controller(keys);
}

/// The first item on the line below (or above) `from` in a menu.
fn next_line(menu: &gtk::Widget, from: &gtk::Widget, down: bool) -> Option<gtk::Widget> {
    fn items(w: &gtk::Widget, found: &mut Vec<gtk::Widget>) {
        let mut child = w.first_child();
        while let Some(c) = child {
            if c.is_mapped() && c.is_sensitive() {
                let item = c.is::<gtk::Button>() || c.type_().name() == "GtkModelButton";
                if item { found.push(c.clone()) } else { items(&c, found) }
            }
            child = c.next_sibling();
        }
    }
    let middle = |w: &gtk::Widget| w.compute_bounds(menu).map(|b| b.center().y());
    let (here, mut all) = (middle(from)?, Vec::new());
    items(menu, &mut all);
    let away = |w: &gtk::Widget| middle(w).map(|y| if down { y - here } else { here - y });
    // (the first of those as near)
    all.into_iter().filter(|w| away(w).is_some_and(|d| d > 4.0)).min_by(|a, b| away(a).partial_cmp(&away(b)).unwrap())
}

/// Makes `menu` again from its `model`, which was filled anew. GTK keeps the
/// pages of the submenus that were in it, and opened those instead of the new
/// ones of the same name: without items, and no key closed the menu.
pub(crate) fn fill_again(menu: &gtk::PopoverMenu, model: &impl IsA<gtk::gio::MenuModel>) {
    menu.set_menu_model(None::<&gtk::gio::MenuModel>);
    menu.set_menu_model(Some(model));
}

/// The menu open in `window`, one that something else made (a tab's).
pub(crate) fn open_menu(window: &impl IsA<gtk::Root>) -> Option<gtk::PopoverMenu> {
    window.as_ref().focus()?.ancestor(gtk::PopoverMenu::static_type()).and_downcast()
}

/// A click with the middle button on `widget`, as its own click: when it is
/// let go there.
pub fn on_middle_click(widget: &impl IsA<gtk::Widget>, f: impl Fn() + 'static) {
    let click = gtk::GestureClick::builder().button(gtk::gdk::BUTTON_MIDDLE).build();
    click.connect_pressed(|g, _, _, _| {
        g.set_state(gtk::EventSequenceState::Claimed);
    });
    click.connect_released(move |g, _, x, y| {
        if g.widget().is_some_and(|w| w.contains(x, y)) {
            f();
        }
    });
    widget.add_controller(click);
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    fn sources(dir: &Path, found: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, found);
            } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("ui.rs") {
                found.push((path.display().to_string(), std::fs::read_to_string(&path).unwrap()));
            }
        }
    }

    /// Gaps are steps of 6 px (3 between things that belong together), and
    /// the dialogs of the sizes in this file.
    #[test]
    fn everything_is_on_the_grid() {
        let mut files = Vec::new();
        sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
        assert!(files.len() > 50);
        let gaps = ["spacing(", "margin_top(", "margin_bottom(", "margin_start(", "margin_end("];
        let more = ["top_margin(", "bottom_margin(", "left_margin(", "right_margin("];
        let mut wrong = Vec::new();
        for (file, text) in &files {
            for (n, line) in text.lines().enumerate() {
                let numbers = |name: &str| -> Vec<i32> {
                    let after = line.split(name).skip(1);
                    after.filter_map(|rest| rest.split(')').next()?.parse().ok()).collect()
                };
                let off = |name: &&str| numbers(name).iter().any(|v| ![0, 3, 6, 12, 18, 24].contains(v));
                let sized = numbers("content_width(").iter().any(|v| *v > 100);
                if gaps.iter().chain(&more).any(off) || sized {
                    wrong.push(format!("{file}:{}: {}", n + 1, line.trim()));
                }
            }
        }
        assert!(wrong.is_empty(), "off the grid:\n{}", wrong.join("\n"));
    }
}
