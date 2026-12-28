//! The thread that looks for a new version now and then.

use std::io;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use super::{AppUpdateState, AppUpdater};

const MINUTE: Duration = Duration::from_secs(60);
const NORMAL: Duration = Duration::from_secs(12 * 60 * 60);
/// The waits of Windows stand still while the computer sleeps, so the real clock is looked at
/// again after this time.
const LONGEST: Duration = Duration::from_secs(60 * 60);
/// Between two messages about the bytes of a download.
const PROGRESS: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(super) struct Watch {
    wishes: Mutex<Wishes>,
    changed: Condvar,
}

#[derive(Default)]
struct Wishes {
    automatic: bool,
    asked: bool,
    closed: bool,
}

/// The last check, and how many failed one after the other.
#[derive(Clone, Copy)]
struct Last {
    at: SystemTime,
    failures: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Check {
    Due,
    /// The user wants it.
    Asked,
}

impl Last {
    fn left(self, now: SystemTime) -> Duration {
        let wait = match self.failures {
            1 => MINUTE,
            2 => 5 * MINUTE,
            3 => 30 * MINUTE,
            _ => NORMAL,
        };
        // A clock that was set back ends the wait, or it could last for years.
        now.duration_since(self.at)
            .map_or(Duration::ZERO, |passed| wait.saturating_sub(passed))
    }
}

impl Watch {
    fn wish(&self, change: impl FnOnce(&mut Wishes)) {
        change(&mut self.wishes.lock().unwrap_or_else(PoisonError::into_inner));
        self.changed.notify_all();
    }

    /// Returns when it is time for a check, or None when the app closes.
    fn wait(&self, last: Option<Last>) -> Option<Check> {
        let mut wishes = self.wishes.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if wishes.closed {
                return None;
            }
            let left = last.map_or(Duration::ZERO, |last| last.left(SystemTime::now()));
            if std::mem::take(&mut wishes.asked) {
                return Some(Check::Asked);
            }
            if wishes.automatic && left.is_zero() {
                return Some(Check::Due);
            }
            let limit = if wishes.automatic { left } else { LONGEST };
            let waited = self.changed.wait_timeout(wishes, limit.min(LONGEST));
            wishes = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

impl AppUpdater {
    /// Starts the thread that checks now, every 12 hours and when asked. To be called once.
    /// `tell` is called on that thread, with each state in turn.
    pub fn keep_current(
        self: &Arc<Self>,
        automatic: bool,
        tell: impl Fn(AppUpdateState) + Send + 'static,
    ) -> io::Result<()> {
        self.set_automatic(automatic);
        let updater = self.clone();
        thread::Builder::new()
            .name("app-update".into())
            .spawn(move || updater.run(tell))?;
        Ok(())
    }

    /// Off: it checks only when asked.
    pub fn set_automatic(&self, on: bool) {
        self.watch.wish(|wishes| wishes.automatic = on);
    }

    /// Checks at once, also when automatic updates are off, and takes a version too that did not
    /// start before.
    pub fn ask(&self) {
        self.watch.wish(|wishes| wishes.asked = true);
    }

    /// Ends the thread and its download, without waiting for them.
    pub fn close(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.watch.wish(|wishes| wishes.closed = true);
    }

    fn run(&self, tell: impl Fn(AppUpdateState)) {
        // From an earlier time. It is there without a network too.
        if let Some(update) = self.ready() {
            tell(AppUpdateState::Ready(update));
        }
        let mut last: Option<Last> = None;
        while let Some(check) = self.watch.wait(last) {
            let mut told: Option<Instant> = None;
            let result = self.check_and_tell(check == Check::Asked, |done, total| {
                if told.is_none_or(|told| told.elapsed() >= PROGRESS) {
                    told = Some(Instant::now());
                    tell(AppUpdateState::Downloading { done, total });
                }
            });
            if self.is_closed() {
                return;
            }
            let failures = match result {
                Ok(_) => 0,
                Err(_) => last.map_or(0, |last| last.failures) + 1,
            };
            last = Some(Last {
                at: SystemTime::now(),
                failures,
            });
            tell(match result {
                Ok(None) => AppUpdateState::Same,
                Ok(Some(update)) => AppUpdateState::Ready(update),
                // A failed check does not take away the update that is here already.
                Err(error) => match self.ready() {
                    Some(update) => AppUpdateState::Ready(update),
                    None => AppUpdateState::Failed(format!("Couldn't update Blinksave: {error}")),
                },
            });
        }
    }
}
