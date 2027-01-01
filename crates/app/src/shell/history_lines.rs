//! What stands where in the history: the headings of the days and the entries
//! below them, the newest first. All heights are known, so only what is in
//! view has to be drawn. Everything here counts in pixels at 100 % zoom.

use std::{
    cmp::Reverse,
    collections::HashMap,
    ops::Range,
    time::{Duration, Instant},
};

use blinksave_engine::history::HistoryEntry;
use gpui::{App, Window, ease_out_quint};

use super::{days, tile::counted_files, words::what_file};
use crate::platform::{Day, Local};

/// A row, and what is free below it.
pub(super) const ROW: f32 = 65.;
const GAP: f32 = 2.;
/// The line of a heading, with the room above and below it.
pub(super) const DAY_LINE: f32 = 18.;
const ABOVE_DAY: f32 = 16.;
const BELOW_DAY: f32 = 6.;
const END: f32 = 14.;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Key {
    Day(i32),
    Entry(u64),
}

pub(super) struct Line {
    pub key: Key,
    /// Of the text or the row, without what is free around it.
    pub top: f32,
    pub what: What,
}

#[derive(Clone)]
pub(super) enum What {
    Day(String),
    /// Its place in the history.
    Entry(usize),
}

impl Line {
    fn bottom(&self) -> f32 {
        self.top
            + match self.what {
                What::Day(_) => DAY_LINE,
                What::Entry(_) => ROW,
            }
    }
}

/// "1080p MP4", or "4 pictures, 1 video" of a post.
pub(super) fn what(entry: &HistoryEntry) -> String {
    match entry.files.len() {
        0 | 1 => what_file(entry.choice.kind, &entry.file, entry.choice.height),
        _ => counted_files(entry.paths().into_iter()),
    }
}

/// What the search and the headings need of each entry.
#[derive(Default)]
pub(super) struct Index {
    /// In the order of the history.
    entries: Vec<(Day, String)>,
    /// Their places, the newest first. The clock may have been moved back, so
    /// the order in which they came is not enough.
    newest: Vec<usize>,
}

impl Index {
    pub fn of(history: &[HistoryEntry]) -> Self {
        let entries = history.iter().map(|entry| {
            let what = what(entry);
            let text = format!("{} {} {what}", entry.title, entry.site);
            (Local::of(entry.when).day, text.to_lowercase())
        });
        let mut newest: Vec<_> = (0..history.len()).collect();
        newest.sort_by_key(|ix| Reverse((history[*ix].when, history[*ix].id)));
        Self {
            entries: entries.collect(),
            newest,
        }
    }
}

#[derive(Default)]
pub(super) struct Lines {
    all: Vec<Line>,
    pub height: f32,
}

