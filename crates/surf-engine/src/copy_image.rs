//! "Copy Image", as in Chrome: the image the page shows, on the clipboard.
//! Chromium's clipboard does not reach the desktop's from a windowless
//! browser (webview.rs), so the image goes on GTK's: decoded (a texture,
//! which any app can paste as PNG) and as it came (image/webp, image/gif…,
//! for apps that take those).
//!
//! The bytes are the page's own, from DevTools: `Page.getResourceContent`
//! has every image the page loaded, from any site, sent with the site's
//! cookies. A `data:` image is decoded here; one the page made (`blob:`)
//! is fetched by the page itself. What GDK cannot decode (WebP, AVIF, GIF,
//! SVG without gdk-pixbuf's loaders for them) Chromium makes a PNG of, in
//! the page: from the bytes, so no site's image is read from another.

use base64::Engine;
use gtk::prelude::*;
use gtk::{gdk, glib};
use serde_json::{Value, json};

use crate::devtools::DevTools;
use crate::webview::WebView;

/// Fetches a URL in the page (its blobs too) and answers with a data: URL.
const FETCH_JS: &str = "(async (u) => { const b = await (await fetch(u)).blob(); \
    return await new Promise((ok, no) => { const r = new FileReader(); \
    r.onload = () => ok(r.result); r.onerror = no; r.readAsDataURL(b); }); })";

/// Makes a PNG (a data: URL) of an image's bytes (base64), with Chromium's
/// decoders; SVG through an <img>, as createImageBitmap has none for it.
const PNG_JS: &str = "(async (b64, type) => { \
    const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0)); \
    const blob = new Blob([bytes], { type }); let bitmap; \
    if (type === 'image/svg+xml') { const url = URL.createObjectURL(blob); \
      try { const i = new Image(); i.src = url; await i.decode(); bitmap = await createImageBitmap(i); } \
      finally { URL.revokeObjectURL(url); } } \
    else bitmap = await createImageBitmap(blob); \
    const c = new OffscreenCanvas(bitmap.width, bitmap.height); \
    c.getContext('2d').drawImage(bitmap, 0, 0); \
    const png = await c.convertToBlob({ type: 'image/png' }); \
    return await new Promise((ok, no) => { const r = new FileReader(); \
      r.onload = () => ok(r.result); r.onerror = no; r.readAsDataURL(png); }); })";

/// An image of a page.
struct Image {
    /// Decoded, unless nobody could.
    texture: Option<gdk::Texture>,
    /// As it came.
    mime: String,
    bytes: Vec<u8>,
}

impl WebView {
    /// Puts the image at `src` (the page's) on the clipboard; `done` hears
    /// whether it could.
    pub fn copy_image(&self, src: &str, done: impl FnOnce(Result<(), String>) + 'static) {
        let view = self.downgrade();
        self.image(src, move |image| {
            let Some(view) = view.upgrade() else { return };
            done(image.and_then(|i| view.set_clipboard(i)));
        });
    }

    /// The image at `src` (the page's), decoded.
    pub fn image_texture(&self, src: &str, done: impl FnOnce(Result<gdk::Texture, String>) + 'static) {
        self.image(src, move |image| {
            done(image.and_then(|i| i.texture.ok_or_else(|| format!("not an image ({})", i.mime))));
        });
    }

    fn image(&self, src: &str, done: impl FnOnce(Result<Image, String>) + 'static) {
        if let Some(image) = data_url(src) {
            return self.decode_image(image, done);
        }
        let Some(devtools) = self.devtools() else { return done(Err("The page is not open".into())) };
        let (view, url) = (self.downgrade(), src.to_string());
        let session = devtools.clone();
        resource(&session, src, move |found| {
            let src = url;
            let Some(view) = view.upgrade() else { return };
            if let Some(image) = found {
                return view.decode_image(image, done);
            }
            // not one it loaded: the page fetches it
            let expression = format!("{FETCH_JS}({})", Value::String(src.clone()));
            let params = json!({"expression": expression, "awaitPromise": true, "returnByValue": true});
            let (session, weak) = (devtools.clone(), view.downgrade());
            devtools.call("Runtime.evaluate", params, move |r| {
                drop(session);
                let image = r.ok().and_then(|v| v["result"]["value"].as_str().and_then(data_url));
                match (weak.upgrade(), image) {
                    (Some(view), Some(image)) => view.decode_image(image, done),
                    _ => done(Err(format!("{src}: the image could not be read"))),
                }
            });
        });
    }

