//! What the text in images says, so that it can be selected in the page
//! (surf_engine's image_text.js does that). SplashOCR reads it, on this
//! computer (the program `splash-ocr`; without it images stay images).
//!
//! One image at a time, as it takes all processors for a moment: the one the
//! pointer went to last. The ones before it stand still where they are, and go
//! on when nothing goes before them any longer. Where there is text is known
//! long before what it says, and is told first: selecting begins with that.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use splash_ocr_client::Go;
use surf_engine::{ImageAnswer, ImageOrder, ImageSays, WebView};

/// More pixels than any screenshot or scan of a page.
const MOST: i64 = 60_000_000;
/// Images that wait, and all their pixels. Those of longest ago are given up.
const WAITING: usize = 24;
const PIXELS: i64 = 120_000_000;
/// Of those, the ones that were begun (each takes some 150 MB); others begin
/// again when it is their turn.
const BEGUN: usize = 3;

struct Job {
    view: glib::WeakRef<WebView>,
    image: gdk::Texture,
    order: ImageOrder,
    answer: ImageAnswer,
    /// what its reader is told, once it has one
    reader: Option<Arc<AtomicU8>>,
}

impl Job {
    fn has(&self, reader: &Arc<AtomicU8>) -> bool {
        self.reader.as_ref().is_some_and(|r| Arc::ptr_eq(r, reader))
    }
}

thread_local! {
    static JOBS: RefCell<Vec<Job>> = const { RefCell::new(Vec::new()) };
}

fn tell(reader: &AtomicU8, go: Go) {
    reader.store(go as u8, Relaxed);
}

fn told(reader: &AtomicU8) -> Go {
    [Go::On, Go::Wait, Go::Stop].into_iter().find(|g| *g as u8 == reader.load(Relaxed)).unwrap_or(Go::Stop)
}

fn pixels(image: &gdk::Texture) -> i64 {
    image.width() as i64 * image.height() as i64
}

pub fn install() {
    let read = |view: &WebView, image: gdk::Texture, order: ImageOrder, answer: ImageAnswer| {
        if pixels(&image) > MOST {
            return answer(ImageSays::Text("{}".into()));
        }
        if order.is_ahead() && gio::PowerProfileMonitor::get_default().is_power_saver_enabled() {
            return answer(ImageSays::Later);
        }
        JOBS.with_borrow_mut(|j| j.push(Job { view: view.downgrade(), image, order, answer, reader: None }));
        arrange();
    };
    surf_engine::set_image_reader(splash_ocr_client::available, read, arrange);
}

/// The first one goes on, the others wait.
fn arrange() {
    let given_up = JOBS.with_borrow_mut(|jobs| {
        // (its tab may be closed by now, or on another page)
        let mut given_up: Vec<Job> = jobs.extract_if(.., |j| j.view.upgrade().is_none() || !j.order.wanted()).collect();
        jobs.sort_by_key(|j| std::cmp::Reverse(j.order.turn()));
        let mut sum = 0;
        let fit = jobs.iter().take(WAITING).take_while(|j| {
            sum += pixels(&j.image);
            sum <= PIXELS
        });
        let fit = fit.count();
        given_up.extend(jobs.drain(fit..));
        given_up.iter().filter_map(|j| j.reader.as_ref()).for_each(|r| tell(r, Go::Stop));
        for job in jobs.iter().skip(1) {
            job.reader.iter().for_each(|r| tell(r, Go::Wait));
        }
        for job in jobs.iter_mut().skip(1).filter(|j| j.reader.is_some()).skip(BEGUN) {
            job.reader.take().iter().for_each(|r| tell(r, Go::Stop));
        }
        if let Some(first) = jobs.first_mut() {
            match &first.reader {
                Some(r) => tell(r, Go::On),
                None => {
                    let reader = Arc::new(AtomicU8::new(Go::On as u8));
                    first.reader = Some(reader.clone());
                    glib::spawn_future_local(read_one(first.image.clone(), reader, first.order.is_ahead()));
                }
            }
        }
        given_up
    });
    // (not above: the page can ask again right away)
    for job in given_up {
        (job.answer)(ImageSays::Later);
    }
}

/// What was found of the one that this reader has, if it is still wanted.
fn found(reader: &Arc<AtomicU8>, places: String) {
    let answer = JOBS.with_borrow(|jobs| jobs.iter().find(|j| j.has(reader)).map(|j| j.answer.clone()));
    if let Some(answer) = answer {
        answer(ImageSays::Places(places));
    }
}

async fn read_one(image: gdk::Texture, reader: Arc<AtomicU8>, gentle: bool) {
    let start = std::time::Instant::now();
    let size = (image.width(), image.height());
    let r = reader.clone();
    let places = move |json: String| {
        log::debug!("text in image: {} × {} found in {} ms", size.0, size.1, start.elapsed().as_millis());
        let r = r.clone();
        glib::MainContext::default().invoke(move || found(&r, json));
    };
    let r = reader.clone();
    let text = gio::spawn_blocking(move || read(&image, gentle, || told(&r), places)).await;
    // (not there: it was given up, or is to begin again)
    let job = JOBS.with_borrow_mut(|jobs| jobs.iter().position(|j| j.has(&reader)).map(|i| jobs.remove(i)));
    let Some(job) = job else { return };
    log::info!("text in image: {} × {} read in {} ms", size.0, size.1, start.elapsed().as_millis());
    (job.answer)(ImageSays::Text(text.unwrap_or_else(|_| Err("reading it failed".into())).unwrap_or_else(|e| {
        log::warn!("text in image: {e}");
        "{}".into()
    })));
    arrange();
}

/// The image's pixels, read. For a thread.
fn read(
    image: &gdk::Texture,
    gentle: bool,
    now: impl Fn() -> Go + Sync,
    places: impl Fn(String),
) -> Result<String, String> {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let mut d = gdk::TextureDownloader::new(image);
    d.set_format(gdk::MemoryFormat::R8g8b8a8);
    let (bytes, stride) = d.download_bytes();
    let pixels: Vec<u8> = bytes.chunks(stride).take(h).flat_map(|r| &r[..w * 4]).copied().collect();
    let (w, h) = (w as u32, h as u32);
    let places = |text: splash_ocr_client::Text, all: bool| {
        let mut json = text.json(w, h);
        json["places"] = (1 + all as u32).into();
        places(json.to_string());
    };
    let picture = splash_ocr_client::picture(w, h, &pixels);
    let text = splash_ocr_client::read_in_steps(&picture, gentle, now, Some(places))?;
    let mut json = text.json(w, h);
    // (a translation goes over it: `replace` in surf_engine)
    for (i, c) in text.colours(w as usize, h as usize, &pixels).into_iter().enumerate() {
        json["lines"][i]["paper"] = c.paper.iter().map(|c| c.map(|c| c.to_vec()).to_vec()).collect::<Vec<_>>().into();
        json["lines"][i]["ink"] = c.ink.to_vec().into();
    }
    Ok(json.to_string())
}
