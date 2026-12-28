//! Points in time as the clock and the calendar of this computer show them.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
};

/// From 1601, where Windows begins to count, to 1970.
const TO_1970: Duration = Duration::from_secs(11_644_473_600);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Day {
    pub year: i32,
    /// From 1.
    pub month: u32,
    pub date: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Local {
    pub day: Day,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl Local {
    pub fn now() -> Self {
        Self::of(SystemTime::now())
    }

    /// With the summer time of that day, not of today. What Windows cannot
    /// tell reads as the first day of 1970.
    pub fn of(time: SystemTime) -> Self {
        let time = windows_time(time).unwrap_or_default();
        Self {
            day: Day {
                year: i32::from(time.wYear).max(1970),
                month: u32::from(time.wMonth).clamp(1, 12),
                date: u32::from(time.wDay).max(1),
            },
            hour: time.wHour.into(),
            minute: time.wMinute.into(),
            second: time.wSecond.into(),
        }
    }

    /// Until the next day begins. Where the clocks change in between, this is
    /// an hour off.
    pub fn to_midnight(self) -> Duration {
        let passed = (self.hour * 60 + self.minute) * 60 + self.second;
        Duration::from_secs(u64::from((24 * 60 * 60_u32).saturating_sub(passed)))
    }
}

impl Day {
    /// Days since 1970.
    pub fn number(self) -> i32 {
        // Years that begin in March have their leap day at the end.
        let year = if self.month > 2 {
            self.year
        } else {
            self.year - 1
        };
        let month = (self.month as i32 + 9) % 12;
        let days = 365 * year + year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400);
        days + (153 * month + 2) / 5 + self.date as i32 - 1 - 719_468
    }
}

fn windows_time(time: SystemTime) -> Option<SYSTEMTIME> {
    let since = time.duration_since(UNIX_EPOCH).ok()? + TO_1970;
    let ticks = u64::try_from(since.as_nanos() / 100).ok()?;
    let file_time = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let (mut world, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // SAFETY: all of these live longer than the calls.
    unsafe {
        FileTimeToSystemTime(&file_time, &mut world).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &world, &mut local).ok()?;
    }
    Some(local)
}
