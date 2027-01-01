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
    /// All have come, and nothing is left but to unpack them.
    unpacks: bool,
    /// Since when they come.
    pub since: Option<Instant>,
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
        // Videos do not wait for the others.
        let missing = |tool: &&ToolStatus| tool.tool.is_needed() && tool.version.is_none();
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
        let busy = tools
            .iter()
            .any(|tool| tool.tool.is_needed() && tool.busy.is_some());
        // What came before a failure may have to come again.
        if self.stage == Stage::Over || self.failed() && busy {
            *self = Self::default();
        }
        self.since.get_or_insert(now);
        for (wanted, tool) in self.wanted.iter_mut().zip(tools) {
            *wanted |= missing(&tool);
        }
        for (known, tool) in self.sizes.iter_mut().zip(tools) {
            known.1 = tool.size.or(known.1);
            match tool.busy {
                Some(Busy::Fetching { done, total }) => {
                    // It never goes back.
                    *known = (known.0.max(done), total.or(known.1));
                }
                Some(Busy::Unpacking | Busy::Installing) => {
                    known.0 = known.1.unwrap_or(known.0);
                }
                Some(Busy::Waiting) | None => {}
            }
        }
        let unpacks =
            |tool: &ToolStatus| matches!(tool.busy, Some(Busy::Unpacking | Busy::Installing));
        self.unpacks = tools.iter().filter(missing).all(unpacks);
        let mut problems = tools.iter().filter(missing);
        let problem = problems.find_map(|tool| tool.problem.clone());
        self.stage = match problem {
            Some(problem) if !busy => {
                self.bar.restart();
                Stage::Failed(problem)
            }
            _ => Stage::Coming,
        };
        if self.unpacks {
            self.bar.aim(1.);
        } else if let Some(total) = self.total().filter(|total| *total > 0) {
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

    /// Whether one can say how much of it has come.
    pub fn measured(&self) -> bool {
        self.unpacks || self.total().is_some_and(|total| total > 0)
    }

    pub fn line(&self, tiny: bool) -> Line {
        let names = "yt-dlp, ffmpeg and Deno";
        match &self.stage {
            Stage::Failed(problem) => Line::bad(problem.trim_end_matches('.')),
            Stage::Ready(_) => Line::checked("Ready"),
            Stage::Coming if self.unpacks => Line::plain("Unpacking..."),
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
