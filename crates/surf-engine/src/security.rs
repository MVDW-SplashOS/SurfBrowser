//! How the page in a view was loaded, for the padlock in the address bar:
//! [`Security`] and the site's [`Certificate`], from CEF's SSL status of
//! the visible navigation entry.

use cef::{
    ImplBinaryValue, ImplBrowser, ImplBrowserHost, ImplNavigationEntry, ImplSslstatus, ImplX509CertPrincipal,
    ImplX509Certificate,
};
use gtk::glib;

/// The padlock's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, glib::Enum)]
#[enum_type(name = "SurfSecurity")]
pub enum Security {
    /// Not a web page (new tab, files, the browser's own pages).
    #[default]
    None,
    /// HTTPS with a valid certificate.
    Secure,
    /// Plain HTTP: anyone on the way can read and change it.
    Insecure,
    /// HTTPS, but the certificate is not valid (the user continued anyway,
    /// or the page could not be opened because of it).
    Broken,
}

/// The parts of a site's certificate people look at.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Certificate {
    /// Who it was issued to: common name and organization.
    pub subject: String,
    pub subject_organization: String,
    /// Who issued it.
    pub issuer: String,
    pub issuer_organization: String,
    /// Validity, as Unix seconds.
    pub valid_from: i64,
    pub valid_until: i64,
    /// Hex, colon-separated.
    pub serial: String,
    pub sha256: String,
    /// The certificate and its issuers, PEM.
    pub pem: String,
}

/// CEF's time (microseconds since 1601) as Unix seconds.
fn unix(t: cef::Basetime) -> i64 {
    t.val / 1_000_000 - 11_644_473_600
}

pub(crate) fn bytes(v: Option<cef::BinaryValue>) -> Vec<u8> {
    let Some(v) = v else { return Vec::new() };
    let mut buf = vec![0u8; v.size()];
    v.data(Some(&mut buf), 0);
    buf
}

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

fn principal(p: Option<cef::X509CertPrincipal>) -> (String, String) {
    let Some(p) = p else { return Default::default() };
    let name = cef::CefString::from(&p.common_name()).to_string();
    let name = if name.is_empty() { cef::CefString::from(&p.display_name()).to_string() } else { name };
    let mut orgs = cef::CefStringList::new();
    p.organization_names(Some(&mut orgs));
    let orgs: Vec<String> = orgs.into_iter().map(|s| s.to_string()).collect();
    (name, orgs.join(", "))
}

fn certificate(cert: cef::X509Certificate) -> Certificate {
    let (subject, subject_organization) = principal(cert.subject());
    let (issuer, issuer_organization) = principal(cert.issuer());
    let der = bytes(cert.derencoded());
    let sha256 = glib::compute_checksum_for_data(glib::ChecksumType::Sha256, &der)
        .map(|h| {
            let h = h.to_uppercase();
            h.as_bytes().chunks(2).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join(":")
        })
        .unwrap_or_default();
    let mut pem = String::from_utf8_lossy(&bytes(cert.pemencoded())).into_owned();
    let mut chain = Vec::new();
    cert.pemencoded_issuer_chain(Some(&mut chain));
    for c in chain {
        pem.push_str(&String::from_utf8_lossy(&bytes(c)));
    }
    Certificate {
        subject,
        subject_organization,
        issuer,
        issuer_organization,
        valid_from: unix(cert.valid_start()),
        valid_until: unix(cert.valid_expiry()),
        serial: hex(&bytes(cert.serial_number())),
        sha256,
        pem,
    }
}

/// The state for `uri` in `browser`; `cert_error` when the load failed on
/// a certificate, `exception` when the user continued past one.
pub(crate) fn of(
    browser: &cef::Browser,
    uri: &str,
    cert_error: bool,
    exception: bool,
) -> (Security, Option<Certificate>) {
    let scheme = uri.split(':').next().unwrap_or_default().to_ascii_lowercase();
    if cert_error {
        return (Security::Broken, None);
    }
    match scheme.as_str() {
        "http" | "ws" => return (Security::Insecure, None),
        "https" | "wss" => {}
        _ => return (Security::None, None),
    }
    let status = browser.host().and_then(|h| h.visible_navigation_entry()).and_then(|e| e.sslstatus());
    let Some(status) = status else { return (Security::None, None) };
    let cert = status.x509_certificate().map(certificate);
    let security = if exception {
        Security::Broken
    } else if status.is_secure_connection() == 1 {
        Security::Secure
    } else {
        Security::Insecure
    };
    (security, cert)
}

#[cfg(test)]
mod tests {
    #[test]
    fn converts_cef_time() {
        // 2026-01-01T00:00:00Z
        assert_eq!(super::unix(cef::Basetime { val: (1_767_225_600 + 11_644_473_600) * 1_000_000 }), 1_767_225_600);
        assert_eq!(super::hex(&[0x0a, 0xff]), "0A:FF");
    }
}
