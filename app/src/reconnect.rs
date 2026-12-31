//! Getting back online: when to try the server again after it could not be
//! reached, and one way for any part of the app to say that a request to the
//! server failed (the main view then asks the server once whether it is still
//! there).

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

/// How long to wait before attempt `attempt` after a failed one (0 is the
/// first): 5 s, 15 s, 30 s, 60 s, then every 2 minutes.
pub(crate) fn retry_delay(attempt: u32) -> Duration {
    Duration::from_secs(match attempt {
        0 => 5,
        1 => 15,
        2 => 30,
        3 => 60,
        _ => 120,
    })
}

/// Lets something happen at most once per `gap`.
#[derive(Default)]
pub struct Gate {
    last: Option<Instant>,
}

impl Gate {
    /// True, and remembers `now`, unless the last time was less than `gap` ago.
    pub(crate) fn allow(&mut self, now: Instant, gap: Duration) -> bool {
        if self
            .last
            .is_some_and(|last| now.saturating_duration_since(last) < gap)
        {
            return false;
        }
        self.last = Some(now);
        true
    }
}

thread_local! {
    static ON_FAILURE: RefCell<Option<Box<dyn Fn()>>> = RefCell::new(None);
    static ON_WAKE: RefCell<Option<Box<dyn Fn()>>> = RefCell::new(None);
    static ON_LOST: RefCell<Option<Box<dyn Fn()>>> = RefCell::new(None);
    static OFFLINE: Cell<bool> = const { Cell::new(false) };
    static OFFLINE_WATCHERS: RefCell<Vec<OfflineWatcher>> = const { RefCell::new(Vec::new()) };
}

/// Hears whether the app is offline; false: no longer wanted.
type OfflineWatcher = Box<dyn Fn(bool) -> bool>;

/// Whether the main view shows the offline state now (set by it).
pub(crate) fn set_offline(offline: bool) {
    if OFFLINE.with(|o| o.replace(offline)) == offline {
        return;
    }
    // Taken out while they run, so one may add another.
    let watchers = OFFLINE_WATCHERS.with(|w| std::mem::take(&mut *w.borrow_mut()));
    let kept: Vec<OfflineWatcher> = watchers.into_iter().filter(|w| w(offline)).collect();
    OFFLINE_WATCHERS.with(|w| {
        let mut w = w.borrow_mut();
        let added = std::mem::take(&mut *w);
        *w = kept;
        w.extend(added);
    });
}

/// `watcher` hears every change of is_offline() until it returns false
/// (pages that offer what needs the server: playlist editing).
pub(crate) fn watch_offline(watcher: impl Fn(bool) -> bool + 'static) {
    OFFLINE_WATCHERS.with(|w| w.borrow_mut().push(Box::new(watcher)));
}

/// True while the server cannot be reached: playing waits for it.
pub(crate) fn is_offline() -> bool {
    OFFLINE.with(Cell::get)
}

/// Who hears that something wanted the server while offline (the main view,
/// which then tries to connect, unless it did lately).
pub(crate) fn set_wake_handler(handler: impl Fn() + 'static) {
    ON_WAKE.with(|h| h.replace(Some(Box::new(handler))));
}

/// Something wanted the server while offline (Play, a track).
pub(crate) fn wake() {
    ON_WAKE.with(|h| {
        if let Some(handler) = h.borrow().as_ref() {
            handler();
        }
    });
}

/// Who hears about failed requests: the main view, which checks the connection.
pub(crate) fn set_failure_handler(handler: impl Fn() + 'static) {
    ON_FAILURE.with(|h| h.replace(Some(Box::new(handler))));
}

/// A request to the server failed (an album page, a stream): the connection
/// may be gone.
pub(crate) fn request_failed() {
    ON_FAILURE.with(|h| {
        if let Some(handler) = h.borrow().as_ref() {
            handler();
        }
    });
}

/// Who hears that the server could not be reached at all (the main view,
/// which then asks it at once, however lately it did).
pub(crate) fn set_lost_handler(handler: impl Fn() + 'static) {
    ON_LOST.with(|h| h.replace(Some(Box::new(handler))));
}

/// A request to the server failed with `e`. A refused login too makes the main
/// view ask the server, at once: that leads to the login page.
pub(crate) fn answer_failed(e: &subsonic::Error) {
    if matches!(e, subsonic::Error::WrongCredentials) {
        server_lost();
    } else if e.is_connection() {
        request_failed();
    }
}

/// The player asked the server after a failed stream, and got no answer.
pub(crate) fn server_lost() {
    ON_LOST.with(|h| {
        if let Some(handler) = h.borrow().as_ref() {
            handler();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_come_after_5_15_30_and_60_seconds_then_every_two_minutes() {
        let delays: Vec<u64> = (0..7).map(|n| retry_delay(n).as_secs()).collect();
        assert_eq!(delays, [5, 15, 30, 60, 120, 120, 120]);
        assert_eq!(retry_delay(u32::MAX).as_secs(), 120);
    }

    #[test]
    fn a_gate_lets_one_through_then_waits_for_the_gap() {
        let mut gate = Gate::default();
        let start = Instant::now();
        let gap = Duration::from_secs(10);
        assert!(gate.allow(start, gap));
        assert!(!gate.allow(start + Duration::from_secs(9), gap));
        assert!(gate.allow(start + Duration::from_secs(10), gap));
        // Counted from the last time it let one through.
        assert!(!gate.allow(start + Duration::from_secs(15), gap));
        assert!(gate.allow(start + Duration::from_secs(20), gap));
    }

    #[test]
    fn the_offline_state_is_kept_and_a_wake_reaches_the_handler() {
        assert!(!is_offline());
        set_offline(true);
        assert!(is_offline());
        set_offline(false);
        assert!(!is_offline());
        let woken = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = woken.clone();
        set_wake_handler(move || seen.set(seen.get() + 1));
        wake();
        assert_eq!(woken.get(), 1);
    }

    #[test]
    fn a_failed_request_reaches_the_handler() {
        let count = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = count.clone();
        set_failure_handler(move || seen.set(seen.get() + 1));
        request_failed();
        request_failed();
        assert_eq!(count.get(), 2);
        let lost = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = lost.clone();
        set_lost_handler(move || seen.set(seen.get() + 1));
        server_lost();
        assert_eq!((count.get(), lost.get()), (2, 1));
    }
}
