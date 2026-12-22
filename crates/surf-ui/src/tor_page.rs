//! Tor windows' own widgets: the tab strip icon, which shows the Tor
//! connection, and the blank tab, which says what Tor windows are and how
//! connecting goes (pages wait for Tor; see surf_engine's tor.rs).

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use surf_engine::{TorStatus, WebView, connect_tor_status, disconnect_tor_status, tor_status};

/// Adwaita's VPN icons for the Tor connection's states.
fn icon_for(status: &TorStatus) -> &'static str {
    match status {
        TorStatus::Connected => "network-vpn-symbolic",
        TorStatus::Connecting { .. } => "network-vpn-acquiring-symbolic",
        TorStatus::Failed(_) => "network-vpn-no-route-symbolic",
        TorStatus::Stopped => "network-vpn-disconnected-symbolic",
    }
}

fn describe(status: &TorStatus) -> String {
    match status {
        TorStatus::Connected => "Connected to Tor".into(),
        TorStatus::Connecting { percent, .. } => format!("Connecting to Tor… {percent}%"),
        TorStatus::Failed(why) => format!("Not connected to Tor: {why}"),
        TorStatus::Stopped => "Not connected to Tor".into(),
    }
}

/// Calls `f` now and on every Tor status change while `widget` lives.
fn follow(widget: &impl IsA<gtk::Widget>, f: impl Fn(&TorStatus) + 'static) {
    f(&tor_status());
    let id = connect_tor_status(f);
    widget.connect_destroy(move |_| disconnect_tor_status(id));
}

/// The Tor window's mark in the tab strip (as the private icon).
/// The badge at the start of a Tor window's tab strip: Tor's state, and
/// what a Tor window is.
pub fn strip_badge() -> gtk::MenuButton {
    let badge = crate::window::window_badge(icon_for(&tor_status()), "Tor Window", ABOUT);
    let b = badge.downgrade();
    follow(&badge, move |status| {
        if let Some(badge) = b.upgrade() {
            badge.set_icon_name(icon_for(status));
            badge.set_tooltip_text(Some(&format!("Tor Window: {}", describe(status))));
        }
    });
    badge
}

const ABOUT: &str = "Pages in Tor windows go through the Tor network. Sites see the address of a \
     Tor relay instead of yours, and your network and internet provider see that you use Tor, \
     but not which sites you visit. Every site gets its own Tor circuit.\n\n\
     As in private windows, nothing is kept in your history, and cookies and site data are \
     deleted when you close the last Tor window. Extensions don't run here.\n\n\
     A Tor window is not Tor Browser: sites can still tell this browser apart from others. \
     When your safety depends on it, use Tor Browser.";

/// A Tor window's blank tab, also shown while a page waits for Tor.
pub fn attach(overlay: &gtk::Overlay, view: &WebView) {
    let progress = gtk::ProgressBar::builder().width_request(260).halign(gtk::Align::Center).build();
    let state = gtk::Label::builder().wrap(true).justify(gtk::Justification::Center).build();
    let retry = gtk::Button::builder()
        .label("Try Again")
        .halign(gtk::Align::Center)
        .css_classes(["pill", "suggested-action"])
        .visible(false)
        .build();
    retry.connect_clicked(|_| {
        // a failed start leaves pages waiting: they load once it connects
        if let TorStatus::Failed(_) | TorStatus::Stopped = tor_status() {
            surf_engine::retry_tor();
        }
    });
    let child = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
    child.append(&state);
    child.append(&progress);
    child.append(&retry);
    let status = adw::StatusPage::builder()
        .icon_name("network-vpn-symbolic")
        .title("Tor Window")
        .description(ABOUT)
        .child(&child)
        .css_classes(["new-tab-page", "private-page"])
        .visible(false)
        .build();
    overlay.add_overlay(&status);

    let (p, s, r) = (progress.downgrade(), state.downgrade(), retry.downgrade());
    follow(&status, move |tor| {
        let (Some(progress), Some(state), Some(retry)) = (p.upgrade(), s.upgrade(), r.upgrade()) else { return };
        state.set_label(&describe(tor));
        match tor {
            TorStatus::Connecting { percent, summary } => {
                progress.set_fraction(f64::from(*percent) / 100.0);
                progress.set_text(Some(summary));
                progress.set_show_text(!summary.is_empty());
            }
            _ => progress.set_fraction(0.0),
        }
        progress.set_visible(matches!(tor, TorStatus::Connecting { .. }));
        retry.set_visible(matches!(tor, TorStatus::Failed(_)));
        state.set_css_classes(if matches!(tor, TorStatus::Failed(_)) { &["error"] } else { &["dim-label"] });
    });

    let update = move |view: &WebView| {
        let uri = view.uri();
        status.set_visible((uri.is_empty() || uri == "about:blank") && view.load_error() == 0);
    };
    let update = Rc::new(update);
    let u = update.clone();
    view.connect_uri_notify(move |v| u(v));
    let u = update.clone();
    view.connect_load_error_notify(move |v| u(v));
    update(view);
}

thread_local! {
    /// Country names by lowercase ISO 3166 code (from iso-codes).
    static COUNTRIES: std::collections::HashMap<String, String> = load_countries();
}

fn load_countries() -> std::collections::HashMap<String, String> {
    let dirs = gtk::glib::system_data_dirs();
    let text = dirs.iter().find_map(|d| std::fs::read_to_string(d.join("iso-codes/json/iso_3166-1.json")).ok());
    let json: serde_json::Value = text.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    json["3166-1"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let code = c["alpha_2"].as_str()?.to_ascii_lowercase();
            let name = c["common_name"].as_str().or(c["name"].as_str())?;
            Some((code, name.to_owned()))
        })
        .collect()
}

