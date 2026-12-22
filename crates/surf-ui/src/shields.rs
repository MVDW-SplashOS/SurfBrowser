//! Site Settings, the button at the end of the address bar: for the page's
//! site, the tweaks (content blocking, cookie banner blocking and the
//! paywall bypass on or off; the page loads again after a change), what the
//! site was allowed or refused (permissions, each switchable, or all
//! forgotten), clearing its cookies and data, and "Report a Broken Site".
//!
//! Sites with something off are kept in the database (table
//! `site_shields`); a change made in a private or Tor window holds until the
//! browser closes and is not written down.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use surf_engine::{SiteShields, WebView};

use crate::db;
use crate::prefs::Prefs;

/// Where reports go: a new issue the user reads and sends.
const ISSUES: &str = "https://github.com/MVDW-SplashOS/SurfBrowser/issues/new";

thread_local! {
    static SITES: RefCell<HashMap<String, SiteShields>> = RefCell::new(HashMap::new());
}

/// Reads the sites with something off and gives them to the engine. Call
/// once at start.
pub fn load() {
    let conn = db::shared();
    let read = || -> rusqlite::Result<Vec<(String, SiteShields)>> {
        let mut st = conn.prepare("SELECT site, ads, cookie_banners, paywalls FROM site_shields")?;
        st.query_map([], |r| {
            Ok((r.get(0)?, SiteShields { ads: r.get(1)?, cookie_banners: r.get(2)?, paywalls: r.get(3)? }))
        })?
        .collect()
    };
    let sites = db::check("read the site shields", read()).unwrap_or_default();
    SITES.with_borrow_mut(|s| *s = sites.into_iter().collect());
    push();
}

fn push() {
    let list = SITES.with_borrow(|s| s.iter().map(|(k, v)| (k.clone(), *v)).collect());
    surf_engine::set_site_shields(list);
}

/// Sets a site's shields; `keep`: write them down (not in private windows).
fn set(site: &str, shields: SiteShields, keep: bool) {
    SITES.with_borrow_mut(|s| {
        if shields == SiteShields::default() {
            s.remove(site);
        } else {
            s.insert(site.to_string(), shields);
        }
    });
    push();
    if keep {
        let conn = db::shared();
        let r = if shields == SiteShields::default() {
            conn.execute("DELETE FROM site_shields WHERE site = ?1", [site])
        } else {
            conn.execute(
                "INSERT INTO site_shields (site, ads, cookie_banners, paywalls) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (site) DO UPDATE SET ads = ?2, cookie_banners = ?3, paywalls = ?4",
                rusqlite::params![site, shields.ads, shields.cookie_banners, shields.paywalls],
            )
        };
        db::check("save the site shields", r);
    }
}

/// The button's icon and tooltip for a page.
pub fn icon(url: &str) -> (&'static str, &'static str) {
    if surf_engine::site_of(url).is_none() || surf_engine::site_shields(url) == SiteShields::default() {
        ("preferences-system-symbolic", "Site Settings")
    } else {
        ("preferences-system-symbolic", "Site Settings — some tweaks are off for this site")
    }
}

/// Makes `button` the shield: `view` gives the current page, `open` opens
/// an address in a new tab, `keep`: write changes down (not in private
/// windows).
pub fn attach(
    button: &gtk::MenuButton,
    prefs: &Prefs,
    keep: bool,
    view: impl Fn() -> Option<WebView> + 'static,
    open: impl Fn(&str) + 'static,
) {
    let prefs = prefs.clone();
    let open: Rc<dyn Fn(&str)> = Rc::new(open);
    button.set_create_popup_func(move |button| {
        let Some(view) = view() else { return };
        button.set_popover(Some(&popover(button, &prefs, keep, &view, open.clone())));
    });
}

