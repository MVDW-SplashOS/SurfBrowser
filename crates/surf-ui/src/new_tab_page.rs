//! The new tab page: over a blank tab, the most visited sites as tiles, as
//! in Chrome. One tile per site (eight videos of one site are one tile),
//! ranked by visits, more recent first among equals. Click: open here;
//! middle click: a new tab; right click: Remove (the site stays in the
//! history, the page just doesn’t show it). Private windows say what
//! private windows are instead.

use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use surf_engine::WebView;

use crate::window::Session;

use crate::{favicons, history, ui};

/// Tiles beside each other.
const PER_LINE: usize = 4;
const TILES: usize = 8;

/// The sites to show: at most `n`, by site (host), most visited first. A
/// site's tile opens its most visited page, the front page when that is
/// among its pages.
pub fn top_sites(entries: &[history::Entry], hidden: &BTreeSet<String>, n: usize) -> Vec<history::Entry> {
    struct Site {
        visits: u64,
        last: i64,
        best: history::Entry,
    }
    let mut sites: HashMap<String, Site> = HashMap::new();
    for e in entries {
        if !(e.url.starts_with("https://") || e.url.starts_with("http://")) {
            continue;
        }
        let Some(host) = host(&e.url) else { continue };
        if hidden.contains(&host) {
            continue;
        }
        let front = is_front(&e.url);
        let site = sites.entry(host).or_insert_with(|| Site { visits: 0, last: 0, best: e.clone() });
        site.visits += e.visits as u64;
        site.last = site.last.max(e.last);
        let best_front = is_front(&site.best.url);
        if (front && !best_front) || (front == best_front && e.visits > site.best.visits) {
            site.best = e.clone();
        }
    }
    let mut sites: Vec<Site> = sites.into_values().collect();
    sites.sort_by(|a, b| b.visits.cmp(&a.visits).then(b.last.cmp(&a.last)).then(a.best.url.cmp(&b.best.url)));
    sites.into_iter().take(n).map(|s| s.best).collect()
}