impl Lines {
    /// Those that hold every word of `search`.
    pub fn new(history: &[HistoryEntry], index: &Index, search: &str, today: Day) -> Self {
        let search = search.to_lowercase();
        let words: Vec<_> = search.split_whitespace().collect();
        let (mut all, mut y, mut last) = (Vec::new(), 0., None);
        for &ix in &index.newest {
            let (entry, (day, text)) = (&history[ix], &index.entries[ix]);
            if !words.iter().all(|word| text.contains(word)) {
                continue;
            }
            if last != Some(*day) {
                if last.is_some() {
                    y += ABOVE_DAY;
                }
                last = Some(*day);
                all.push(Line {
                    key: Key::Day(day.number()),
                    top: y,
                    what: What::Day(days::heading(*day, today)),
                });
                y += DAY_LINE + BELOW_DAY;
            }
            all.push(Line {
                key: Key::Entry(entry.id),
                top: y,
                what: What::Entry(ix),
            });
            y += ROW + GAP;
        }
        Self {
            height: if all.is_empty() { 0. } else { y + END },
            all,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    fn range(&self, from: f32, to: f32) -> Range<usize> {
        let first = self.all.partition_point(|line| line.bottom() <= from);
        let end = self.all.partition_point(|line| line.top < to);
        first..end.max(first)
    }

    pub fn between(&self, from: f32, to: f32) -> &[Line] {
        &self.all[self.range(from, to)]
    }

    pub fn entry_at(&self, y: f32) -> Option<u64> {
        // Between two rows the one above counts, so that the ground glides on.
        let line = self.between(y - GAP, y + 0.01).first()?;
        line.entry()
    }

    fn place(&self, id: u64) -> Option<usize> {
        let key = Key::Entry(id);
        self.all.iter().position(|line| line.key == key)
    }

    pub fn top_of(&self, id: u64) -> Option<f32> {
        self.place(id).map(|ix| self.all[ix].top)
    }

    /// The entry so many rows below `id`, or above it.
    pub fn step(&self, id: u64, by: isize) -> Option<u64> {
        let from = self.place(id)? as isize;
        let way = by.signum();
        let mut left = by.abs();
        let (mut ix, mut found) = (from, None);
        while left > 0 {
            ix += way;
            let Some(line) = usize::try_from(ix).ok().and_then(|ix| self.all.get(ix)) else {
                break;
            };
            if let Some(id) = line.entry() {
                found = Some(id);
                left -= 1;
            }
        }
        found
    }

    pub fn first(&self) -> Option<u64> {
        self.all.iter().find_map(Line::entry)
    }

    pub fn last(&self) -> Option<u64> {
        self.all.last().and_then(Line::entry)
    }

    /// How far down the first line in view has moved that is in both lists.
    pub fn moved_since(&self, old: &Lines, view: Range<f32>) -> f32 {
        let new: HashMap<_, _> = self.all.iter().map(|line| (line.key, line.top)).collect();
        let seen = old.between(view.start, view.end).iter();
        let mut both = seen.filter_map(|line| Some(new.get(&line.key)? - line.top));
        both.next().unwrap_or(0.)
    }
}

impl Line {
    fn entry(&self) -> Option<u64> {
        match self.key {
            Key::Entry(id) => Some(id),
            Key::Day(_) => None,
        }
    }
}

const LEAVE: Duration = Duration::from_millis(120);
const SLIDE: Duration = Duration::from_millis(150);
/// The rows below begin later than the one that leaves, so that no texts cross.
const LATER: Duration = Duration::from_millis(60);
/// Nothing comes from farther away.
pub(super) const FARTHEST: f32 = 552.;
/// How far something fades up or down.
const FADES: f32 = 6.;

/// The way from one list to the next.
pub(super) struct Moving {
    since: Instant,
    was: HashMap<Key, f32>,
    pub gone: Vec<Gone>,
}

/// It is drawn until it has faded.
pub(super) struct Gone {
    pub top: f32,
    pub what: GoneWhat,
}

pub(super) enum GoneWhat {
    Day(String),
    Entry(Box<HistoryEntry>),
}

impl Moving {
    /// `shift` is what the view has moved by in the meantime. Only what is in
    /// `view` of the old list leaves in sight.
    pub fn new(
        old: &Lines,
        history: &[HistoryEntry],
        new: &Lines,
        shift: f32,
        view: Range<f32>,
        cx: &App,
    ) -> Self {
        let was = old.all.iter().map(|line| (line.key, line.top + shift));
        let stays: std::collections::HashSet<_> = new.all.iter().map(|line| line.key).collect();
        let seen = old.between(view.start, view.end).iter();
        let gone = seen.filter(|line| !stays.contains(&line.key));
        let gone = gone.filter_map(|line| {
            Some(Gone {
                top: line.top + shift,
                what: match &line.what {
                    What::Day(name) => GoneWhat::Day(name.clone()),
                    What::Entry(ix) => GoneWhat::Entry(Box::new(history.get(*ix)?.clone())),
                },
            })
        });
        Self {
            since: cx.background_executor().now(),
            gone: gone.collect(),
            was: was.collect(),
        }
    }

    fn passed(&self, cx: &App) -> Duration {
        cx.background_executor().now() - self.since
    }

    pub fn is_over(&self, cx: &App) -> bool {
        cx.reduce_motion() || self.passed(cx) >= LATER + SLIDE
    }

    /// Where `line` is drawn now, and how much of it shows.
    pub fn place(&self, line: &Line, window: &Window, cx: &App) -> (f32, f32) {
        window.request_animation_frame();
        let wait = if self.gone.is_empty() {
            Duration::ZERO
        } else {
            LATER
        };
        let passed = self.passed(cx).saturating_sub(wait);
        let t = ease_out_quint()((passed.as_secs_f32() / SLIDE.as_secs_f32()).min(1.));
        match self.was.get(&line.key) {
            Some(was) => {
                let way = (was - line.top).clamp(-FARTHEST, FARTHEST);
                (line.top + way * (1. - t), 1.)
            }
            None => (line.top - FADES * (1. - t), t),
        }
    }

    /// The same for something that leaves.
    pub fn place_gone(&self, gone: &Gone, cx: &App) -> Option<(f32, f32)> {
        let left = 1. - self.passed(cx).as_secs_f32() / LEAVE.as_secs_f32();
        let shown = left * left;
        (left > 0.).then_some((gone.top - FADES * (1. - shown), shown))
    }
}
