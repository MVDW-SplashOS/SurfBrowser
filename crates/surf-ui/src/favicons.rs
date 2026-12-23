//! Site icons for bookmarks: the last icon seen for each site, kept in
//! `$XDG_CACHE_HOME/surf-browser/favicons/<host>.png`. Pages in private
//! windows are never recorded.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

thread_local! {
    static CACHE: RefCell<HashMap<String, Option<gdk::Texture>>> = RefCell::new(HashMap::new());
    static LISTENERS: RefCell<Vec<Rc<dyn Fn()>>> = const { RefCell::new(Vec::new()) };
}

fn dir() -> PathBuf {
    std::env::var_os("SURF_FAVICONS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::profiles::cache_dir().join("favicons"))
}

/// The site part of an address (`example.com:8080`), if it has one.
pub fn host(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if !matches!(scheme, "http" | "https") {
        return None;
    }
    let host = rest.split(['/', '?', '#']).next()?.rsplit('@').next()?.to_ascii_lowercase();
    // a file name: no path separators or dot-only names
    (!host.is_empty() && !host.starts_with('.') && !host.contains(['\\', '/'])).then_some(host)
}

/// The icon last seen for `url`'s site.
pub fn get(url: &str) -> Option<gdk::Texture> {
    let host = host(url)?;
    CACHE.with_borrow_mut(|cache| {
        cache
            .entry(host.clone())
            .or_insert_with(|| gdk::Texture::from_filename(dir().join(format!("{host}.png"))).ok())
            .clone()
    })
}

/// Records `icon` as `url`'s site icon.
pub fn put(url: &str, icon: &gdk::Texture) {
    let Some(host) = host(url) else { return };
    let new = CACHE.with_borrow_mut(|cache| {
        let known = cache.get(&host).and_then(|t| t.clone());
        let same = known.as_ref().is_some_and(|k| k.save_to_png_bytes() == icon.save_to_png_bytes());
        cache.insert(host.clone(), Some(icon.clone()));
        !same
    });
    if !new {
        return;
    }
    let path = dir().join(format!("{host}.png"));
    let saved = std::fs::create_dir_all(dir()).and_then(|()| std::fs::write(&path, icon.save_to_png_bytes()));
    if let Err(e) = saved {
        log::debug!("favicon {}: {e}", path.display());
    }
    let listeners: Vec<_> = LISTENERS.with_borrow(|l| l.clone());
    for f in listeners {
        f();
    }
}

/// Adds icons another browser had (host → PNG, or another image format)
/// for the sites that have none here yet. Returns how many were added.
pub fn import(icons: &[(String, Vec<u8>)]) -> usize {
    let dir = dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return 0;
    }
    let mut added = 0;
    for (host, data) in icons {
        // the same check `host` makes for a file name
        if host.is_empty() || host.starts_with('.') || host.contains(['\\', '/']) {
            continue;
        }
        let path = dir.join(format!("{host}.png"));
        if path.exists() {
            continue;
        }
        let png = if data.starts_with(b"\x89PNG\r\n\x1a\n") {
            data.clone()
        } else {
            match gdk::Texture::from_bytes(&glib::Bytes::from(data)) {
                Ok(t) => t.save_to_png_bytes().to_vec(),
                Err(_) => continue,
            }
        };
        if std::fs::write(&path, png).is_ok() {
            // a site looked up before had no icon: look again
            CACHE.with_borrow_mut(|cache| cache.remove(host));
            added += 1;
        }
    }
    if added > 0 {
        let listeners: Vec<_> = LISTENERS.with_borrow(|l| l.clone());
        for f in listeners {
            f();
        }
    }
    added
}

/// `f` runs when a site's icon changes.
pub fn connect_changed(f: impl Fn() + 'static) {
    LISTENERS.with_borrow_mut(|l| l.push(Rc::new(f)));
}

/// A 16 px image of `url`'s icon (a generic page icon when there is none).
pub fn image(url: &str) -> gtk::Image {
    let image = match get(url) {
        Some(t) => gtk::Image::from_paintable(Some(&t)),
        None => gtk::Image::from_icon_name("web-browser-symbolic"),
    };
    image.set_pixel_size(16);
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        assert_eq!(host("https://Example.com/a?b").as_deref(), Some("example.com"));
        assert_eq!(host("http://user@site.example:8080/").as_deref(), Some("site.example:8080"));
        assert_eq!(host("about:blank"), None);
        assert_eq!(host("file:///etc/passwd"), None);
        assert_eq!(host("https://..").as_deref(), None);
    }

    #[gtk::test]
    fn imports_other_formats() {
        let ppm = b"P6 1 1 255\n\xff\x00\x00".to_vec();
        let bytes = glib::Bytes::from(&[255u8, 0, 0, 255][..]);
        let t = gdk::MemoryTexture::new(1, 1, gdk::MemoryFormat::R8g8b8a8, &bytes, 4);
        let (png, tiff) = (t.save_to_png_bytes().to_vec(), t.save_to_tiff_bytes().to_vec());
        let name = format!("tiff{}.example", std::process::id());
        let icons = vec![
            ("".to_string(), png.clone()),
            (".hidden".to_string(), png.clone()),
            ("a/b".to_string(), png.clone()),
            ("bad.example".to_string(), b"not an image".to_vec()),
            (name.clone(), tiff),
            (name.clone(), ppm),
        ];
        assert_eq!(import(&icons), 1);
        let file = dir().join(format!("{name}.png"));
        assert!(std::fs::read(&file).unwrap().starts_with(b"\x89PNG"));
        assert!(image(&format!("https://{name}/")).paintable().is_some());
        assert!(image("https://nothing.example/").icon_name().is_some());
        std::fs::remove_file(file).unwrap();
    }
}
