//! Work beside the windows: again after some time, or on a thread.

use gtk::glib;

/// `seconds`, or in tests what SURF_TEST_EVERY says: nobody waits an hour
/// there. Not in release builds.
fn wait(seconds: u32) -> u32 {
    let hurry = std::env::var("SURF_TEST_EVERY").ok().filter(|_| cfg!(debug_assertions));
    hurry.and_then(|s| s.parse().ok()).unwrap_or(seconds)
}

/// Runs `f` every so many seconds, for as long as Surf runs.
pub fn every(seconds: u32, f: impl Fn() + 'static) {
    glib::timeout_add_seconds_local(wait(seconds), move || {
        f();
        glib::ControlFlow::Continue
    });
}

/// Runs `f` once, so many seconds from now.
pub fn after(seconds: u32, f: impl FnOnce() + 'static) {
    glib::timeout_add_seconds_local_once(wait(seconds), f);
}

/// Runs `f` on a thread named `name`. False: there was none to be had.
pub fn thread(name: &str, f: impl FnOnce() + Send + 'static) -> bool {
    let spawned = std::thread::Builder::new().name(name.into()).spawn(f);
    // coverage: off, the system refuses what it always allows
    if let Err(e) = &spawned {
        log::warn!("{name}: cannot start: {e}");
    }
    // coverage: on
    spawned.is_ok()
}
