//! Secure DNS (DNS over HTTPS): who tells Chromium the addresses of sites.
//! One setting for the whole browser; Tor windows ask tor.

use cef::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecureDns {
    /// The system's DNS servers, encrypted when they are known to do that.
    Automatic,
    /// The system's, never encrypted by the browser.
    Off,
    /// Only this server (a DoH address, or `{?dns}` template).
    Server(String),
}

impl SecureDns {
    /// `automatic`, `off` or an https address; None for anything else.
    pub fn parse(text: &str) -> Option<SecureDns> {
        let text = text.trim();
        match text {
            "automatic" => Some(Self::Automatic),
            "off" => Some(Self::Off),
            _ => {
                let plain = text.split('{').next()?;
                let uri = gtk::glib::Uri::parse(plain, gtk::glib::UriFlags::NONE).ok()?;
                (uri.scheme() == "https" && uri.host().is_some_and(|h| !h.is_empty()) && !text.contains(' '))
                    .then(|| Self::Server(text.to_string()))
            }
        }
    }
}

fn set(name: &str, value: &str) {
    let Some(manager) = preference_manager_get_global() else { return };
    let Some(mut v) = value_create() else { return };
    v.set_string(Some(&value.into()));
    let mut error = CefString::from(" ");
    if manager.set_preference(Some(&name.into()), Some(&mut v), Some(&mut error)) != 1 {
        log::error!("cannot set {name}: {}", error.to_string().trim());
    }
}

/// From now on, for every window but Tor's.
pub fn set_secure_dns(dns: &SecureDns) {
    let dns = dns.clone();
    crate::runtime::when_ready(move || {
        let (mode, server) = match &dns {
            SecureDns::Automatic => ("automatic", ""),
            SecureDns::Off => ("off", ""),
            SecureDns::Server(s) => ("secure", s.as_str()),
        };
        // the server first: "secure" without one finds nothing
        set("dns_over_https.templates", server);
        set("dns_over_https.mode", mode);
        log::info!("secure DNS: {mode} {server}");
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsing() {
        assert_eq!(SecureDns::parse("off"), Some(SecureDns::Off));
        assert_eq!(SecureDns::parse(" automatic "), Some(SecureDns::Automatic));
        let s = "https://dns.example/dns-query{?dns}";
        assert_eq!(SecureDns::parse(s), Some(SecureDns::Server(s.into())));
        for bad in ["", "http://dns.example/", "dns.example", "https://", "https://a b/"] {
            assert_eq!(SecureDns::parse(bad), None, "{bad}");
        }
    }
}
