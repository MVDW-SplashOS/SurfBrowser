//! `--selftest-dmabuf`: checks the dmabuf path without CEF.
//!
//! Makes a linear BGRA dmabuf with a known pattern through /dev/udmabuf (what
//! CEF would lend us), runs it through the Blitter, and checks the pixels two
//! ways: glReadPixels on our buffer, and GTK downloading the GdkDmabufTexture
//! (which makes GTK import our exported dmabuf).

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::process::ExitCode;

use gtk::gdk;
use gtk::prelude::*;

use crate::egl::{Blitter, DRM_FORMAT_ARGB8888, DRM_FORMAT_MOD_LINEAR, InFrame, InPlane, MAX_TARGETS};

pub(crate) const W: u32 = 96;
pub(crate) const H: u32 = 64;

/// BGRA bytes of the test pattern at (x, y). Opaque, so premultiplication
/// does not change it.
fn pattern(x: u32, y: u32) -> [u8; 4] {
    [(x * 2) as u8, (y * 3) as u8, (x + y) as u8, 0xff]
}

#[repr(C)]
struct UdmabufCreate {
    memfd: u32,
    flags: u32,
    offset: u64,
    size: u64,
}
// _IOW('u', 0x42, struct udmabuf_create)
const UDMABUF_CREATE: libc::c_ulong = 0x4018_7542;
const UDMABUF_FLAGS_CLOEXEC: u32 = 1;

/// A dmabuf over a memfd holding the pattern, or nothing. Returns (dmabuf, stride).
pub(crate) fn make_udmabuf(drawn: bool) -> Result<(OwnedFd, u32), String> {
    let stride = W * 4;
    let page = 4096u64;
    let size = ((stride * H) as u64).div_ceil(page) * page;
    // SAFETY: plain syscalls; every fd is wrapped in OwnedFd right away.
    unsafe {
        let memfd = libc::memfd_create(c"surf-selftest".as_ptr(), libc::MFD_ALLOW_SEALING | libc::MFD_CLOEXEC);
        if memfd < 0 {
            // coverage: off, the system refuses what it always allows
            return Err(format!("memfd_create: {}", std::io::Error::last_os_error()));
            // coverage: on
        }
        let memfd = OwnedFd::from_raw_fd(memfd);
        if libc::ftruncate(memfd.as_raw_fd(), size as i64) != 0 {
            // coverage: off, the system refuses what it always allows
            return Err("ftruncate failed".into());
            // coverage: on
        }
        let map =
            libc::mmap(std::ptr::null_mut(), size as usize, libc::PROT_WRITE, libc::MAP_SHARED, memfd.as_raw_fd(), 0);
        if map == libc::MAP_FAILED {
            // coverage: off, the system refuses what it always allows
            return Err("mmap failed".into());
            // coverage: on
        }
        let bytes = std::slice::from_raw_parts_mut(map as *mut u8, size as usize);
        for y in 0..if drawn { H } else { 0 } {
            for x in 0..W {
                let i = (y * stride + x * 4) as usize;
                bytes[i..i + 4].copy_from_slice(&pattern(x, y));
            }
        }
        libc::munmap(map, size as usize);
        if libc::fcntl(memfd.as_raw_fd(), libc::F_ADD_SEALS, libc::F_SEAL_SHRINK) != 0 {
            // coverage: off, the system refuses what it always allows
            return Err("F_SEAL_SHRINK failed".into());
            // coverage: on
        }

        let dev = libc::open(c"/dev/udmabuf".as_ptr(), libc::O_RDWR | libc::O_CLOEXEC);
        if dev < 0 {
            // coverage: off, only a computer without udmabuf
            return Err(format!("/dev/udmabuf: {}", std::io::Error::last_os_error()));
            // coverage: on
        }
        let dev = OwnedFd::from_raw_fd(dev);
        let create = UdmabufCreate { memfd: memfd.as_raw_fd() as u32, flags: UDMABUF_FLAGS_CLOEXEC, offset: 0, size };
        let buf = libc::ioctl(dev.as_raw_fd(), UDMABUF_CREATE, &create);
        if buf < 0 {
            // coverage: off, the system refuses what it always allows
            return Err(format!("UDMABUF_CREATE: {}", std::io::Error::last_os_error()));
            // coverage: on
        }
        Ok((OwnedFd::from_raw_fd(buf), stride))
    }
}

