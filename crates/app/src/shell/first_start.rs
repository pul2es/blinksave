//! The row that tells of the tools as long as there are none.

use std::time::{Duration, Instant};

use blinksave_engine::tools::{Busy, Tool, ToolStatus};

use super::{
    bar::Bar,
    line::Line,
    words::{size, size_of},
};

/// How long it says that they are there.
const READY: Duration = Duration::from_millis(1200);

#[derive(Default)]
pub struct FirstStart {
    stage: Stage,
    /// The last sizes that each tool has told: what has come, and of how much.
    sizes: [(u64, Option<u64>); Tool::ALL.len()],
    /// Which of them have to come.
    wanted: [bool; Tool::ALL.len()],
    pub bar: Bar,
}

#[derive(Default, PartialEq)]
enum Stage {
    /// Nothing to tell.
    #[default]
    Over,
    Coming,
    Failed(String),
    Ready(Instant),
}

impl FirstStart {
    pub fn hear(&mut self, tools: &[ToolStatus], now: Instant) {
        let missing = |tool: &&ToolStatus| tool.version.is_none();
        if tools.is_empty() {
            return;
        }
        if !tools.iter().any(|tool| missing(&tool)) {
            if matches!(self.stage, Stage::Coming | Stage::Failed(_)) {
                self.stage = Stage::Ready(now);
                self.bar.aim(1.);
            }
            return;
        }
        if self.stage == Stage::Over {
            *self = Self::default();
        }
        for (wanted, tool) in self.wanted.iter_mut().zip(tools) {
            *wanted |= missing(&tool);
        }
        for (known, tool) in self.sizes.iter_mut().zip(tools) {
            match tool.busy {
                Some(Busy::Fetching { done, total }) => *known = (done, total.or(known.1)),
                Some(Busy::Installing) => known.0 = known.1.unwrap_or(known.0),
                None => {}
            }
        }
        let busy = tools.iter().any(|tool| tool.busy.is_some());
        let mut problems = tools.iter().filter(missing);
        let problem = problems.find_map(|tool| tool.problem.clone());
        self.stage = match problem {
            Some(problem) if !busy => {
                self.bar.restart();
                Stage::Failed(problem)
            }
            _ => Stage::Coming,
        };
        if let Some(total) = self.total().filter(|total| *total > 0) {
            self.bar.aim(self.done() as f32 / total as f32);
        }
    }

    fn done(&self) -> u64 {
        self.sizes.iter().map(|(done, _)| done).sum()
    }

    /// Only when all sizes are known: the bar never goes back, so it must not begin with the
    /// share of a single tool.
    fn total(&self) -> Option<u64> {
        let coming = self.sizes.iter().zip(self.wanted);
        coming
            .filter_map(|((_, total), wanted)| wanted.then_some(*total))
            .sum()
    }

    pub fn line(&self, tiny: bool) -> Line {
        let names = "yt-dlp, ffmpeg and Deno";
        match &self.stage {
            Stage::Failed(problem) => Line::bad(problem.trim_end_matches('.')),
            Stage::Ready(_) => Line::checked("Ready"),
            Stage::Over | Stage::Coming => {
                let sizes = match self.total() {
                    Some(total) => Some(size_of(self.done(), total)),
                    None if self.done() > 0 => Some(size(self.done())),
                    None => None,
                };
                let what = match sizes {
                    Some(sizes) if tiny => sizes,
                    Some(sizes) => format!("{names}, {sizes}"),
                    None => names.into(),
                };
                Line {
                    text: format!("{what}. Needed once."),
                    figures: true,
                    ..Line::default()
                }
            }
        }
    }

    pub fn failed(&self) -> bool {
        matches!(self.stage, Stage::Failed(_))
    }

    /// When the tools were there.
    pub fn ready(&self) -> Option<Instant> {
        match self.stage {
            Stage::Ready(since) => Some(since),
            _ => None,
        }
    }

    /// Whether the row is there. It says so until it has been read.
    pub fn shows(&mut self, now: Instant) -> bool {
        if self.ready().is_some_and(|since| now >= since + READY) {
            self.stage = Stage::Over;
        }
        self.stage != Stage::Over
    }

    /// How long it stays.
    pub fn stays(&self, now: Instant) -> Option<Duration> {
        self.ready()
            .map(|since| (since + READY).saturating_duration_since(now))
    }
}
