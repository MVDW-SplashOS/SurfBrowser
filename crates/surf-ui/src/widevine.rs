//! Widevine, the module that plays protected video (streaming services).
//!
//! Chromium downloads it by itself into the profile (`WidevineCdm/`) and
//! names the version to use in a hint file. On Linux it is loaded only at
//! start-up, before the sandbox closes: one that arrives during a session
//! (on a new profile, about a minute after the first start) works only
//! after a restart. Chrome hides this by shipping it; we may not (its
//! licence forbids redistributing it). So: watch the hint file, and when it
//! names a different module than at start-up, ask for a restart.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gtk::glib;

const HINT: &str = "WidevineCdm/latest-component-updated-widevine-cdm";
/// How often the hint file is read until it changes (a small file, once).
const EVERY: Duration = Duration::from_secs(30);

#[derive(Default)]
struct State {
    restart: Cell<bool>,
    listeners: RefCell<Vec<Rc<dyn Fn()>>>,
}

thread_local! {
    static STATE: Rc<State> = Rc::default();
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// At start-up, with the engine's profile folder.
pub fn init(profile: &Path) {
    watch(profile.join(HINT), EVERY);
}

fn watch(path: PathBuf, every: Duration) {
    let at_start = read(&path);
    glib::timeout_add_local(every, move || {
        if !arrived(at_start.as_deref(), read(&path).as_deref()) {
            return glib::ControlFlow::Continue;
        }
        log::info!("Widevine installed or updated: protected video plays after a restart");
        restart();
        glib::ControlFlow::Break
    });
}

/// The hint file names a module, and not the one loaded at start-up.
fn arrived(at_start: Option<&str>, now: Option<&str>) -> bool {
    now.is_some() && now != at_start
}

fn restart() {
    set(true);
}

/// The user closed the banner.
pub(crate) fn restart_later() {
    set(false);
}

fn set(restart: bool) {
    let s = STATE.with(Rc::clone);
    s.restart.set(restart);
    let listeners: Vec<_> = s.listeners.borrow().clone();
    for f in listeners {
        f();
    }
}

/// A new Widevine is waiting for a restart (and the user did not close the
/// banner).
pub fn restart_needed() -> bool {
    STATE.with(|s| s.restart.get())
}

/// `f` runs when a restart becomes needed, and when the user puts it off.
pub fn connect_changed(f: impl Fn() + 'static) {
    STATE.with(|s| s.listeners.borrow_mut().push(Rc::new(f)));
}

#[cfg(test)]
mod tests {
    use super::*;

    // No main loop here: timeouts go to the process-wide default context,
    // and iterating it from a test thread would run other tests' sources.
    #[test]
    fn asks_for_restart_when_a_new_module_arrives() {
        let a = r#"{"Path":"/p/WidevineCdm/4.10.3112.0"}"#;
        let b = r#"{"Path":"/p/WidevineCdm/4.10.3200.0"}"#;
        assert!(!arrived(None, None));
        assert!(arrived(None, Some(a)), "first download");
        assert!(!arrived(Some(a), Some(a)), "the one loaded at start-up");
        assert!(arrived(Some(a), Some(b)), "an update");
        assert!(!arrived(Some(a), None), "removed: nothing new to load");

        let fired = Rc::new(Cell::new(false));
        connect_changed({
            let fired = fired.clone();
            move || fired.set(true)
        });
        assert!(!restart_needed());
        restart();
        assert!(restart_needed() && fired.replace(false));
        restart_later();
        assert!(!restart_needed() && fired.get());
    }
}
