//! The page shown when a page cannot be loaded, in place of Chromium's: an
//! AdwStatusPage over the tab, saying what went wrong in plain words, with
//! Try Again (and a search, when the site does not exist).

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use surf_engine::WebView;

struct Explained {
    icon: &'static str,
    title: &'static str,
    body: String,
    /// Offer a web search for the address.
    search: bool,
}

/// Chromium's net error `code` (net_error_list.h) for `host`, in words.
fn explain(code: i32, host: &str) -> Explained {
    let host = if host.is_empty() { "The site".to_string() } else { host.to_string() };
    let e = |icon, title, body: String, search| Explained { icon, title, body, search };
    match code {
        surf_engine::HTTPS_UNAVAILABLE => e(
            "channel-insecure-symbolic",
            "Secure Connection Not Available",
            format!(
                "{host} does not support a secure connection (HTTPS). If you continue, others on the network \
                 can see and change what you send and receive on this site."
            ),
            false,
        ),
        surf_engine::DANGEROUS_PHISHING => e(
            "dialog-warning-symbolic",
            "Deceptive Site Ahead",
            format!(
                "{host} is on a list of sites that pose as others to steal passwords, card numbers or other \
                 personal information. Don’t enter anything there."
            ),
            false,
        ),
        surf_engine::DANGEROUS_MALWARE => e(
            "dialog-warning-symbolic",
            "Dangerous Site Ahead",
            format!(
                "{host} is on a list of sites that spread harmful software, which can steal your information or \
                 damage your files. Don’t download anything from it."
            ),
            false,
        ),
        surf_engine::PAGE_CRASHED => e(
            "computer-fail-symbolic",
            "This Page Crashed",
            "Something went wrong while showing this page. Your other tabs are not affected. Reload it to continue."
                .into(),
            false,
        ),
        surf_engine::PAGE_OUT_OF_MEMORY => e(
            "computer-fail-symbolic",
            "This Page Ran Out of Memory",
            "The computer had too little free memory for this page. Close other tabs or apps, then reload it.".into(),
            false,
        ),
        -106 => {
            e("network-offline-symbolic", "You’re Offline", "Connect to the internet, then try again.".into(), false)
        }
        -105 | -137 => e(
            "edit-find-symbolic",
            "Site Not Found",
            format!("No site called {host} could be found. Check the address for typos, or search for it."),
            true,
        ),
        -102 => e("network-error-symbolic", "Connection Refused", format!("{host} refused the connection."), false),
        -7 | -118 => e(
            "network-error-symbolic",
            "Connection Timed Out",
            format!("{host} took too long to respond. It may be busy or down."),
            false,
        ),
        -100 | -101 | -324 => e(
            "network-error-symbolic",
            "Connection Interrupted",
            format!("The connection to {host} was interrupted while the page was loading."),
            false,
        ),
        -109 | -21 => e(
            "network-no-route-symbolic",
            "Can’t Reach the Site",
            format!("{host} can’t be reached from this network."),
            false,
        ),
        -130..=-110 if code != -118 => e(
            "channel-insecure-symbolic",
            "Secure Connection Failed",
            format!("A secure connection to {host} could not be made."),
            false,
        ),
        -299..=-200 => e(
            "channel-insecure-symbolic",
            "Connection Not Secure",
            format!(
                "{host}’s security certificate is not valid, so the page was not opened. \
                 Someone may be trying to read or change what you send."
            ),
            false,
        ),
        -6 => e("computer-fail-symbolic", "File Not Found", "The file does not exist or was moved.".into(), false),
        -20 => e(
            "dialog-warning-symbolic",
            "Page Blocked",
            "The browser or an extension blocked this page. Websites can’t open some pages, such as files on your \
             computer or extension pages."
                .into(),
            false,
        ),
        -379 => e(
            "dialog-warning-symbolic",
            "Page Not Working",
            format!("{host} answered with an error instead of the page. It may be broken or moved."),
            false,
        ),
        _ => e(
            "dialog-warning-symbolic",
            "Page Unavailable",
            format!("{host} could not be loaded. Try again in a moment."),
            false,
        ),
    }
}

