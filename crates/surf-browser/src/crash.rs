//! What Surf leaves behind when it crashes, and the question whether that
//! may be sent.
//!
//! From the AppImage, SplashReport's `splash-report app` starts Surf
//! (packaging/appimage/AppRun) and names a file in `SPLASH_REPORT_FILE`. A
//! crash writes where it happened there: distributions other than SplashOS
//! mostly keep no core dumps, so nothing else would know. Then
//! `surf-browser --crash-report=FILE` shows the report, and only "Send
//! Report" sends it. On SplashOS the system does all of this.
//!
//! Only the browser's own process: a page that crashes shows an error page.

use std::cell::Cell;
use std::io::Write;
use std::os::fd::IntoRawFd;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use adw::prelude::*;
use gtk::glib;

const FILE: &str = "SPLASH_REPORT_FILE";
const SIGNALS: [i32; 7] =
    [libc::SIGILL, libc::SIGTRAP, libc::SIGABRT, libc::SIGBUS, libc::SIGFPE, libc::SIGSEGV, libc::SIGSYS];

/// The file, open for the process's life (-1: nobody asked).
static FD: AtomicI32 = AtomicI32::new(-1);
/// What it runs on, written with every crash (made in advance: a signal
/// handler cannot).
static ABOUT: OnceLock<String> = OnceLock::new();
static WRITING: AtomicBool = AtomicBool::new(false);

/// Leaves a report from now on, when asked to.
pub fn watch() {
    let Some(path) = std::env::var_os(FILE) else { return };
    let Ok(file) = std::fs::File::create(&path) else { return };
    FD.store(file.into_raw_fd(), Ordering::Relaxed);
    let env = |key: &str| std::env::var(key).unwrap_or_else(|_| "?".into());
    let _ = ABOUT.set(format!(
        "session: {}, desktop: {}, GTK {}.{}.{}\n",
        env("XDG_SESSION_TYPE"),
        env("XDG_CURRENT_DESKTOP"),
        gtk::major_version(),
        gtk::minor_version(),
        gtk::micro_version(),
    ));
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        before(info);
        panicked(FD.load(Ordering::Relaxed), info.location(), &info.to_string());
    }));
    catch_signals();
}

