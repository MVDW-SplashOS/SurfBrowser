//! The padlock at the start of the address bar: how the page was loaded,
//! and, for HTTPS, who the certificate is for and who vouches for it, with
//! the full certificate a click further.

use adw::prelude::*;
use gtk::{gdk, glib};
use surf_engine::{Certificate, Security, WebView};

/// The address bar icon, its tooltip, and whether it warns.
pub fn icon(security: Security) -> Option<(&'static str, &'static str, bool)> {
    match security {
        Security::None => None,
        Security::Secure => Some(("channel-secure-symbolic", "Connection Is Secure", false)),
        Security::Insecure => Some(("channel-insecure-symbolic", "Connection Is Not Secure", true)),
        Security::Broken => Some(("channel-insecure-symbolic", "Certificate Not Valid", true)),
    }
}

/// Shows the site information popover at `rect` of `entry`.
pub fn show(entry: &gtk::Entry, rect: gdk::Rectangle, view: &WebView) {
    let host = glib::Uri::parse(&view.uri(), glib::UriFlags::NONE)
        .ok()
        .and_then(|u| u.host())
        .map(|h| h.to_string())
        .unwrap_or_default();
    let (title, body) = match view.security() {
        Security::Secure => (
            "Connection Is Secure",
            "What you send and receive on this site is encrypted, and its certificate is valid.".to_string(),
        ),
        Security::Insecure => (
            "Connection Is Not Secure",
            "This site does not use HTTPS. Don’t enter passwords or card details: others on the network can see them."
                .to_string(),
        ),
        Security::Broken => (
            "Certificate Not Valid",
            "This site’s certificate is not valid. The connection is encrypted, but you can’t be sure who you are talking to."
                .to_string(),
        ),
        Security::None => return,
    };
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .width_request(300)
        .build();
    let heading = gtk::Box::builder().spacing(8).build();
    if let Some((icon, _, warn)) = icon(view.security()) {
        let image = gtk::Image::from_icon_name(icon);
        if warn {
            image.add_css_class("error");
        }
        heading.append(&image);
    }
    heading.append(
        &gtk::Label::builder()
            .label(&host)
            .css_classes(["heading"])
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build(),
    );
    content.append(&heading);
    content.append(&gtk::Label::builder().label(title).css_classes(["title-4"]).xalign(0.0).build());
    content.append(&gtk::Label::builder().label(&body).wrap(true).max_width_chars(40).xalign(0.0).build());

    let popover =
        gtk::Popover::builder().child(&content).pointing_to(&rect).position(gtk::PositionType::Bottom).build();
    if let Some(cert) = view.certificate() {
        let issuer = if cert.issuer_organization.is_empty() { &cert.issuer } else { &cert.issuer_organization };
        content.append(
            &gtk::Label::builder()
                .label(format!("Verified by {issuer}"))
                .css_classes(["dim-label"])
                .xalign(0.0)
                .wrap(true)
                .build(),
        );
        let details = gtk::Button::builder().label("Certificate…").halign(gtk::Align::Start).build();
        let (p, e) = (popover.downgrade(), entry.downgrade());
        details.connect_clicked(move |_| {
            if let Some(p) = p.upgrade() {
                p.popdown();
            }
            if let Some(e) = e.upgrade() {
                show_certificate(&e, &cert);
            }
        });
        content.append(&details);
    }
    if view.has_certificate_exception() {
        let revoke = gtk::Button::builder()
            .label("Stop Allowing This Certificate")
            .css_classes(["destructive-action"])
            .halign(gtk::Align::Start)
            .build();
        let (p, v) = (popover.downgrade(), view.downgrade());
        revoke.connect_clicked(move |_| {
            if let Some(p) = p.upgrade() {
                p.popdown();
            }
            if let Some(v) = v.upgrade() {
                v.revoke_certificate_exception();
            }
        });
        content.append(&revoke);
    }
    if surf_engine::can_clear_data() && crate::clear_data::site_of(&view.uri()).is_some() {
        let clear = gtk::Button::builder().label("Clear Cookies and Site Data…").halign(gtk::Align::Start).build();
        let (p, v) = (popover.downgrade(), view.downgrade());
        clear.connect_clicked(move |_| {
            if let Some(p) = p.upgrade() {
                p.popdown();
            }
            if let Some(v) = v.upgrade() {
                crate::clear_data::ask_site(&v);
            }
        });
        content.append(&clear);
    }
    popover.set_parent(entry);
    popover.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    popover.popup();
}

/// "https://example.com/" of a page's address, as CEF names origins.
pub(crate) fn origin_of(uri: &str) -> String {
    glib::Uri::parse(uri, glib::UriFlags::NONE)
        .ok()
        .and_then(|u| {
            let host = u.host()?;
            let port = if u.port() > 0 { format!(":{}", u.port()) } else { String::new() };
            Some(format!("{}://{host}{port}/", u.scheme()))
        })
        .unwrap_or_default()
}

fn date(unix: i64) -> String {
    glib::DateTime::from_unix_local(unix)
        .and_then(|d| d.format("%e %B %Y, %H:%M"))
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// The certificate's details, in a dialog.
pub fn show_certificate(parent: &impl IsA<gtk::Widget>, cert: &Certificate) {
    let page = adw::PreferencesPage::new();
    let row = |group: &adw::PreferencesGroup, title: &str, value: &str| {
        if value.is_empty() {
            return;
        }
        let r = adw::ActionRow::builder()
            .title(title)
            .subtitle(value)
            .subtitle_selectable(true)
            .css_classes(["property"])
            .build();
        group.add(&r);
    };
    let to = adw::PreferencesGroup::builder().title("Issued To").build();
    row(&to, "Common Name", &cert.subject);
    row(&to, "Organization", &cert.subject_organization);
    page.add(&to);
    let by = adw::PreferencesGroup::builder().title("Issued By").build();
    row(&by, "Common Name", &cert.issuer);
    row(&by, "Organization", &cert.issuer_organization);
    page.add(&by);
    let valid = adw::PreferencesGroup::builder().title("Validity").build();
    row(&valid, "Issued On", &date(cert.valid_from));
    row(&valid, "Expires On", &date(cert.valid_until));
    page.add(&valid);
    let ids = adw::PreferencesGroup::builder().title("Fingerprints").build();
    row(&ids, "SHA-256", &cert.sha256);
    row(&ids, "Serial Number", &cert.serial);
    page.add(&ids);

    let header = adw::HeaderBar::new();
    if !cert.pem.is_empty() {
        let copy = gtk::Button::builder().label("Copy PEM").tooltip_text("Copy the certificate chain as PEM").build();
        let pem = cert.pem.clone();
        copy.connect_clicked(move |b| b.clipboard().set_text(&pem));
        header.pack_start(&copy);
    }
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&page));
    let dialog = adw::Dialog::builder()
        .title(if cert.subject.is_empty() { "Certificate" } else { &cert.subject })
        .content_width(460)
        .content_height(560)
        .child(&view)
        .build();
    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    use surf_engine::Security;

    #[test]
    fn icons() {
        assert!(super::icon(Security::None).is_none());
        assert_eq!(super::icon(Security::Secure).unwrap().0, "channel-secure-symbolic");
        assert!(super::icon(Security::Broken).unwrap().2);
    }
}