fn popover(
    button: &gtk::MenuButton,
    prefs: &Prefs,
    keep: bool,
    view: &WebView,
    open: Rc<dyn Fn(&str)>,
) -> gtk::Popover {
    let url = view.uri();
    let site = surf_engine::site_of(&url);
    // compact: the site and Report, the tweaks, the permissions, one footer line
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .width_request(280)
        .build();
    let popover = gtk::Popover::builder().child(&content).build();
    let Some(site) = site else {
        content.append(
            &gtk::Label::builder()
                .label("Site settings work on web pages")
                .margin_top(6)
                .margin_bottom(6)
                .css_classes(["dim-label"])
                .build(),
        );
        return popover;
    };
    let shields = surf_engine::site_shields(&url);

    let header = gtk::Box::builder().spacing(6).margin_start(6).build();
    header.append(
        &gtk::Label::builder()
            .label(&site)
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["heading"])
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build(),
    );
    let report = gtk::Button::builder()
        .icon_name("dialog-warning-symbolic")
        .tooltip_text("Report a Broken Site…")
        .valign(gtk::Align::Center)
        .css_classes(["flat", "circular"])
        .build();
    header.append(&report);
    content.append(&header);

    let section = |title: &str| {
        content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        content.append(
            &gtk::Label::builder()
                .label(title)
                .xalign(0.0)
                .margin_start(6)
                .css_classes(["caption-heading", "dim-label"])
                .build(),
        );
    };
    // a line: icon, words, switch (the words toggle it too)
    let line = |icon: Option<&str>, name: &str, active: bool, sensitive: bool| {
        let row = gtk::Box::builder().spacing(10).margin_start(6).margin_end(6).build();
        if let Some(icon) = icon {
            row.append(&gtk::Image::from_icon_name(icon));
        }
        let label = gtk::Label::builder().label(name).xalign(0.0).hexpand(true).build();
        let switch = gtk::Switch::builder().active(active).sensitive(sensitive).valign(gtk::Align::Center).build();
        row.append(&label);
        row.append(&switch);
        let click = gtk::GestureClick::new();
        let s = switch.downgrade();
        click.connect_released(move |_, _, _, _| {
            if let Some(s) = s.upgrade()
                && s.is_sensitive()
            {
                s.set_active(!s.is_active());
            }
        });
        label.add_controller(click);
        content.append(&row);
        (row, label, switch)
    };

    section("Tweaks");
    type Field = fn(&mut SiteShields) -> &mut bool;
    let rows: [(&str, bool, Field); 3] = [
        ("Block ads and trackers", prefs.block_ads(), |s| &mut s.ads),
        ("Hide cookie banners", prefs.block_cookie_banners(), |s| &mut s.cookie_banners),
        ("Bypass paywalls", prefs.bypass_paywalls(), |s| &mut s.paywalls),
    ];
    for (name, globally, field) in rows {
        let mut current = shields;
        let (row, label, switch) = line(None, name, globally && *field(&mut current), globally);
        if !globally {
            row.set_tooltip_text(Some("Off in Settings"));
            label.add_css_class("dim-label");
        }
        let (site, view, keep) = (site.clone(), view.clone(), keep);
        switch.connect_active_notify(move |switch| {
            let mut s = surf_engine::site_shields(&view.uri());
            *field(&mut s) = switch.is_active();
            set(&site, s, keep);
            view.reload();
        });
    }

    let answers = crate::prompts::site_answers(view);
    let origin = crate::site_info::origin_of(&url);
    let apps = crate::prompts::apps_of(view.is_private(), &origin);
    section("Permissions");
    if answers.is_empty() && apps.is_empty() {
        content.append(
            &gtk::Label::builder()
                .label("The site has not asked for any")
                .xalign(0.0)
                .margin_start(6)
                .css_classes(["dim-label"])
                .build(),
        );
    }
    for (p, allowed) in answers.iter().copied() {
        let (icon, text) = crate::prompts::describe(p);
        let (_, _, switch) = line(Some(icon), text, allowed, true);
        let view = view.clone();
        switch.connect_active_notify(move |switch| crate::prompts::set_answer(&view, p, switch.is_active()));
    }
    for (scheme, allowed) in &apps {
        let name = crate::app_links::name_of(scheme);
        let (row, _, switch) = line(Some("send-to-symbolic"), &format!("Open {name} without asking"), *allowed, true);
        row.set_tooltip_text(Some(&format!("“{scheme}” links")));
        let (view, origin, scheme) = (view.clone(), origin.clone(), scheme.clone());
        switch.connect_active_notify(move |switch| {
            crate::prompts::allow_app(&view, &origin, &scheme, switch.is_active());
        });
    }

    content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    if surf_engine::can_clear_data() && crate::clear_data::site_of(&url).is_some() {
        let clear = gtk::Button::builder()
            .label("Clear Cookies and Site Data…")
            .halign(gtk::Align::Start)
            .css_classes(["flat"])
            .build();
        let (v, weak) = (view.clone(), button.downgrade());
        clear.connect_clicked(move |_| {
            if let Some(button) = weak.upgrade() {
                button.popdown();
            }
            crate::clear_data::ask_site(&v);
        });
        content.append(&clear);
    }
    let footer = gtk::Box::builder().spacing(6).build();
    let reset = gtk::Button::builder()
        .label("Reset Permissions")
        .sensitive(!(answers.is_empty() && apps.is_empty()))
        .hexpand(true)
        .halign(gtk::Align::Start)
        .css_classes(["flat"])
        .build();
    let settings = gtk::Button::builder().label("Settings").css_classes(["flat"]).action_name("win.settings").build();
    footer.append(&reset);
    footer.append(&settings);
    content.append(&footer);

    let (v, weak) = (view.clone(), button.downgrade());
    reset.connect_clicked(move |_| {
        crate::prompts::reset_answers(&v);
        if let Some(button) = weak.upgrade() {
            button.popdown();
        }
    });
    let (view, weak) = (view.clone(), button.downgrade());
    report.connect_clicked(move |_| {
        if let Some(button) = weak.upgrade() {
            button.popdown();
            report_dialog(&button, &view, open.clone());
        }
    });
    popover
}