/// "🇩🇪 Germany" for "de" (the flag where the font has it).
fn country(code: Option<&str>) -> String {
    let Some(code) = code else { return "Unknown country".into() };
    let flag: String = code
        .chars()
        .filter_map(|c| char::from_u32(0x1F1E6 + (c.to_ascii_lowercase() as u32).checked_sub('a' as u32)?))
        .collect();
    let name = COUNTRIES.with(|c| c.get(code).cloned()).unwrap_or_else(|| code.to_ascii_uppercase());
    format!("{flag} {name}")
}

/// A step of the route: a dot on a line, a title and a detail.
fn hop(title: &str, detail: Option<&str>, first: bool, last: bool) -> gtk::Widget {
    let row = gtk::Box::builder().spacing(10).build();
    let rail = gtk::Box::builder().orientation(gtk::Orientation::Vertical).width_request(12).build();
    let line = |visible: bool| {
        let l = gtk::Box::builder().width_request(2).halign(gtk::Align::Center).vexpand(true).build();
        l.add_css_class("tor-rail");
        l.set_opacity(if visible { 1.0 } else { 0.0 });
        l
    };
    rail.append(&line(!first));
    let dot = gtk::Box::builder().width_request(10).height_request(10).halign(gtk::Align::Center).build();
    dot.add_css_class("tor-dot");
    rail.append(&dot);
    rail.append(&line(!last));
    row.append(&rail);
    let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).margin_top(4).margin_bottom(4).build();
    text.append(&gtk::Label::builder().label(title).xalign(0.0).build());
    if let Some(detail) = detail {
        text.append(&gtk::Label::builder().label(detail).xalign(0.0).css_classes(["dim-label", "caption"]).build());
    }
    row.append(&text);
    row.upcast()
}

fn style() {
    thread_local!(static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    if !DONE.replace(true) {
        crate::ui::style(
            ".tor-rail { background-color: alpha(@accent_bg_color, 0.6); }
             .tor-dot { border-radius: 5px; background-color: @accent_bg_color; }",
        );
    }
}

/// The page's host, for http(s) pages (what the circuit view is for).
pub fn page_host(view: &WebView) -> Option<String> {
    let uri = glib::Uri::parse(&view.uri(), glib::UriFlags::NONE).ok()?;
    matches!(uri.scheme().as_str(), "http" | "https").then_some(())?;
    uri.host().map(|h| h.to_string()).filter(|h| !h.is_empty())
}

/// Tor Browser's circuit view: the relays the page's site goes through,
/// and a new circuit for it.
pub fn show_circuit(anchor: &impl IsA<gtk::Widget>, view: &WebView, new_circuit: Rc<dyn Fn()>) {
    style();
    let Some(host) = page_host(view) else { return };
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .width_request(300)
        .build();
    content.append(&gtk::Label::builder().label("Tor Circuit").css_classes(["title-4"]).xalign(0.0).build());
    content.append(
        &gtk::Label::builder()
            .label(&host)
            .css_classes(["dim-label"])
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build(),
    );
    let route = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
    route.append(
        &gtk::Spinner::builder().spinning(true).halign(gtk::Align::Center).margin_top(12).margin_bottom(12).build(),
    );
    content.append(&route);
    let button = gtk::Button::builder()
        .label("New Circuit for This Site")
        .tooltip_text("Ctrl+Shift+L")
        .halign(gtk::Align::Start)
        .build();
    content.append(&button);
    let popover = gtk::Popover::builder().child(&content).position(gtk::PositionType::Bottom).build();
    let p = popover.downgrade();
    button.connect_clicked(move |_| {
        if let Some(p) = p.upgrade() {
            p.popdown();
        }
        new_circuit();
    });

    let (r, shown) = (route.downgrade(), host.clone());
    surf_engine::tor_site_circuit(&host, move |circuit| {
        let Some(route) = r.upgrade() else { return };
        while let Some(child) = route.first_child() {
            route.remove(&child);
        }
        let Some(circuit) = circuit else {
            route.append(
                &gtk::Label::builder()
                    .label("This site has no open circuit now. It gets one when the page loads something: reload it.")
                    .wrap(true)
                    .max_width_chars(36)
                    .xalign(0.0)
                    .build(),
            );
            return;
        };
        route.append(&hop("This browser", None, true, false));
        let n = circuit.relays.len();
        for (i, relay) in circuit.relays.iter().enumerate() {
            let role = match (i, circuit.onion) {
                (0, _) => "Guard",
                (i, false) if i + 1 == n => "Exit",
                (i, true) if i + 1 == n => "Rendezvous",
                _ => "Relay",
            };
            let detail = match &relay.address {
                Some(ip) => format!("{role} · {ip}"),
                None => role.to_owned(),
            };
            route.append(&hop(&country(relay.country.as_deref()), Some(&detail), false, false));
        }
        if circuit.onion {
            route.append(&hop("Onion site relays", Some("Hidden: the site’s side of the route"), false, false));
        }
        route.append(&hop(&shown, None, false, true));
        if circuit.other_legs > 0 {
            route.append(
                &gtk::Label::builder()
                    .label("Tor also sends this site’s traffic over a second route to the same exit, to keep it fast.")
                    .wrap(true)
                    .max_width_chars(36)
                    .xalign(0.0)
                    .css_classes(["dim-label", "caption"])
                    .margin_top(6)
                    .build(),
            );
        }
    });

    popover.set_parent(anchor);
    popover.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    popover.popup();
}
