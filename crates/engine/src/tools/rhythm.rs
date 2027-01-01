//! When the tools are looked at.

use std::ffi::c_void;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::IpHelper::{
    CancelMibChangeNotify2, MIB_NOTIFICATION_TYPE, MIB_UNICASTIPADDRESS_ROW, MibDeleteInstance,
    NotifyUnicastIpAddressChange,
};
use windows::Win32::Networking::WinSock::AF_UNSPEC;

use super::{Tool, Why};

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(60 * 60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const NORMAL: Duration = Duration::from_secs(12 * 60 * 60);

/// What the decision about one tool rests on.
#[derive(Clone, Copy, Debug)]
pub(super) struct Look {
    pub missing: bool,
    /// The last check failed, or another channel was chosen since.
    pub again: bool,
    /// The last check that worked.
    pub checked: SystemTime,
    /// When the active copy was installed.
    pub made: SystemTime,
}

impl Look {
    fn left(&self, tool: Tool, now: SystemTime) -> Duration {
        match tool {
            Tool::YtDlp => left(self.checked, NORMAL, now),
            Tool::Deno | Tool::GalleryDl => left(self.checked, DAY, now),
            Tool::Ffmpeg => left(self.made, 30 * DAY, now).max(left(self.checked, DAY, now)),
        }
    }

    pub fn is_wanted(&self, tool: Tool, why: Why, automatic: bool, now: SystemTime) -> bool {
        let due = || self.again || self.left(tool, now).is_zero();
        if self.missing {
            return true;
        }
        match why {
            // ffmpeg is built anew each day, which is no reason to fetch 100 MB at each click.
            Why::Asked => tool != Tool::Ffmpeg || due(),
            _ if !automatic => false,
            Why::JobFailed => matches!(tool, Tool::YtDlp | Tool::GalleryDl),
            Why::Start => tool == Tool::YtDlp || due(),
            Why::Timer => due(),
        }
    }
}

/// Checks that failed one after the other.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Failures(Option<(u32, SystemTime)>);

impl Failures {
    pub fn add(&mut self, why: Why, now: SystemTime) {
        let before = self.0.map_or(0, |(count, _)| count);
        // Someone who clicks a few times while offline does not use up the short waits.
        let count = match why {
            Why::Start | Why::Timer => before + 1,
            Why::Asked | Why::JobFailed => before.max(1),
        };
        self.0 = Some((count, now));
    }

    pub fn clear(&mut self) {
        self.0 = None;
    }

    pub fn any(&self) -> bool {
        self.0.is_some()
    }

    /// How long until the next check by the clock. None: nothing to wait for.
    pub fn next(
        &self,
        looks: &[(Tool, Look)],
        automatic: bool,
        now: SystemTime,
    ) -> Option<Duration> {
        if let Some((count, at)) = self.0 {
            let wait = match count {
                1 => MINUTE,
                2 => 5 * MINUTE,
                3 => 30 * MINUTE,
                // Without a tool the app is of no use, so it does not rest for half a day.
                _ if looks.iter().any(|(_, look)| look.missing) => 30 * MINUTE,
                _ => NORMAL,
            };
            return Some(left(at, wait, now));
        }
        looks
            .iter()
            .filter(|(_, look)| look.missing || automatic)
            .map(|(tool, look)| {
                if look.missing || look.again {
                    Duration::ZERO
                } else {
                    look.left(*tool, now)
                }
            })
            .min()
    }
}

/// What is left of a wait. A clock that was set back ends it, or it could last for years.
fn left(since: SystemTime, wait: Duration, now: SystemTime) -> Duration {
    now.duration_since(since)
        .map_or(Duration::ZERO, |passed| wait.saturating_sub(passed))
}

/// Wakes the thread that waits for the next check.
#[derive(Default)]
pub(super) struct Bell {
    rung: Mutex<Rung>,
    changed: Condvar,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Rung {
    pub closed: bool,
    /// Something was set differently, so the wait has to be counted anew.
    settings: bool,
    pub network: bool,
}

impl Bell {
    pub fn close(&self) {
        self.ring(|rung| rung.closed = true);
    }

    pub fn settings(&self) {
        self.ring(|rung| rung.settings = true);
    }

    fn ring(&self, how: impl FnOnce(&mut Rung)) {
        how(&mut self.rung.lock().unwrap_or_else(PoisonError::into_inner));
        self.changed.notify_all();
    }

    /// Never longer than an hour: the waits of Windows stand still while the computer sleeps, and
    /// the real clock has to be looked at again.
    pub fn wait(&self, limit: Option<Duration>) -> Rung {
        let rung = self.rung.lock().unwrap_or_else(PoisonError::into_inner);
        let limit = limit.unwrap_or(HOUR).min(HOUR);
        let quiet = |rung: &mut Rung| !(rung.closed || rung.settings || rung.network);
        let (mut rung, _) = self
            .changed
            .wait_timeout_while(rung, limit, quiet)
            .unwrap_or_else(PoisonError::into_inner);
        let heard = *rung;
        *rung = Rung {
            closed: heard.closed,
            ..Rung::default()
        };
        heard
    }
}

/// Rings the bell when the computer gets a network address, for as long as it lives.
pub(super) struct NetworkWatch {
    handle: HANDLE,
    _bell: Arc<Bell>,
}

impl NetworkWatch {
    /// None if Windows refuses; then only the clock counts.
    pub fn start(bell: Arc<Bell>) -> Option<NetworkWatch> {
        let mut handle = HANDLE::default();
        // SAFETY: the bell lives until the watch is cancelled in `drop`.
        let answer = unsafe {
            NotifyUnicastIpAddressChange(
                AF_UNSPEC,
                Some(address_changed),
                Some(Arc::as_ptr(&bell).cast()),
                false,
                &mut handle,
            )
        };
        answer.is_ok().then_some(NetworkWatch {
            handle,
            _bell: bell,
        })
    }
}

impl Drop for NetworkWatch {
    fn drop(&mut self) {
        // It waits for calls that are running, so none can reach the bell afterwards.
        // SAFETY: the handle comes from `NotifyUnicastIpAddressChange` and is cancelled once.
        let _ = unsafe { CancelMibChangeNotify2(self.handle) };
    }
}

unsafe extern "system" fn address_changed(
    bell: *const c_void,
    _row: *const MIB_UNICASTIPADDRESS_ROW,
    kind: MIB_NOTIFICATION_TYPE,
) {
    if kind != MibDeleteInstance {
        // SAFETY: `NetworkWatch` keeps the bell alive while calls can come.
        let bell = unsafe { &*bell.cast::<Bell>() };
        bell.ring(|rung| rung.network = true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_come_when_they_are_due() {
        let start = SystemTime::UNIX_EPOCH + 1000 * DAY;
        let fresh = Look {
            missing: false,
            again: false,
            checked: start,
            made: start,
        };
        let looks = Tool::ALL.map(|tool| (tool, fresh));
        let wanted = |why, automatic, now| {
            let mut tools = Tool::ALL.to_vec();
            tools.retain(|tool| fresh.is_wanted(*tool, why, automatic, now));
            tools
        };
        use Tool::{Deno, Ffmpeg, GalleryDl, YtDlp};

        let mut failures = Failures::default();
        assert_eq!(failures.next(&looks, true, start), Some(NORMAL));
        assert_eq!(failures.next(&looks, false, start), None);
        assert_eq!(wanted(Why::Start, true, start), [YtDlp]);
        assert_eq!(wanted(Why::Timer, true, start + NORMAL), [YtDlp]);
        assert_eq!(
            wanted(Why::Timer, true, start + DAY),
            [YtDlp, Deno, GalleryDl]
        );
        assert_eq!(wanted(Why::Timer, true, start + 30 * DAY), Tool::ALL);
        assert_eq!(
            wanted(Why::JobFailed, true, start + 30 * DAY),
            [YtDlp, GalleryDl]
        );
        assert_eq!(wanted(Why::Timer, false, start + 30 * DAY), []);
        assert_eq!(wanted(Why::Asked, false, start), [YtDlp, Deno, GalleryDl]);
        // The clock was set back by a year.
        assert_eq!(wanted(Why::Timer, true, start - 365 * DAY), Tool::ALL);

        // A missing tool is fetched whatever is set.
        let missing = Look {
            missing: true,
            ..fresh
        };
        assert!(missing.is_wanted(Ffmpeg, Why::Timer, false, start));
        let with_missing = [(Ffmpeg, missing), (YtDlp, fresh)];
        assert_eq!(
            failures.next(&with_missing, false, start),
            Some(Duration::ZERO)
        );

        for wait in [MINUTE, 5 * MINUTE, 30 * MINUTE, NORMAL, NORMAL] {
            failures.add(Why::Timer, start);
            assert_eq!(failures.next(&looks, true, start), Some(wait));
            assert_eq!(
                failures.next(&looks, true, start + wait),
                Some(Duration::ZERO)
            );
            // Nobody waits half a day for a tool that is missing.
            let short = wait.min(30 * MINUTE);
            assert_eq!(failures.next(&with_missing, true, start), Some(short));
        }
        failures.clear();
        failures.add(Why::Asked, start);
        failures.add(Why::Asked, start);
        assert_eq!(failures.next(&looks, true, start), Some(MINUTE));
    }
}
