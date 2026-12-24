//! What the text in images says, so that it can be selected in the page
//! (surf_engine's image_text.js does that). SplashOCR reads it, on this
//! computer (the program `splash-ocr`; without it images stay images).
//!
//! One image at a time, as it takes all processors for a second or so: the
//! last one asked for, where the pointer is. One before it is given up.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use surf_engine::{ImageAnswer, WebView};

/// More pixels than any screenshot or scan of a page.
const MOST: i64 = 60_000_000;

/// Counts what is asked.
static ASKED: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static READING: Cell<bool> = const { Cell::new(false) };
    static NEXT: RefCell<Option<(glib::WeakRef<WebView>, gdk::Texture, ImageAnswer)>> = const { RefCell::new(None) };
}

pub fn install() {
    surf_engine::set_image_reader(splash_ocr_client::available, |view, image, answer| {
        if image.width() as i64 * image.height() as i64 > MOST {
            return answer(Some("{}".into()));
        }
        ASKED.fetch_add(1, Relaxed);
        let before = NEXT.replace(Some((view.downgrade(), image, answer)));
        if let Some((.., answer)) = before {
            answer(None);
        }
        if !READING.replace(true) {
            glib::spawn_future_local(read_all());
        }
    });
}

async fn read_all() {
    while let Some((view, image, answer)) = NEXT.take() {
        // (its tab may be closed by now)
        if view.upgrade().is_none() {
            continue;
        }
        let start = std::time::Instant::now();
        let size = (image.width(), image.height());
        let now = ASKED.load(Relaxed);
        let text = gio::spawn_blocking(move || read(&image, || ASKED.load(Relaxed) == now)).await;
        if ASKED.load(Relaxed) != now {
            answer(None);
            continue;
        }
        log::info!("text in image: {} × {} read in {} ms", size.0, size.1, start.elapsed().as_millis());
        answer(Some(text.unwrap_or_else(|_| Err("reading it failed".into())).unwrap_or_else(|e| {
            log::warn!("text in image: {e}");
            "{}".into()
        })));
    }
    READING.set(false);
}

/// The image's pixels, read. For a thread.
fn read(image: &gdk::Texture, wanted: impl Fn() -> bool + Sync) -> Result<String, String> {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let mut d = gdk::TextureDownloader::new(image);
    d.set_format(gdk::MemoryFormat::R8g8b8a8);
    let (bytes, stride) = d.download_bytes();
    let pixels: Vec<u8> = bytes.chunks(stride).take(h).flat_map(|r| &r[..w * 4]).copied().collect();
    let (w, h) = (w as u32, h as u32);
    let text = splash_ocr_client::read_while(&splash_ocr_client::picture(w, h, &pixels), wanted)?;
    Ok(text.json(w, h).to_string())
}