/// Chromium sets every signal back to its default when it starts: call this
/// again after that.
pub fn catch_signals() {
    if FD.load(Ordering::Relaxed) < 0 {
        return;
    }
    // a stack of its own: the usual one may be what ran out
    let stack = vec![0u8; 256 * 1024].leak();
    let handler = crashed as extern "C" fn(i32, *mut libc::siginfo_t, *mut libc::c_void);
    // SAFETY: the stack is never freed; the handler does only what a signal
    // handler may. The first `backtrace` loads a library, which it may not.
    unsafe {
        let stack = libc::stack_t { ss_sp: stack.as_mut_ptr().cast(), ss_flags: 0, ss_size: stack.len() };
        libc::sigaltstack(&stack, std::ptr::null_mut());
        libc::backtrace([std::ptr::null_mut(); 1].as_mut_ptr(), 1);
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = handler as libc::sighandler_t;
        action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
        for signal in SIGNALS {
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
}

extern "C" fn crashed(signal: i32, _info: *mut libc::siginfo_t, _context: *mut libc::c_void) {
    // SAFETY: only async-signal-safe calls (backtrace is, once loaded), on a
    // descriptor that stays open; `WRITING` keeps other threads out
    unsafe {
        if WRITING.swap(true, Ordering::Relaxed) {
            // another thread crashed as well, and is still writing
            libc::sleep(5);
        }
        let fd = FD.load(Ordering::Relaxed);
        // (a panic ends in SIGABRT: what it wrote stays)
        if signal != libc::SIGABRT {
            libc::ftruncate(fd, 0);
            libc::lseek(fd, 0, libc::SEEK_SET);
        }
        if let Some(about) = ABOUT.get() {
            libc::write(fd, about.as_ptr().cast(), about.len());
        }
        let mut frames = [std::ptr::null_mut(); 64];
        let n = libc::backtrace(frames.as_mut_ptr(), frames.len() as i32);
        // (without this function and the kernel's way into it)
        if n > 2 {
            libc::backtrace_symbols_fd(frames.as_ptr().add(2), n - 2, fd);
        }
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
}

/// A panic: what it says, instead of what an earlier one (of a thread that
/// was not missed) wrote.
fn panicked(fd: i32, at: Option<&std::panic::Location>, message: &str) {
    use std::os::fd::FromRawFd;
    // SAFETY: open for the process's life, and not closed here
    let mut file = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(fd) });
    let at = at.map(|l| l.to_string()).unwrap_or_default();
    let _ = file.set_len(0);
    let _ = std::io::Seek::rewind(&mut *file);
    let trace = std::backtrace::Backtrace::force_capture();
    let _ = write!(file, "reason: panicked at {at}\n{message}\n{trace}\n");
}

/// Runs Surf; when it panics outside GTK, that too is a crash.
pub fn guarded(run: impl FnOnce() -> ExitCode) -> ExitCode {
    let run = std::panic::AssertUnwindSafe(run);
    std::panic::catch_unwind(run).unwrap_or_else(|panic| {
        if FD.load(Ordering::Relaxed) >= 0 {
            super::finish_log();
            std::process::abort();
        }
        std::panic::resume_unwind(panic)
    })
}

/// `surf-browser --crash-report=FILE`: shows FILE. Success: send it.
pub fn ask(file: &str) -> ExitCode {
    let report = match std::fs::read(file) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) => {
            eprintln!("{file}: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(e) = adw::init() {
        eprintln!("cannot start GTK: {e}");
        return ExitCode::FAILURE;
    }
    let text = gtk::TextView::builder()
        .editable(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(12)
        .bottom_margin(12)
        .left_margin(12)
        .right_margin(12)
        .build();
    text.buffer().set_text(&report);
    text.update_property(&[gtk::accessible::Property::Label("The report")]);
    let scrolled = gtk::ScrolledWindow::builder()
        .child(&text)
        .width_request(460)
        .height_request(240)
        .css_classes(["card"])
        .build();
    let dialog = adw::AlertDialog::builder()
        .heading("Surf Stopped Unexpectedly")
        .body(
            "You can send this report to the makers of Surf, so that they can fix it. This is all that is sent, \
             to diagnostics.splashos.com.",
        )
        .extra_child(&scrolled)
        .build();
    dialog.add_responses(&[("no", "_Don’t Send"), ("send", "_Send Report")]);
    dialog.set_response_appearance("send", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("send"));
    dialog.set_close_response("no");
    let main = glib::MainLoop::new(None, false);
    let send = Rc::new(Cell::new(false));
    let (m, s) = (main.clone(), send.clone());
    dialog.connect_response(None, move |_, response| {
        s.set(response == "send");
        m.quit();
    });
    dialog.present(None::<&gtk::Widget>);
    main.run();
    if send.get() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_panic_is_what_is_left() {
        let path = std::env::temp_dir().join(format!("surf-crash-{}", std::process::id()));
        let fd = std::fs::File::create(&path).unwrap().into_raw_fd();
        let here = std::panic::Location::caller();
        panicked(fd, Some(here), &"an earlier one, and a long one ".repeat(1000));
        panicked(fd, Some(here), "it went wrong");
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(path);
        assert!(text.starts_with(&format!("reason: panicked at {here}\nit went wrong\n")), "{text}");
        assert!(!text.contains("earlier"));
    }

    #[test]
    fn unwatched() {
        assert_eq!(guarded(|| ExitCode::SUCCESS), ExitCode::SUCCESS);
        let caught = std::panic::catch_unwind(|| guarded(|| panic!("on purpose")));
        assert!(caught.is_err(), "it goes on as it did");
        catch_signals();
    }
}
