//! What a site says about itself as an app: its manifest, or its title and
//! icons; and downloading an icon.

use cef::*;
use gtk::glib;
use serde_json::{Value, json};

use crate::cdp;
use crate::webview::WebView;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WebAppInfo {
    pub name: String,
    /// Where the app starts.
    pub url: String,
    /// Addresses of its icon, the best first.
    pub icons: Vec<String>,
}

const ICONS_JS: &str = "JSON.stringify([...document.querySelectorAll('link[rel~=\"icon\"], \
    link[rel~=\"apple-touch-icon\"], link[rel=\"apple-touch-icon-precomposed\"]')].map(l => ({ src: l.href, \
    sizes: l.sizes.value || (/apple/.test(l.rel) ? '180x180' : ''), type: l.type })))";

/// What the size an app grid shows needs.
const WANTED: u32 = 256;

fn resolve(base: &str, url: &str) -> Option<String> {
    let found = glib::Uri::resolve_relative(Some(base), url, glib::UriFlags::ENCODED).ok()?;
    (found.starts_with("https:") || found.starts_with("http:")).then(|| found.to_string())
}

/// The icons of a list like a manifest's, nearest to the wanted size first
/// (larger ones before smaller ones).
fn icons(list: &Value, base: &str) -> Vec<String> {
    let mut found: Vec<((u8, u32), String)> = Vec::new();
    for icon in list.as_array().into_iter().flatten() {
        let text = |k: &str| icon[k].as_str().unwrap_or_default();
        // (monochrome ones are for notifications)
        let purpose = text("purpose");
        if purpose == "monochrome" {
            continue;
        }
        let Some(url) = resolve(base, text("src")) else { continue };
        let size = |s: &str| if s == "any" { Some(WANTED) } else { s.split(['x', 'X']).next()?.parse().ok() };
        let size = text("sizes").split_whitespace().filter_map(size).max().unwrap_or(16);
        let order = if purpose == "maskable" { 2 } else { (size < WANTED / 2) as u8 };
        found.push(((order, size.abs_diff(WANTED)), url));
    }
    found.sort();
    let mut urls: Vec<String> = found.into_iter().map(|(_, u)| u).collect();
    urls.dedup();
    urls
}

fn from_manifest(answer: &Value, page: &str) -> Option<WebAppInfo> {
    let base = answer["url"].as_str().filter(|u| !u.is_empty())?;
    let data = answer["data"].as_str()?;
    let m: Value = serde_json::from_str(data.trim_start_matches('\u{feff}')).ok()?;
    let name = [&m["name"], &m["short_name"]].into_iter().filter_map(|n| n.as_str()).map(str::trim);
    // it may only start on its own site
    let origin = crate::web_origin(page);
    let start = m["start_url"].as_str().and_then(|u| resolve(base, u)).filter(|u| crate::web_origin(u) == origin);
    Some(WebAppInfo {
        name: name.into_iter().find(|n| !n.is_empty()).unwrap_or_default().to_string(),
        url: start.unwrap_or_else(|| page.to_string()),
        icons: icons(&m["icons"], base),
    })
}

impl WebView {
    /// Asks the page what it is as an app.
    pub fn web_app_info(&self, done: impl FnOnce(WebAppInfo) + 'static) {
        let Some(browser) = self.cef_browser() else { return };
        let (page, title) = (self.uri(), self.title());
        let b = browser.clone();
        let next = move |manifest: Result<Value, String>| {
            let mut info = manifest.ok().and_then(|m| from_manifest(&m, &page)).unwrap_or_default();
            if info.url.is_empty() {
                info.url = page.clone();
            }
            if info.name.is_empty() {
                info.name = title;
            }
            let params = [("expression", json!(ICONS_JS)), ("returnByValue", json!(true))];
            let end = move |links: Result<Value, String>| {
                let links = links.ok().and_then(|v| serde_json::from_str(v["result"]["value"].as_str()?).ok());
                info.icons.extend(icons(&links.unwrap_or(Value::Null), &page));
                done(info);
            };
            cdp::call(&b, "Runtime.evaluate", &params, Box::new(end));
        };
        cdp::call(&browser, "Page.getAppManifest", &[], Box::new(next));
    }

