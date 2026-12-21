//! Memory saver, as Chrome's: a tab not shown for a while (Settings →
//! Performance) is put to sleep. The engine unloads its page and keeps its
//! history; showing the tab loads the page again. Tabs playing sound stay
//! awake, and so does each window's tab in front.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::glib;
use gtk::prelude::*;
use surf_engine::WebView;

type HiddenSince = Rc<Cell<Option<Instant>>>;

thread_local! {
    static VIEWS: RefCell<Vec<(glib::WeakRef<WebView>, HiddenSince)>> = const { RefCell::new(Vec::new()) };
    static STARTED: Cell<bool> = const { Cell::new(false) };
}

/// SURF_MEMORY_SAVER_SECONDS: the time a tab is hidden before it sleeps,
/// in place of the setting (for tests).
fn wait() -> Option<Duration> {
    match std::env::var("SURF_MEMORY_SAVER_SECONDS").ok().and_then(|s| s.parse::<u64>().ok()) {
        Some(0) => None,
        Some(s) => Some(Duration::from_secs(s)),
        None => crate::prefs::Prefs::load().memory_saver(),
    }
}

/// Whether a tab hidden since `since` is due to sleep.
fn due(since: Option<Instant>, now: Instant, wait: Duration) -> bool {
    since.is_some_and(|s| now.duration_since(s) >= wait)
}

/// Follows a tab's page: when it is hidden, and for how long.
pub fn watch(view: &WebView) {
    let since: HiddenSince = Rc::new(Cell::new((!view.is_mapped()).then(Instant::now)));
    let s = since.clone();
    view.connect_map(move |_| s.set(None));
    let s = since.clone();
    view.connect_unmap(move |_| s.set(Some(Instant::now())));
    VIEWS.with_borrow_mut(|v| {
        v.retain(|(w, _)| w.upgrade().is_some());
        v.push((view.downgrade(), since));
    });
    if !STARTED.replace(true) {
        let every = wait().map_or(Duration::from_secs(60), |w| w.min(Duration::from_secs(60)) / 2);
        glib::timeout_add_local(every.max(Duration::from_secs(1)), || {
            tick();
            glib::ControlFlow::Continue
        });
    }
}

fn tick() {
    let Some(wait) = wait() else { return };
    let now = Instant::now();
    let views: Vec<_> = VIEWS.with_borrow(|v| v.iter().filter_map(|(w, s)| Some((w.upgrade()?, s.clone()))).collect());
    for (view, since) in views {
        if !due(since.get(), now, wait) || view.is_mapped() || view.is_playing_audio() {
            continue;
        }
        // once until it is shown again
        since.set(None);
        if view.discard() {
            log::info!("memory saver: put a tab to sleep ({})", view.uri());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleeps_when_due() {
        let now = Instant::now();
        let wait = Duration::from_secs(60);
        assert!(!due(None, now, wait));
        assert!(!due(Some(now), now, wait));
        assert!(due(Some(now - Duration::from_secs(61)), now, wait));
    }
}
