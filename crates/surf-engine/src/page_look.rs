//! How large pages are by default: the zoom of sites without one of their
//! own, and the size of text that a page leaves to the browser. For normal
//! and private pages. Tor's keep Chromium's own: a size of the user's would
//! tell them apart.

use std::cell::Cell;

use cef::*;
use serde_json::json;

use crate::WebView;
use crate::extension_tabs::post_host_message;

/// Chromium's sizes for text and for code, and the smallest text.
const FONTS: (i32, i32) = (16, 13);

thread_local! {
    /// (0: not set yet; the profile keeps the one of the last time)
    static FONT_SIZE: Cell<i32> = const { Cell::new(0) };
    static ZOOM: Cell<u32> = const { Cell::new(100) };
}

/// The default zoom in percent (with SplashOS's CEF) and text size in pixels.
pub fn set_page_look(zoom: u32, font_size: i32) {
    let font_size = font_size.clamp(6, 72);
    let (old_zoom, old_font) = (ZOOM.replace(zoom), FONT_SIZE.replace(font_size));
    if (old_zoom, old_font) == (zoom, font_size) {
        return;
    }
    crate::runtime::when_ready(move || {
        if old_font != font_size {
            let contexts = [request_context_get_global_context(), crate::client::open_private_context()];
            contexts.iter().flatten().for_each(apply);
        }
        if old_zoom != zoom {
            let level = crate::webview::percent_to_level(zoom);
            post_host_message(&json!({"type": "default_zoom", "level": level}));
        }
    });
}

fn set_fonts(context: &RequestContext, size: i32) {
    let fixed = (size as f64 * FONTS.1 as f64 / FONTS.0 as f64).round() as i32;
    for (name, size) in [("default_font_size", size), ("default_fixed_font_size", fixed)] {
        let value = value_create().inspect(|v| {
            v.set_int(size);
        });
        crate::client::set_preference(context, &format!("webkit.webprefs.{name}"), value);
    }
}

/// The text size for a session's pages.
pub(crate) fn apply(context: &RequestContext) {
    let size = FONT_SIZE.get();
    set_fonts(context, if size == 0 { FONTS.0 } else { size });
}

pub(crate) fn turn_off(context: &RequestContext) {
    set_fonts(context, FONTS.0);
}

/// A Tor page got its browser: its session took the normal one's zoom.
pub(crate) fn tor_page(view: &WebView) {
    if let Some(id) = view.browser_id() {
        post_host_message(&json!({"type": "default_zoom", "level": 0.0, "browser": id}));
    }
}