    /// The first of these images that downloads, as a PNG.
    pub fn download_image(&self, urls: Vec<String>, done: impl FnOnce(Option<Vec<u8>>) + 'static) {
        match self.cef_host() {
            Some(host) => next_image(host, urls.into_iter(), Box::new(done)),
            None => done(None),
        }
    }
}

type ImageDone = Box<dyn FnOnce(Option<Vec<u8>>)>;

fn next_image(host: BrowserHost, mut urls: std::vec::IntoIter<String>, done: ImageDone) {
    let Some(url) = urls.next() else { return done(None) };
    let state = std::rc::Rc::new(std::cell::Cell::new(Some((host.clone(), urls, done))));
    let mut callback = ImageDownloaded::new(OneThread(state));
    host.download_image(Some(&url.as_str().into()), 0, 512, 0, Some(&mut callback));
}

type Waiting = std::rc::Rc<std::cell::Cell<Option<(BrowserHost, std::vec::IntoIter<String>, ImageDone)>>>;

/// CEF's UI thread is the GTK main thread (see Runtime): never crossed.
#[derive(Clone)]
struct OneThread(Waiting);
unsafe impl Send for OneThread {}
unsafe impl Sync for OneThread {}

wrap_download_image_callback! {
    struct ImageDownloaded {
        waiting: OneThread,
    }

    impl DownloadImageCallback {
        fn on_download_image_finished(
            &self,
            _image_url: Option<&CefString>,
            _http_status_code: ::std::os::raw::c_int,
            image: Option<&mut Image>,
        ) {
            let Some((host, urls, done)) = self.waiting.0.take() else { return };
            let png = image.and_then(|image| {
                let (mut w, mut h) = (0, 0);
                let png = image.as_png(1.0, 1, Some(&mut w), Some(&mut h)).filter(|_| w > 0)?;
                let mut bytes = vec![0u8; png.size()];
                png.data(Some(&mut bytes), 0);
                Some(bytes)
            });
            match png {
                Some(png) => done(Some(png)),
                None => next_image(host, urls, done),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifests() {
        let m = json!({
            "url": "https://app.example/static/manifest.json",
            "data": json!({
                "name": " Mail ", "start_url": "/inbox?source=pwa",
                "icons": [
                    {"src": "i48.png", "sizes": "48x48"},
                    {"src": "i192.png", "sizes": "192x192"},
                    {"src": "i512.png", "sizes": "512x512"},
                    {"src": "m.png", "sizes": "256x256", "purpose": "maskable"},
                    {"src": "data:image/png;base64,AA", "sizes": "256x256"},
                ]
            }).to_string(),
        });
        let info = from_manifest(&m, "https://app.example/x").unwrap();
        assert_eq!((info.name.as_str(), info.url.as_str()), ("Mail", "https://app.example/inbox?source=pwa"));
        let names: Vec<_> = info.icons.iter().map(|u| u.rsplit('/').next().unwrap()).collect();
        assert_eq!(names, ["i192.png", "i512.png", "i48.png", "m.png"]);
        // another site's start page
        let other = json!({"url": "https://app.example/m", "data": "{\"start_url\": \"https://evil.example/\"}"});
        assert_eq!(from_manifest(&other, "https://app.example/x").unwrap().url, "https://app.example/x");
        assert_eq!(from_manifest(&json!({"url": ""}), "https://app.example/x"), None);
    }

    #[test]
    fn odd_icons() {
        let list = json!([
            {"src": "mono.png", "purpose": "monochrome", "sizes": "256x256"},
            {"src": "any.svg", "sizes": "any"},
            {"src": "none.png"},
        ]);
        assert_eq!(icons(&list, "https://a.example/"), ["https://a.example/any.svg", "https://a.example/none.png"]);
    }
}