    /// Decodes the image: GDK, else Chromium.
    fn decode_image(&self, (mime, bytes): (String, Vec<u8>), done: impl FnOnce(Result<Image, String>) + 'static) {
        if let Some(texture) = texture(&bytes) {
            return done(Ok(Image { texture: Some(texture), mime, bytes }));
        }
        let Some(devtools) = self.devtools().filter(|_| mime.starts_with("image/")) else {
            return done(Ok(Image { texture: None, mime, bytes }));
        };
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let expression = format!("{PNG_JS}({}, {})", Value::String(b64), Value::String(mime.clone()));
        let params = json!({"expression": expression, "awaitPromise": true, "returnByValue": true});
        let session = devtools.clone();
        devtools.call("Runtime.evaluate", params, move |r| {
            drop(session);
            let png = r.ok().and_then(|v| v["result"]["value"].as_str().and_then(data_url));
            if png.is_none() {
                log::info!("image: {mime} not decoded");
            }
            done(Ok(Image { texture: png.and_then(|(_, png)| texture(&png)), mime, bytes }));
        });
    }

    fn set_clipboard(&self, Image { texture, mime, bytes }: Image) -> Result<(), String> {
        let mut providers: Vec<_> = texture.iter().map(|t| gdk::ContentProvider::for_value(&t.to_value())).collect();
        // (as it came too: image/webp, image/gif… for apps that take those)
        if mime.starts_with("image/") {
            providers.push(gdk::ContentProvider::for_bytes(&mime, &glib::Bytes::from_owned(bytes)));
        }
        if providers.is_empty() {
            return Err(format!("not an image ({mime})"));
        }
        let content = gdk::ContentProvider::new_union(&providers);
        WidgetExt::clipboard(self).set_content(Some(&content)).map_err(|e| e.to_string())
    }
}

/// The image, if GDK decodes it (PNG, JPEG, TIFF, and what gdk-pixbuf can).
fn texture(bytes: &[u8]) -> Option<gdk::Texture> {
    gdk::Texture::from_bytes(&glib::Bytes::from(bytes)).ok()
}

/// A data: URL's type and bytes.
fn data_url(url: &str) -> Option<(String, Vec<u8>)> {
    let (head, data) = url.strip_prefix("data:")?.split_once(',')?;
    let mime = head.split(';').next().filter(|m| !m.is_empty()).unwrap_or("text/plain").to_ascii_lowercase();
    let bytes = if head.ends_with(";base64") {
        base64::engine::general_purpose::STANDARD.decode(data.trim()).ok()?
    } else {
        percent_decode(data)
    };
    Some((mime, bytes))
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%'
            && let (Some(h), Some(l)) = (b.get(i + 1).and_then(|c| hex(*c)), b.get(i + 2).and_then(|c| hex(*c)))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

/// The page's own copy of `url`: (type, bytes), if one of its frames loaded it.
fn resource(devtools: &DevTools, url: &str, done: impl FnOnce(Option<(String, Vec<u8>)>) + 'static) {
    let (session, url) = (devtools.clone(), url.to_string());
    devtools.call("Page.enable", json!({}), move |_| {
        let s = session.clone();
        session.call("Page.getResourceTree", json!({}), move |tree| {
            let Some((frame, mime)) = tree.ok().and_then(|t| find(&t["frameTree"], &url)) else { return done(None) };
            let s2 = s.clone();
            s.call("Page.getResourceContent", json!({"frameId": frame, "url": url}), move |r| {
                drop(s2);
                let bytes = r.ok().and_then(|v| {
                    let content = v["content"].as_str()?;
                    match v["base64Encoded"].as_bool() {
                        Some(true) => base64::engine::general_purpose::STANDARD.decode(content).ok(),
                        _ => Some(content.as_bytes().to_vec()),
                    }
                });
                done(bytes.map(|b| (mime, b)));
            });
        });
    });
}

/// The frame (id) that loaded `url`, and its type.
fn find(tree: &Value, url: &str) -> Option<(String, String)> {
    let here = tree["resources"].as_array().into_iter().flatten().find(|r| r["url"] == url);
    if let Some(r) = here {
        let mime = r["mimeType"].as_str().unwrap_or("application/octet-stream").to_string();
        return Some((tree["frame"]["id"].as_str()?.to_string(), mime));
    }
    tree["childFrames"].as_array().into_iter().flatten().find_map(|child| find(child, url))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_urls() {
        assert_eq!(data_url("data:image/png;base64,iVBO"), Some(("image/png".into(), vec![0x89, 0x50, 0x4e])));
        let svg = data_url("data:image/svg+xml,%3Csvg%2F%3E").unwrap();
        assert_eq!((svg.0.as_str(), svg.1.as_slice()), ("image/svg+xml", b"<svg/>".as_slice()));
        assert_eq!(data_url("https://a.example/b.png"), None);
    }

    #[test]
    fn finds_the_frame() {
        let tree = json!({"frame": {"id": "A"}, "resources": [{"url": "x", "mimeType": "image/gif"}],
            "childFrames": [{"frame": {"id": "B"}, "resources": [{"url": "y", "mimeType": "image/webp"}]}]});
        assert_eq!(find(&tree, "y"), Some(("B".into(), "image/webp".into())));
        assert_eq!(find(&tree, "x"), Some(("A".into(), "image/gif".into())));
        assert_eq!(find(&tree, "z"), None);
    }
}
