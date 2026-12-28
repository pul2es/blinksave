//! The speed that is shown: calm, and none before it can be trusted.

use std::time::{Duration, Instant};

/// At the start of each file the connection only gathers speed.
const SETTLING: Duration = Duration::from_secs(3);
/// About how long a change takes to be seen.
const CALM: f64 = 4.0;

#[derive(Default)]
pub(super) struct Pace {
    /// The file that is fetched, and since when.
    part: Option<(String, Instant)>,
    last: Option<(Instant, f64)>,
}

impl Pace {
    /// Takes what yt-dlp says for a file. While the next file begins, the last speed stays.
    pub fn take(&mut self, part: &str, speed: Option<f64>, now: Instant) -> Option<f64> {
        let since = match &self.part {
            Some((name, since)) if name == part => *since,
            _ => {
                self.part = Some((part.into(), now));
                now
            }
        };
        let speed = speed.filter(|speed| speed.is_finite() && *speed > 0.0);
        if let Some(speed) = speed.filter(|_| now.duration_since(since) >= SETTLING) {
            let calm = self.last.map_or(speed, |(at, old)| {
                let weight = 1.0 - (-now.duration_since(at).as_secs_f64() / CALM).exp();
                old + (speed - old) * weight
            });
            self.last = Some((now, calm));
        }
        self.last.map(|(_, speed)| speed)
    }
}
