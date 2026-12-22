//! Surf's own fetches (filter lists, updates, extensions, translation
//! models...): ureq, with rustls (on aws-lc: post-quantum key exchange).

use std::time::Duration;

pub use ureq::Agent;

/// How long to wait, in seconds: for the connection, for each read of the
/// answer, and for all of it.
#[derive(Clone, Copy, Default)]
pub struct Timeouts {
    pub connect: Option<u64>,
    pub read: Option<u64>,
    pub whole: Option<u64>,
}

/// An agent; `user_agent` in place of ureq's own. 4xx and 5xx answers are
/// errors (as before ureq 3), other ones are not: a 304 is an answer.
pub fn agent(t: Timeouts, user_agent: Option<&str>) -> Agent {
    let secs = |s: Option<u64>| s.map(Duration::from_secs);
    let mut config = Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(secs(t.connect))
        .timeout_per_read(secs(t.read))
        .timeout_global(secs(t.whole));
    if let Some(name) = user_agent {
        config = config.user_agent(name);
    }
    #[cfg(debug_assertions)]
    if let Some(tls) = test_certificate() {
        config = config.tls_config(tls);
    }
    config.build().new_agent()
}

/// The end-to-end tests answer for every site (tests/e2e/surf.py), with the
/// certificate in the file SURF_TEST_CA names. Not in release builds.
#[cfg(debug_assertions)]
fn test_certificate() -> Option<ureq::tls::TlsConfig> {
    let pem = std::fs::read(std::env::var_os("SURF_TEST_CA")?).ok()?;
    let cert = ureq::tls::Certificate::from_pem(&pem).ok()?;
    Some(ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::from([cert])).build())
}

/// GET `url`: the answer, or why there is none (a 4xx or 5xx too).
pub fn get(agent: &Agent, url: &str, headers: &[(&str, &str)]) -> Result<ureq::http::Response<ureq::Body>, String> {
    let mut request = agent.get(url);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = request.call().map_err(|e| e.to_string())?;
    match response.status().as_u16() {
        400.. => Err(format!("{url}: status code {}", response.status().as_u16())),
        _ => Ok(response),
    }
}

/// The answer as text, at most `most` bytes of it.
pub fn text(agent: &Agent, url: &str, most: u64) -> Result<String, String> {
    get(agent, url, &[])?.into_body().with_config().limit(most).read_to_string().map_err(|e| e.to_string())
}

/// The answer's body to read from.
pub fn reader(response: ureq::http::Response<ureq::Body>) -> ureq::BodyReader<'static> {
    response.into_body().into_reader()
}