/// What a report says: the site (or the whole address), the shields, the
/// browser and the user's words.
fn report_url(address: &str, shields: SiteShields, what: &str) -> String {
    let on = |b: bool| if b { "on" } else { "off" };
    let body = format!(
        "**Site:** {address}\n\n**What is broken:**\n{what}\n\n**Tweaks:** ads and trackers {}, cookie banners {}, paywalls {}\n\n**Browser:** SurfBrowser {} on {}\n",
        on(shields.ads),
        on(shields.cookie_banners),
        on(shields.paywalls),
        env!("CARGO_PKG_VERSION"),
        if crate::on_splashos() { "SplashOS" } else { "another Linux" },
    );
    let enc = |s: &str| glib::Uri::escape_string(s, None, false).to_string();
    let site = surf_engine::site_of(address).unwrap_or_else(|| address.to_string());
    format!("{ISSUES}?labels=broken%20site&title={}&body={}", enc(&format!("Broken site: {site}")), enc(&body))
}

fn report_dialog(parent: &impl IsA<gtk::Widget>, view: &WebView, open: Rc<dyn Fn(&str)>) {
    let url = view.uri();
    let site = surf_engine::site_of(&url).unwrap_or_default();
    let shields = surf_engine::site_shields(&url);
    let dialog = adw::AlertDialog::builder()
        .heading("Report a Broken Site")
        .body(format!(
            "The report opens as a new issue on SurfBrowser's GitHub page, where you can read it and send it. \
             Nothing is sent before that. It names {site}, your tweaks for it and the browser's version."
        ))
        .build();
    let fields = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let what = adw::EntryRow::builder().title("What doesn't work?").build();
    let full = adw::SwitchRow::builder().title("Include the Whole Address").subtitle(&url).build();
    list.append(&what);
    list.append(&full);
    fields.append(&list);
    dialog.set_extra_child(Some(&fields));
    dialog.add_responses(&[("cancel", "Cancel"), ("report", "Open Report")]);
    dialog.set_response_appearance("report", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("report"));
    dialog.connect_response(None, move |_, response| {
        if response != "report" {
            return;
        }
        let address = if full.is_active() { url.clone() } else { site.clone() };
        open(&report_url(&address, shields, &what.text()));
    });
    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    #[test]
    fn report() {
        let u = super::report_url("example.com", Default::default(), "the video won't play");
        assert!(u.starts_with(super::ISSUES));
        assert!(u.contains("title=Broken%20site%3A%20example.com"));
        assert!(u.contains("the%20video%20won't%20play") || u.contains("the%20video%20won%27t%20play"));
    }
}