fn check(name: &str, mismatches: usize) -> bool {
    if mismatches == 0 {
        println!("PASS {name}");
        true
    } else {
        // coverage: off, only a broken driver draws other pixels
        println!("FAIL {name}: {mismatches} pixels differ");
        false
        // coverage: on
    }
}

pub fn run() -> ExitCode {
    if gtk::init().is_err() {
        println!("FAIL no display (run inside a Wayland session)");
        return ExitCode::FAILURE;
    }
    let display = gdk::Display::default().expect("display");
    println!("display: {}", display.name());

    let mut blitter = match Blitter::new(&display) {
        Ok(b) => b,
        Err(e) => {
            println!("FAIL blitter: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("GL renderer: {}", blitter.renderer);

    let (buf, stride) = match make_udmabuf(true) {
        Ok(b) => b,
        Err(e) => {
            // coverage: off, only a computer without udmabuf
            println!("FAIL udmabuf: {e}");
            return ExitCode::FAILURE;
            // coverage: on
        }
    };
    let planes = [InPlane { fd: buf.as_raw_fd(), stride, offset: 0 }];
    let frame =
        InFrame { width: W, height: H, fourcc: DRM_FORMAT_ARGB8888, modifier: DRM_FORMAT_MOD_LINEAR, planes: &planes };

    let mut ok = true;
    // Several frames: buffer reuse and the busy/release bookkeeping.
    let mut textures = Vec::new();
    for round in 0..MAX_TARGETS + 2 {
        match blitter.copy(&display, &frame, round == 1) {
            Ok(Some((texture, index, _))) => {
                if round == 0 {
                    let (fourcc, modifier, n) = blitter.target_info(index);
                    let f = fourcc.to_le_bytes();
                    println!(
                        "exported buffer: fourcc {}{}{}{} modifier {modifier:#x} planes {n}",
                        f[0] as char, f[1] as char, f[2] as char, f[3] as char
                    );
                    let rgba = blitter.read_back(index);
                    let bad = (0..H)
                        .flat_map(|y| (0..W).map(move |x| (x, y)))
                        .filter(|&(x, y)| {
                            let [b, g, r, a] = pattern(x, y);
                            let i = ((y * W + x) * 4) as usize;
                            rgba[i..i + 4] != [r, g, b, a]
                        })
                        .count();
                    ok &= check("GPU blit (glReadPixels of our buffer)", bad);

                    let mut downloaded = vec![0u8; (W * H * 4) as usize];
                    texture.download(&mut downloaded, (W * 4) as usize);
                    let bad = (0..H)
                        .flat_map(|y| (0..W).map(move |x| (x, y)))
                        .filter(|&(x, y)| {
                            let i = ((y * W + x) * 4) as usize;
                            downloaded[i..i + 4] != pattern(x, y)
                        })
                        .count();
                    ok &= check("GTK imports our dmabuf (GdkTexture download)", bad);
                }
                textures.push(texture);
            }
            Ok(None) => {
                // Expected once all buffers are held by `textures`.
                println!("round {round}: all buffers busy, frame dropped (expected after {MAX_TARGETS})");
                ok &= check("pool limit", if round == MAX_TARGETS { 0 } else { 1 });
            }
            Err(e) => {
                // coverage: off, only a broken driver fails to copy
                println!("FAIL copy round {round}: {e}");
                return ExitCode::FAILURE;
                // coverage: on
            }
        }
        if round == MAX_TARGETS {
            // Release everything; the next copy must find a free buffer again.
            textures.clear();
        }
    }
    ok &= check("buffers reused after release", if textures.len() == 1 { 0 } else { 1 });

    if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
