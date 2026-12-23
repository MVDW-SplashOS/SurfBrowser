//! Clear Browsing Data: the history, what sites stored, the cache and the
//! list of downloads, of the last hour up to all of it; and the data of one
//! site, from Site Settings (shields.rs).

use adw::prelude::*;
use gtk::glib;
use surf_engine::{ClearData, WebView};

use crate::{download_list, history, session};

const HOUR: i64 = 3600;
const DAY: i64 = 24 * HOUR;

const RANGES: [(&str, i64); 5] = [
    ("Last Hour", HOUR),
    ("Last 24 Hours", DAY),
    ("Last 7 Days", 7 * DAY),
    ("Last 4 Weeks", 28 * DAY),
    ("All Time", 0),
];

fn since(range: u32) -> i64 {
    match RANGES.get(range as usize) {
        Some((_, 0)) | None => 0,
        Some((_, seconds)) => glib::DateTime::now_utc().map_or(0, |t| t.to_unix()) - seconds,
    }
}

/// The history with the closed tabs, of since `since`.
pub(crate) fn clear_history(since: i64) {
    history::store().clear_since(since);
    session::forget(since);
}

pub fn show(parent: &impl IsA<gtk::Widget>) {
    let titles = RANGES.map(|(t, _)| t);
    let range = adw::ComboRow::builder().title("Time Range").model(&gtk::StringList::new(&titles)).build();
    let when = adw::PreferencesGroup::new();
    when.add(&range);
    let row =
        |title: &str, subtitle: &str| adw::SwitchRow::builder().title(title).subtitle(subtitle).active(true).build();
    let pages = row("Browsing History", "Visited pages, and the closed tabs that can be reopened");
    let cookies = row("Cookies and Site Data", "Signs you out of most sites");
    let cache = row("Cached Images and Files", "Some sites load slower the next time");
    let downloads = row("List of Downloads", "The downloaded files stay");
    downloads.set_active(false);
    let what = adw::PreferencesGroup::new();
    what.add(&pages);
    if surf_engine::can_clear_data() {
        what.add(&cookies);
        what.add(&cache);
    } else {
        cookies.set_active(false);
        cache.set_active(false);
    }
    if !crate::on_splashos() {
        what.add(&downloads);
    }
    let note = adw::PreferencesGroup::builder()
        .description("Bookmarks, saved passwords and settings stay. Open pages stay open.")
        .build();
    let page = adw::PreferencesPage::new();
    for group in [&when, &what, &note] {
        page.add(group);
    }
    let cancel = gtk::Button::with_mnemonic("_Cancel");
    let clear = gtk::Button::builder().label("Clear").css_classes(["destructive-action"]).build();
    let spinner = adw::Spinner::builder().visible(false).build();
    let header = adw::HeaderBar::builder().show_end_title_buttons(false).show_start_title_buttons(false).build();
    header.pack_start(&cancel);
    header.pack_end(&clear);
    header.pack_end(&spinner);
    let view = adw::ToolbarView::builder().content(&page).build();
    view.add_top_bar(&header);
    let dialog = adw::Dialog::builder()
        .title("Clear Browsing Data")
        .content_width(460)
        .content_height(520)
        .child(&view)
        .default_widget(&clear)
        .build();
    let d = dialog.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(d) = d.upgrade() {
            d.close();
        }
    });
    let rows = [&pages, &cookies, &cache, &downloads].map(Clone::clone);
    for r in &rows {
        let (all, clear) = (rows.clone(), clear.downgrade());
        r.connect_active_notify(move |_| {
            if let Some(clear) = clear.upgrade() {
                clear.set_sensitive(all.iter().any(|r| r.is_active()));
            }
        });
    }
    let d = dialog.downgrade();
    clear.connect_clicked(move |clear| {
        let since = since(range.selected());
        log::info!("clearing data since {since}");
        if pages.is_active() {
            clear_history(since);
        }
        if downloads.is_active() {
            download_list::store().clear_since(since);
        }
        let what = ClearData { since, cookies: cookies.is_active(), cache: cache.is_active(), site: None };
        let d = d.clone();
        let close = move |complete| {
            let Some(d) = d.upgrade() else { return };
            let parent = d.parent();
            d.force_close();
            if let (false, Some(parent)) = (complete, parent) {
                failed(&parent);
            }
        };
        if !what.cookies && !what.cache {
            return close(true);
        }
        clear.set_sensitive(false);
        spinner.set_visible(true);
        surf_engine::clear_data(None, &what, close);
    });
    dialog.present(Some(parent));
}

fn failed(parent: &impl IsA<gtk::Widget>) {
    let alert = adw::AlertDialog::new(
        Some("Not Everything Was Cleared"),
        Some("Some data of sites could not be removed. Try again, or restart Surf first."),
    );
    alert.add_response("close", "Close");
    alert.present(Some(parent));
}

/// What a page's data is kept under: `example.co.uk`, or the host when it
/// is no name on the internet.
pub(crate) fn site_of(uri: &str) -> Option<String> {
    let uri = glib::Uri::parse(uri, glib::UriFlags::NONE).ok()?;
    if !matches!(uri.scheme().as_str(), "http" | "https") {
        return None;
    }
    let host = uri.host()?.to_lowercase();
    if host.parse::<std::net::IpAddr>().is_ok() || !host.contains('.') {
        return Some(host);
    }
    Some(psl::domain_str(&host).map(String::from).unwrap_or(host))
}

/// Asks, then clears everything the site of `view` stored and reloads it.
pub(crate) fn ask_site(view: &WebView) {
    let Some(site) = site_of(&view.uri()) else { return };
    let alert = adw::AlertDialog::new(
        Some(&format!("Clear the Data of {site}?")),
        Some(
            "Its cookies and everything else it stored here, on all its addresses, are deleted. You are signed out there.",
        ),
    );
    alert.set_body_use_markup(false);
    alert.add_responses(&[("cancel", "Cancel"), ("clear", "Clear")]);
    alert.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
    alert.set_default_response(Some("cancel"));
    alert.set_close_response("cancel");
    let weak = view.downgrade();
    alert.connect_response(Some("clear"), move |_, _| {
        let Some(view) = weak.upgrade() else { return };
        let what = ClearData { since: 0, cookies: true, cache: true, site: Some(site.clone()) };
        let weak = view.downgrade();
        surf_engine::clear_data(Some(&view), &what, move |complete| {
            let Some(view) = weak.upgrade() else { return };
            if complete {
                view.reload();
            } else {
                failed(&view);
            }
        });
    });
    alert.present(Some(view));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites() {
        assert_eq!(site_of("https://www.example.co.uk/a").as_deref(), Some("example.co.uk"));
        assert_eq!(site_of("http://localhost:8080/").as_deref(), Some("localhost"));
        assert_eq!(site_of("http://192.168.1.1/").as_deref(), Some("192.168.1.1"));
        assert_eq!(site_of("http://nas.lan/").as_deref(), Some("nas.lan"));
        assert_eq!(site_of("about:blank"), None);
    }

    #[test]
    fn ranges() {
        assert_eq!(since(4), 0);
        assert!(since(0) > since(1));
    }

    #[gtk::test]
    fn some_of_it_stays() {
        adw::init().unwrap();
        let label = gtk::Label::new(None);
        let window = adw::Window::builder().content(&label).build();
        window.present();
        super::failed(&label);
        assert!(window.visible_dialog().is_some_and(|d| d.is::<adw::AlertDialog>()));
        window.destroy();
    }
}
