//! Turning CEF frames into GdkTextures, plus simple frame statistics.

use std::time::{Duration, Instant};

use gtk::{gdk, glib};

use crate::egl::{self, InFrame, InPlane};

/// BGRA, premultiplied, upper-left origin (CEF's OnPaint buffer).
pub fn cpu_texture(pixels: &[u8], width: i32, height: i32) -> gdk::Texture {
    let bytes = glib::Bytes::from(pixels);
    gdk::MemoryTexture::new(width, height, gdk::MemoryFormat::B8g8r8a8Premultiplied, &bytes, width as usize * 4).into()
}

/// Describes CEF's lent dmabuf for the blitter. `planes` is scratch storage.
pub fn cef_frame<'a>(info: &cef::AcceleratedPaintInfo, planes: &'a mut Vec<InPlane>) -> InFrame<'a> {
    planes.clear();
    let count = (info.plane_count.max(0) as usize).min(info.planes.len());
    for plane in &info.planes[..count] {
        planes.push(InPlane { fd: plane.fd, stride: plane.stride, offset: plane.offset });
    }
    let fourcc = match *info.format.as_ref() {
        cef::sys::cef_color_type_t::CEF_COLOR_TYPE_RGBA_8888 => egl::DRM_FORMAT_ABGR8888,
        _ => egl::DRM_FORMAT_ARGB8888,
    };
    InFrame {
        width: info.extra.coded_size.width.max(0) as u32,
        height: info.extra.coded_size.height.max(0) as u32,
        fourcc,
        modifier: info.modifier,
        planes,
    }
}

/// Counts frames and copy time; logs a line every few seconds (debug level).
#[derive(Default)]
pub struct Stats {
    label: &'static str,
    since: Option<Instant>,
    frames: u32,
    dropped: u32,
    copy: Duration,
    pub total: u64,
}

impl Stats {
    pub fn new(label: &'static str) -> Self {
        Self { label, since: Some(Instant::now()), frames: 0, dropped: 0, copy: Duration::ZERO, total: 0 }
    }

    pub fn frame(&mut self, copy: Duration) {
        self.frames += 1;
        self.total += 1;
        self.copy += copy;
        self.maybe_print();
    }

    pub fn dropped(&mut self) {
        self.dropped += 1;
        self.maybe_print();
    }

    fn maybe_print(&mut self) {
        let since = *self.since.get_or_insert_with(Instant::now);
        let elapsed = since.elapsed();
        if elapsed < Duration::from_secs(3) {
            return;
        }
        let avg = if self.frames > 0 { self.copy / self.frames } else { Duration::ZERO };
        log::debug!(
            "{}: {:.1} fps, {} dropped, avg copy {:.2} ms",
            self.label,
            self.frames as f64 / elapsed.as_secs_f64(),
            self.dropped,
            avg.as_secs_f64() * 1000.0
        );
        self.since = Some(Instant::now());
        self.frames = 0;
        self.dropped = 0;
        self.copy = Duration::ZERO;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_chromium_lends() {
        let mut planes = Vec::new();
        let mut info = cef::AcceleratedPaintInfo { plane_count: 2, modifier: 7, ..Default::default() };
        info.extra.coded_size = cef::Size { width: 30, height: -1 };
        info.planes[1].stride = 120;
        let frame = cef_frame(&info, &mut planes);
        assert_eq!((frame.width, frame.height, frame.modifier, frame.planes.len()), (30, 0, 7, 2));
        assert_eq!(frame.planes[1].stride, 120);
        info.plane_count = 99; // (never more than there is room for)
        assert_eq!(cef_frame(&info, &mut planes).planes.len(), info.planes.len());
    }

    #[test]
    fn counts_start_again() {
        let mut stats = Stats::new("test");
        stats.dropped();
        stats.frame(Duration::from_millis(2));
        assert_eq!((stats.frames, stats.dropped, stats.total), (1, 1, 1));
        stats.since = Instant::now().checked_sub(Duration::from_secs(4));
        stats.dropped();
        assert_eq!((stats.frames, stats.dropped, stats.total), (0, 0, 1));
    }
}