/// Why a certificate (net error -200 to -299) was refused, for Advanced.
fn certificate_problem(code: i32, host: &str) -> String {
    match code {
        -200 => format!("The certificate is not for {host}: it was made for a different site name."),
        -201 => "The certificate has expired or is not valid yet. Check that your computer’s clock is right.".into(),
        -202 => "The certificate was not issued by an authority this computer trusts (it may be self-signed).".into(),
        -203 | -213 => "The certificate is malformed or has an unsupported name.".into(),
        -206 => "The certificate has been revoked by its issuer.".into(),
        -207 | -208 => "The certificate is invalid or uses a weak signature.".into(),
        -210 => "The certificate is not trusted under this site’s security policy.".into(),
        _ => "The certificate could not be verified.".into(),
    }
}

/// Puts `view` in an overlay that shows the error page whenever the view's
/// page fails to load. `search` searches the web for words.
/// A dangerous site's warning is red, as in other browsers.
const CSS: &str = "
.dangerous-site { background-color: @error_bg_color; color: @error_fg_color; }
.dangerous-site button.flat { color: @error_fg_color; }
";

pub fn wrap(view: &WebView, search: Rc<dyn Fn(&str)>) -> gtk::Overlay {
    static STYLED: std::sync::Once = std::sync::Once::new();
    STYLED.call_once(|| crate::ui::style(CSS));
    let overlay = gtk::Overlay::builder().child(view).build();
    let status = adw::StatusPage::builder().visible(false).css_classes(["view"]).build();
    overlay.add_overlay(&status);
    let show = move |view: &WebView| {
        let code = view.load_error();
        if code == 0 {
            status.set_visible(false);
            return;
        }
        let uri = view.load_error_uri();
        let host = glib::Uri::parse(&uri, glib::UriFlags::NONE)
            .ok()
            .and_then(|u| u.host())
            .map(|h| h.to_string())
            .unwrap_or_default();
        let e = explain(code, &host);
        status.set_icon_name(Some(e.icon));
        status.set_title(e.title);
        status.set_description(Some(&glib::markup_escape_text(&e.body)));

        let buttons = gtk::Box::builder().spacing(12).halign(gtk::Align::Center).build();
        let dangerous = code == surf_engine::DANGEROUS_MALWARE || code == surf_engine::DANGEROUS_PHISHING;
        status.set_css_classes(if dangerous { &["view", "dangerous-site"] } else { &["view"] });
        if code == surf_engine::HTTPS_UNAVAILABLE || dangerous {
            // back where you came from is the safe choice
            let label = if view.can_go_back() { "Go Back" } else { "Close Page" };
            let back = gtk::Button::builder().label(label).css_classes(["pill", "suggested-action"]).build();
            let v = view.downgrade();
            back.connect_clicked(move |_| {
                if let Some(v) = v.upgrade() {
                    if v.can_go_back() {
                        v.go_back();
                    } else {
                        v.load_uri("about:blank");
                    }
                }
            });
            buttons.append(&back);
            let go = gtk::Button::builder()
                .label(if dangerous { "Visit This Unsafe Site" } else { "Continue to HTTP Site" })
                .css_classes(if dangerous { ["flat"] } else { ["pill"] })
                .build();
            let v = view.downgrade();
            go.connect_clicked(move |_| {
                if let Some(v) = v.upgrade() {
                    if dangerous {
                        v.continue_to_dangerous_site();
                    } else {
                        v.continue_over_http();
                    }
                }
            });
            buttons.append(&go);
        } else if code == surf_engine::PAGE_CRASHED || code == surf_engine::PAGE_OUT_OF_MEMORY {
            let reload = gtk::Button::builder().label("Reload").css_classes(["pill", "suggested-action"]).build();
            let v = view.downgrade();
            reload.connect_clicked(move |_| {
                if let Some(v) = v.upgrade() {
                    v.reload();
                    v.grab_focus();
                }
            });
            buttons.append(&reload);
        } else {
            let again = gtk::Button::builder().label("Try Again").css_classes(["pill", "suggested-action"]).build();
            let (v, u) = (view.downgrade(), uri.clone());
            again.connect_clicked(move |_| {
                if let Some(v) = v.upgrade() {
                    v.load_uri(&u);
                }
            });
            buttons.append(&again);
        }
        if e.search && !host.is_empty() {
            let find = gtk::Button::builder().label("Search the Web").css_classes(["pill"]).build();
            let (search, words) = (search.clone(), host.trim_start_matches("www.").to_string());
            find.connect_clicked(move |_| search(&words));
            buttons.append(&find);
        }
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).build();
        content.append(&buttons);
        if (-299..=-200).contains(&code) && !host.is_empty() {
            content.append(&advanced(view, code, &host));
        }
        let detail = view.load_error_text();
        if !detail.is_empty() {
            content.append(
                &gtk::Label::builder().label(&detail).css_classes(["dim-label", "caption"]).selectable(true).build(),
            );
        }
        status.set_child(Some(&adw::Clamp::builder().maximum_size(560).child(&content).build()));
        status.set_visible(true);
    };
    view.connect_load_error_notify(show);
    overlay
}