fn host(url: &str) -> Option<String> {
    let host = glib::Uri::parse(url, glib::UriFlags::NONE).ok()?.host()?.to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

/// A site's front page: no path beyond "/", no query.
fn is_front(url: &str) -> bool {
    let rest = history::bare(url);
    let path = rest.split_once('/').map_or("", |(_, p)| p);
    path.is_empty() || path == "#"
}

/// The letter for a site without an icon: of its name, the part before
/// the top-level domain (en.wikipedia.org: W).
fn site_letter(host: &str) -> String {
    let labels: Vec<&str> = host.split('.').collect();
    let name = if labels.len() >= 2 { labels[labels.len() - 2] } else { host };
    name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default()
}

/// Sites taken off the new tab page (table `hidden_sites`).
fn hidden() -> BTreeSet<String> {
    let db = crate::db::shared();
    // the new-tab-hidden.json of earlier versions
    crate::db::import_once("new-tab-hidden.json", |text| {
        let hosts: Vec<String> = serde_json::from_str(text).unwrap_or_default();
        for host in hosts {
            crate::db::check(
                "import a hidden site",
                db.execute("INSERT OR IGNORE INTO hidden_sites (host) VALUES (?1)", [host]),
            );
        }
    });
    let read = || -> rusqlite::Result<BTreeSet<String>> {
        let mut st = db.prepare("SELECT host FROM hidden_sites")?;
        st.query_map([], |r| r.get(0))?.collect()
    };
    crate::db::check("read the hidden sites", read()).unwrap_or_default()
}

fn hide(host: &str) {
    crate::db::check(
        "hide a site",
        crate::db::shared().execute("INSERT OR IGNORE INTO hidden_sites (host) VALUES (?1)", [host]),
    );
    // every open new tab page
    history::store().touch();
}

fn style() {
    thread_local!(static DONE: Cell<bool> = const { Cell::new(false) });
    if DONE.replace(true) {
        return;
    }
    ui::style(
        ".new-tab-page { background-color: @view_bg_color; }
         .new-tab-tile { padding: 12px 6px; border-radius: 12px; }
         .new-tab-icon { min-width: 48px; min-height: 48px; border-radius: 24px;
                         background-color: alpha(@view_fg_color, 0.08); }
         .new-tab-letter { font-size: 20px; font-weight: bold; }",
    );
}

/// Puts the new tab page over `view` in `overlay`. `open_new_tab` opens a
/// page in a new tab (a tile's middle click).
pub fn attach(overlay: &gtk::Overlay, view: &WebView, session: Session, open_new_tab: Rc<dyn Fn(&str)>) {
    style();
    match session {
        Session::Tor => return crate::tor_page::attach(overlay, view),
        Session::Private => return attach_private(overlay, view),
        Session::Normal => {}
    }
    let grid = gtk::FlowBox::builder()
        .max_children_per_line(PER_LINE as u32)
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(true)
        .column_spacing(12)
        .row_spacing(12)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    let page = gtk::Box::builder()
        .css_classes(["new-tab-page"])
        .halign(gtk::Align::Fill)
        .valign(gtk::Align::Fill)
        .visible(false)
        .build();
    let clamp = adw::Clamp::builder().maximum_size(640).hexpand(true).valign(gtk::Align::Center).child(&grid).build();
    page.append(&clamp);
    overlay.add_overlay(&page);

    let fill = {
        let (grid, view, open_new_tab) = (grid.downgrade(), view.downgrade(), open_new_tab.clone());
        move || {
            let Some(grid) = grid.upgrade() else { return };
            while let Some(child) = grid.first_child() {
                grid.remove(&child);
            }
            let Some(view) = view.upgrade() else { return };
            let sites = top_sites(&history::store().entries(), &hidden(), TILES);
            // (a few of them are in the middle too)
            grid.set_min_children_per_line(sites.len().clamp(1, PER_LINE) as u32);
            for site in sites {
                grid.append(&tile(&site, &view, open_new_tab.clone()));
            }
        }
    };
    let update = {
        // (weak: the history, which tells of changes, outlives the tab)
        let (page, fill) = (page.downgrade(), Rc::new(fill));
        move |view: &WebView| {
            let Some(page) = page.upgrade() else { return };
            let uri = view.uri();
            let blank = (uri.is_empty() || uri == "about:blank") && view.load_error() == 0 && !view.opened_by_page();
            if blank {
                fill();
            }
            page.set_visible(blank);
        }
    };
    let update = Rc::new(update);
    let u = update.clone();
    view.connect_uri_notify(move |v| u(v));
    let u = update.clone();
    view.connect_load_error_notify(move |v| u(v));
    // history changes (and Remove) while it shows
    let (u, v) = (update.clone(), view.downgrade());
    history::store().connect_changed(move || {
        if let Some(v) = v.upgrade()
            && v.is_mapped()
        {
            u(&v);
        }
    });
    update(view);
}

/// A private window's blank tab: what private windows are.
fn attach_private(overlay: &gtk::Overlay, view: &WebView) {
    let status = adw::StatusPage::builder()
        .icon_name(crate::window::PRIVATE_ICON)
        .title("Private Window")
        .description(
            "Pages you visit in private windows are not kept in your history, and their \
             cookies, site data and cache are deleted when you close the last private window.\n\n\
             Downloads and bookmarks you make are kept. Extensions only run here if you allow it.\n\n\
             Private doesn’t make you invisible: the sites you visit, your network \
             (an employer or school) and your internet provider can still see what you do.",
        )
        .css_classes(["new-tab-page", "private-page"])
        .visible(false)
        .build();
    overlay.add_overlay(&status);
    let update = move |view: &WebView| {
        let uri = view.uri();
        let blank = uri.is_empty() || uri == "about:blank";
        status.set_visible(blank && view.load_error() == 0 && !view.opened_by_page());
    };
    let update = Rc::new(update);
    let u = update.clone();
    view.connect_uri_notify(move |v| u(v));
    let u = update.clone();
    view.connect_load_error_notify(move |v| u(v));
    update(view);
}

fn tile(site: &history::Entry, view: &WebView, open_new_tab: Rc<dyn Fn(&str)>) -> gtk::Widget {
    let host = host(&site.url).unwrap_or_default();
    let shown = host.trim_start_matches("www.").to_string();
    let icon: gtk::Widget = match favicons::get(&site.url) {
        Some(t) => gtk::Image::builder().paintable(&t).pixel_size(24).build().upcast(),
        None => gtk::Label::builder().label(site_letter(&host)).css_classes(["new-tab-letter"]).build().upcast(),
    };
    icon.set_halign(gtk::Align::Center);
    icon.set_valign(gtk::Align::Center);
    let circle = gtk::CenterBox::builder().css_classes(["new-tab-icon"]).halign(gtk::Align::Center).build();
    circle.set_center_widget(Some(&icon));
    let title = if site.title.is_empty() { shown.clone() } else { site.title.clone() };
    let label = gtk::Label::builder()
        .label(&title)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .max_width_chars(12)
        .width_chars(12)
        .css_classes(["caption"])
        .build();
    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
    content.append(&circle);
    content.append(&label);
    let button = gtk::Button::builder()
        .child(&content)
        .tooltip_text(format!("{title}\n{}", site.url))
        .css_classes(["flat", "new-tab-tile"])
        .build();
    let (v, url) = (view.downgrade(), site.url.clone());
    button.connect_clicked(move |_| {
        if let Some(v) = v.upgrade() {
            v.load_uri(&url);
            v.grab_focus();
        }
    });
    let url = site.url.clone();
    crate::ui::on_middle_click(&button, move || open_new_tab(&url));
    let click = gtk::GestureClick::builder().button(gtk::gdk::BUTTON_SECONDARY).build();
    click.connect_pressed(move |g, _, x, y| {
        g.set_state(gtk::EventSequenceState::Claimed);
        if let Some(w) = g.widget() {
            remove_menu(&w, x, y, &host);
        }
    });
    button.add_controller(click);
    button.upcast()
}

fn remove_menu(widget: &gtk::Widget, x: f64, y: f64, host: &str) {
    let actions = gio::SimpleActionGroup::new();
    let remove = gio::SimpleAction::new("remove", None);
    let host = host.to_string();
    remove.connect_activate(move |_, _| hide(&host));
    actions.add_action(&remove);
    let model = gio::Menu::new();
    model.append(Some("Remove"), Some("tile.remove"));
    let popover = gtk::PopoverMenu::from_model(Some(&model));
    popover.insert_action_group("tile", Some(&actions));
    crate::ui::popup_at(&popover, widget.upcast_ref(), x, y);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(url: &str, visits: u32, last: i64) -> history::Entry {
        history::Entry { url: url.into(), title: String::new(), visits, last }
    }

    #[test]
    fn one_tile_per_site_by_visits() {
        let entries = vec![
            e("https://www.youtube.com/watch?v=a", 5, 10),
            e("https://www.youtube.com/watch?v=b", 4, 11),
            e("https://www.youtube.com/", 1, 9),
            e("https://example.com/page", 3, 5),
            e("https://two.example/", 3, 7),
            e("file:///tmp/x.html", 50, 1),
        ];
        let top = top_sites(&entries, &BTreeSet::new(), 8);
        let urls: Vec<_> = top.iter().map(|e| e.url.as_str()).collect();
        // youtube: 10 visits, its front page; then the tie by recency
        assert_eq!(urls, ["https://www.youtube.com/", "https://two.example/", "https://example.com/page"]);
        assert_eq!(site_letter("en.wikipedia.org"), "W");
        assert_eq!(site_letter("localhost"), "L");
        let hidden = BTreeSet::from(["www.youtube.com".to_string()]);
        assert_eq!(top_sites(&entries, &hidden, 1)[0].url, "https://two.example/");
    }
}
