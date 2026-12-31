//! Runs CEF's message loop work on the GTK main loop (external message pump).
//!
//! CEF asks for work through OnScheduleMessagePumpWork, from any thread. We
//! hop to the GTK main context and run `do_message_loop_work` there, so the
//! CEF UI thread *is* the GTK main thread and every handler can touch widgets.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use gtk::glib;

/// cefclient never waits longer than this between work calls.
const MAX_DELAY: Duration = Duration::from_millis(1000 / 30);

/// `do_message_loop_work` returns after this long even when there is more to
/// do (`MessagePumpExternal` in CEF's browser_message_loop.cc), and neither
/// it nor Chromium says so: Chromium takes the pump to be going on.
const SLICE: Duration = Duration::from_millis(10);

thread_local! {
    /// The next work call, and when it is due.
    static SCHEDULED: RefCell<Option<(Instant, glib::SourceId)>> = const { RefCell::new(None) };
    static HEARTBEAT: RefCell<Option<glib::SourceId>> = const { RefCell::new(None) };
    static IN_WORK: Cell<bool> = const { Cell::new(false) };
}

/// Called by CEF from any thread.
pub fn request(delay_ms: i64) {
    glib::MainContext::default().invoke(move || schedule(delay_ms));
}

fn schedule(delay_ms: i64) {
    let delay = Duration::from_millis(delay_ms.max(0) as u64).min(MAX_DELAY);
    let due = Instant::now() + delay;
    SCHEDULED.with_borrow_mut(|slot| {
        // work that is wanted sooner is not put off by what can wait
        if slot.as_ref().is_some_and(|(at, _)| *at <= due) {
            return;
        }
        if let Some((_, id)) = slot.take() {
            id.remove();
        }
        let source =
            if delay.is_zero() { glib::idle_add_local_once(fire) } else { glib::timeout_add_local_once(delay, fire) };
        *slot = Some((due, source));
    });
}

fn fire() {
    SCHEDULED.with_borrow_mut(|slot| slot.take());
    work();
}

fn work() {
    if IN_WORK.replace(true) {
        return;
    }
    let start = Instant::now();
    cef::do_message_loop_work();
    IN_WORK.set(false);
    // It ran out of time, so there may be more. Left to the next heartbeat,
    // Chromium's main thread had at most a third of a processor core: with
    // more to do than that, pages did not load for minutes. (As an idle
    // source: input and drawing go first.)
    if start.elapsed() >= SLICE {
        schedule(0);
    }
}

/// Safety net: also do work at least every MAX_DELAY.
pub fn start() {
    let id = glib::timeout_add_local(MAX_DELAY, || {
        work();
        glib::ControlFlow::Continue
    });
    HEARTBEAT.with_borrow_mut(|slot| *slot = Some(id));
}

pub fn stop() {
    HEARTBEAT.with_borrow_mut(|slot| {
        if let Some(id) = slot.take() {
            id.remove();
        }
    });
    SCHEDULED.with_borrow_mut(|slot| {
        if let Some((_, id)) = slot.take() {
            id.remove();
        }
    });
}