/// The way past a certificate error, as in other browsers: behind Advanced,
/// with what is wrong, and a plain warning on the button.
fn advanced(view: &WebView, code: i32, host: &str) -> gtk::Widget {
    let inner = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).margin_top(6).build();
    inner.append(
        &gtk::Label::builder()
            .label(format!(
                "{} Continue only if you know why, for example a device on your own network.",
                certificate_problem(code, host)
            ))
            .wrap(true)
            .max_width_chars(60)
            .width_chars(40)
            .halign(gtk::Align::Center)
            .justify(gtk::Justification::Center)
            .build(),
    );
    let go = gtk::Button::builder()
        .label(format!("Continue to {host} (Unsafe)"))
        .css_classes(["pill", "destructive-action"])
        .halign(gtk::Align::Center)
        .build();
    let v = view.downgrade();
    go.connect_clicked(move |_| {
        if let Some(v) = v.upgrade() {
            v.continue_despite_certificate_error();
        }
    });
    inner.append(&go);
    let revealer =
        gtk::Revealer::builder().child(&inner).transition_type(gtk::RevealerTransitionType::SlideDown).build();
    let toggle = gtk::Button::builder().label("Advanced").css_classes(["flat"]).halign(gtk::Align::Center).build();
    let r = revealer.clone();
    toggle.connect_clicked(move |b| {
        r.set_reveal_child(!r.reveals_child());
        b.set_label(if r.reveals_child() { "Hide Advanced" } else { "Advanced" });
    });
    let outer = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
    outer.append(&toggle);
    outer.append(&revealer);
    outer.upcast()
}

#[cfg(test)]
mod tests {
    #[test]
    fn explains_errors() {
        // every code: a title and a text, with the site's name or not
        for code in (-900..0).chain([
            surf_engine::DANGEROUS_PHISHING,
            surf_engine::DANGEROUS_MALWARE,
            surf_engine::PAGE_OUT_OF_MEMORY,
        ]) {
            let e = super::explain(code, "");
            assert!(!e.title.is_empty() && !e.body.is_empty() && !e.icon.is_empty(), "{code}");
        }
        assert_eq!(super::explain(-105, "nope.example").title, "Site Not Found");
        assert!(super::explain(-105, "nope.example").search);
        assert_eq!(super::explain(-106, "").title, "You’re Offline");
        assert_eq!(super::explain(-202, "a.example").title, "Connection Not Secure");
        assert_eq!(super::explain(-118, "a.example").title, "Connection Timed Out");
        assert_eq!(super::explain(surf_engine::PAGE_CRASHED, "a.example").title, "This Page Crashed");
        assert_eq!(super::explain(-999, "a.example").title, "Page Unavailable");
        assert_eq!(
            super::explain(surf_engine::HTTPS_UNAVAILABLE, "a.example").title,
            "Secure Connection Not Available"
        );
        assert!(super::certificate_problem(-200, "a.example").contains("a.example"));
    }

    #[test]
    fn certificates() {
        let problems: Vec<String> = [-200, -201, -202, -203, -206, -207, -210, -299]
            .iter()
            .map(|c| super::certificate_problem(*c, "x"))
            .collect();
        for (i, p) in problems.iter().enumerate() {
            assert!(!p.is_empty() && !problems[..i].contains(p), "{p}");
        }
    }
}
