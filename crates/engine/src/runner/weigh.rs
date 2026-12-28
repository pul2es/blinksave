//! One progress for a job that is fetched in several files.

use crate::ytdlp::Progress;

struct Part {
    name: String,
    done: u64,
    total: Option<u64>,
}

/// Adds up the bytes of all parts. The share that is done never falls, whatever yt-dlp's estimates
/// do and wherever a new run begins.
pub(crate) struct Weigher {
    /// The sizes yt-dlp gave before the start.
    expected: Vec<Option<u64>>,
    /// Those that have begun, in their order.
    parts: Vec<Part>,
    /// The share that was told last.
    share: f64,
    done: u64,
}

impl Weigher {
    /// `done` and `total` are what an earlier run came to.
    pub fn new(done: u64, total: Option<u64>) -> Weigher {
        let share = total.filter(|total| *total > 0);
        Weigher {
            expected: Vec::new(),
            parts: Vec::new(),
            share: share.map_or(0.0, |total| (done as f64 / total as f64).min(1.0)),
            done,
        }
    }

    pub fn expect(&mut self, sizes: Vec<Option<u64>>) {
        self.expected = sizes;
        self.parts.clear();
    }

    /// The size of all parts, if each is known.
    pub fn expected(&self) -> Option<u64> {
        self.expected.iter().copied().sum()
    }

    /// The bytes that are done and the bytes of the whole.
    pub fn take(&mut self, progress: &Progress) -> (u64, Option<u64>) {
        let at = self
            .parts
            .iter()
            .position(|part| part.name == progress.part);
        let at = at.unwrap_or(self.parts.len());
        let expected = self.expected.get(at).copied().flatten();
        let part = Part {
            name: progress.part.clone(),
            done: progress.done,
            total: if progress.finished {
                Some(progress.done)
            } else {
                progress
                    .total
                    .or(expected.map(|size| size.max(progress.done)))
            },
        };
        match self.parts.get_mut(at) {
            Some(old) => *old = part,
            None => self.parts.push(part),
        }

        let done: u64 = self.parts.iter().map(|part| part.done).sum();
        let total = self.total().filter(|total| *total > 0);
        self.done = match total {
            Some(total) => {
                self.share = self.share.max(done as f64 / total as f64).min(1.0);
                ((self.share * total as f64).ceil() as u64).clamp(done.min(total), total)
            }
            None => self.done.max(done),
        };
        (self.done, total)
    }

    fn total(&self) -> Option<u64> {
        let begun: u64 = self
            .parts
            .iter()
            .map(|part| part.total)
            .sum::<Option<u64>>()?;
        let largest = self.parts.iter().filter_map(|part| part.total).max();
        let coming = self.expected.iter().skip(self.parts.len());
        // The sound that follows a picture is small beside it.
        let coming: u64 = coming
            .map(|size| size.or(largest.map(|size| size / 10)).unwrap_or(0))
            .sum();
        Some(begun + coming)
    }
}
