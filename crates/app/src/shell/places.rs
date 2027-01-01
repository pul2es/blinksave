//! Where the rows of Downloads stand, and how they get there. Everything is
//! in pixels at 100 % zoom, counted from the top of the list.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use blinksave_engine::queue::JobId;
use gpui::ease_out_quint;

/// Between two rows.
pub const GAP: f32 = 4.;

const SLIDE: Duration = Duration::from_millis(150);
/// The others wait this long until those that leave are mostly gone,
const AFTER_LEAVING: Duration = Duration::from_millis(60);
/// which takes them so long.
const LEAVING: Duration = Duration::from_millis(120);
/// What comes or leaves moves only this far.
const SMALL_WAY: f32 = 6.;
/// Nothing slides further. It would only be a flicker.
const LONGEST_WAY: f32 = 552.;
const FOLDING: Duration = Duration::from_millis(180);
/// The time in which a row makes way for a dragged one, for two thirds of it.
const MAKE_WAY: f32 = 0.028;

/// A line of the list that can be picked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    /// The tools that are fetched.
    Tools,
    /// A row, or a video of a playlist.
    Job(JobId),
    /// The line above the videos of a playlist that takes all of them.
    All(JobId),
}

impl Key {
    pub fn job(self) -> Option<JobId> {
        match self {
            Key::Job(id) => Some(id),
            Key::Tools | Key::All(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub key: Key,
    pub top: f32,
    pub height: f32,
    /// From the left edge of the column.
    pub left: f32,
    /// None: as wide as the column.
    pub width: Option<f32>,
}

/// A row and, if it is a playlist, what it opens to.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub slot: Slot,
    /// Their tops count from the lower edge of the row.
    pub videos: Vec<Slot>,
    /// How much of the videos shows, from 0 to 1.
    pub open: f32,
    /// How many pictures stand side by side, if it is a post with pictures.
    pub tiles: Option<usize>,
    /// The files of this post are still to be chosen.
    pub choosing: bool,
    /// What is free below the last of them.
    pub below: f32,
}

impl Row {
    pub fn new(key: Key, height: f32) -> Self {
        let slot = Slot {
            key,
            top: 0.,
            height,
            left: 0.,
            width: None,
        };
        Self {
            slot,
            videos: Vec::new(),
            open: 0.,
            tiles: None,
            choosing: false,
            below: 0.,
        }
    }

    /// Adds a line to its videos.
    pub fn push(&mut self, key: Key, height: f32) {
        let top = self.videos.last().map_or(0., |last| last.top + last.height);
        self.videos.push(Slot {
            key,
            top,
            height,
            left: 0.,
            width: None,
        });
    }

    /// How high the part with the videos is now.
    pub fn opened(&self) -> f32 {
        let whole = self.videos.last().map_or(0., |last| last.top + last.height);
        (whole + self.below) * self.open
    }

    /// Where the keyboard goes from a picture with an arrow: beside it, or above or below it.
    /// Out of them it goes on as in every list.
    pub fn beside(&self, key: Key, way: &str) -> Option<Key> {
        let columns = self.tiles?;
        let first = self
            .videos
            .iter()
            .position(|slot| slot.key.job().is_some())?;
        let tiles = &self.videos[first..];
        let ix = tiles.iter().position(|slot| slot.key == key)?;
        let all = self
            .videos
            .first()
            .filter(|_| first > 0)
            .map(|slot| slot.key);
        let last_line = (tiles.len() - 1) / columns;
        let next = match way {
            "left" => ix.checked_sub(1),
            "right" => Some(ix + 1),
            "up" => match ix.checked_sub(columns) {
                None => return all.or(Some(self.slot.key)),
                above => above,
            },
            // In a line that is not full there may be none right below.
            "down" if ix / columns < last_line => Some((ix + columns).min(tiles.len() - 1)),
            _ => None,
        };
        tiles.get(next?).map(|slot| slot.key)
    }

    pub fn whole(&self) -> f32 {
        self.slot.height + self.opened()
    }
}

/// Puts the rows below each other and gives the height of all.
pub fn stack(rows: &mut [Row]) -> f32 {
    let mut top = 0.;
    for row in rows {
        row.slot.top = top;
        top += row.whole() + GAP;
    }
    top
}

/// The way of a playlist between closed and open.
#[derive(Clone, Copy)]
pub struct Fold {
    pub on: bool,
    from: f32,
    since: Option<Instant>,
}

impl Fold {
    pub fn done(on: bool) -> Self {
        Self {
            on,
            from: 0.,
            since: None,
        }
    }

    pub fn turn(&mut self, on: bool, now: Instant) {
        if self.on != on {
            *self = Self {
                on,
                from: self.open(now),
                since: Some(now),
            };
        }
    }

    pub fn open(&self, now: Instant) -> f32 {
        let to = f32::from(u8::from(self.on));
        let t = part(self.since, FOLDING, now);
        to + (self.from - to) * (1. - t).powi(3)
    }

    pub fn moves(&self, now: Instant) -> bool {
        part(self.since, FOLDING, now) < 1.
    }
}

/// How much of `whole` has gone by, from 0 to 1.
pub fn part(since: Option<Instant>, whole: Duration, now: Instant) -> f32 {
    since.map_or(1., |since| {
        let passed = now.saturating_duration_since(since);
        (passed.as_secs_f32() / whole.as_secs_f32()).min(1.)
    })
}

/// A row that was taken off the list and still fades.
pub struct Leaving {
    pub row: Row,
    /// Set for a video of this playlist.
    pub of: Option<JobId>,
    /// How much of it showed when it began to leave.
    from: f32,
    since: Instant,
}

/// Remembers where all rows were drawn, so that they slide from there.
#[derive(Default)]
pub struct Places {
    /// What was there in the last frame. `None` before the first one.
    rows: Option<Vec<Row>>,
    seen: HashMap<Key, f32>,
    slides: HashMap<Key, (f32, Instant)>,
    /// How much of them showed at first, and since when they come.
    arrivals: HashMap<Key, (f32, Instant)>,
    pub leaving: Vec<Leaving>,
}

impl Places {
    /// Takes the rows of this frame. If others were there before, or `moved`
    /// says that they changed places, they slide. The list was scrolled `by`
    /// so much on this occasion, which they make good.
    pub fn follow(&mut self, rows: &[Row], by: f32, moved: bool, now: Instant, still: bool) {
        self.leaving
            .retain(|gone| now.saturating_duration_since(gone.since) < LEAVING);
        self.slides
            .retain(|_, (_, since)| now.saturating_duration_since(*since) < SLIDE);
        self.arrivals
            .retain(|_, (_, since)| now.saturating_duration_since(*since) < SLIDE);
        let old = self.rows.replace(rows.to_vec());
        if let Some(old) = old
            && !still
            && (moved || !same_lines(&old, rows))
        {
            for row in &old {
                if let Some(seen) = self.seen.get_mut(&row.slot.key) {
                    *seen += by;
                }
            }
            self.change(old, rows, now);
        }
        self.seen = lines(rows)
            .map(|slot| (slot.key, slot.top + self.slide(slot.key, now)))
            .collect();
    }

    fn change(&mut self, old: Vec<Row>, rows: &[Row], now: Instant) {
        let there: HashMap<Key, &Row> = rows.iter().map(|row| (row.slot.key, row)).collect();
        let mut gone = Vec::new();
        for mut row in old {
            let key = row.slot.key;
            let Some(new) = there.get(&key) else {
                row.slot.top = self.seen.get(&key).copied().unwrap_or(row.slot.top);
                gone.push(Leaving {
                    row,
                    of: None,
                    from: self.arrival(key, now).0,
                    since: now,
                });
                continue;
            };
            // While it closes, its videos go with it anyway.
            if row.open < 1. || new.open < 1. {
                continue;
            }
            for video in row.videos {
                let stays = new.videos.iter().any(|other| other.key == video.key);
                if matches!(video.key, Key::Job(_)) && !stays {
                    let mut row = Row::new(video.key, video.height);
                    row.slot.top = self.seen.get(&video.key).copied().unwrap_or(video.top);
                    gone.push(Leaving {
                        row,
                        of: key.job(),
                        from: self.arrival(video.key, now).0,
                        since: now,
                    });
                }
            }
        }
        let start = if gone.is_empty() {
            now
        } else {
            now + AFTER_LEAVING
        };
        self.leaving.extend(gone);
        for slot in lines(rows) {
            let Some(seen) = self.seen.get(&slot.key) else {
                // One that still fades comes back from what is left of it.
                let fading = self.leaving.iter().find(|gone| gone.has(slot.key));
                let left = fading.map_or(0., |gone| gone.rest(now).0);
                self.arrivals.insert(slot.key, (left, now));
                continue;
            };
            let way = (seen - slot.top).clamp(-LONGEST_WAY, LONGEST_WAY);
            if way.abs() > 0.5 {
                self.slides.insert(slot.key, (way, start));
            } else {
                self.slides.remove(&slot.key);
            }
        }
        // One may be back again.
        self.leaving
            .retain(|gone| !lines(rows).any(|slot| slot.key == gone.row.slot.key));
    }

    /// While a row is dragged, the others hurry after their places. Says
    /// whether one still moves.
    pub fn chase(&mut self, rows: &[Row], dt: f32, still: bool) -> bool {
        self.slides.clear();
        self.rows = Some(rows.to_vec());
        let part = if still {
            1.
        } else {
            1. - (-dt / MAKE_WAY).exp()
        };
        let mut moves = false;
        for slot in lines(rows) {
            let seen = self.seen.entry(slot.key).or_insert(slot.top);
            *seen += (slot.top - *seen) * part;
            if (slot.top - *seen).abs() < 0.25 {
                *seen = slot.top;
            } else {
                moves = true;
            }
        }
        moves
    }

    /// The dragged row was drawn here.
    pub fn put(&mut self, key: Key, top: f32) {
        self.seen.insert(key, top);
    }

    /// Where the line stands in this frame.
    pub fn top(&self, slot: &Slot) -> f32 {
        self.seen.get(&slot.key).copied().unwrap_or(slot.top)
    }

    fn slide(&self, key: Key, now: Instant) -> f32 {
        let Some((way, since)) = self.slides.get(&key) else {
            return 0.;
        };
        way * (1. - ease_out_quint()(part(Some(*since), SLIDE, now)))
    }

    /// How much of a new line shows, and how far above its place it is.
    pub fn arrival(&self, key: Key, now: Instant) -> (f32, f32) {
        let Some((from, since)) = self.arrivals.get(&key).copied() else {
            return (1., 0.);
        };
        let t = from + (1. - from) * ease_out_quint()(part(Some(since), SLIDE, now));
        (t, -SMALL_WAY * (1. - t))
    }

    pub fn moves(&self) -> bool {
        !self.slides.is_empty() || !self.arrivals.is_empty() || !self.leaving.is_empty()
    }
}

impl Leaving {
    fn has(&self, key: Key) -> bool {
        let mut videos = self.row.videos.iter();
        self.row.slot.key == key || videos.any(|video| video.key == key)
    }

    /// The same for one that leaves.
    pub fn rest(&self, now: Instant) -> (f32, f32) {
        let left = self.from * (1. - part(Some(self.since), LEAVING, now)).powi(2);
        (left, -SMALL_WAY * (1. - left))
    }
}

fn lines(rows: &[Row]) -> impl Iterator<Item = &Slot> {
    rows.iter()
        .flat_map(|row| std::iter::once(&row.slot).chain(&row.videos))
}

/// Whether a list has the same lines of the same heights. How far a playlist
/// is open does not matter: that is a movement of its own.
fn same_lines(a: &[Row], b: &[Row]) -> bool {
    let key = |slot: &Slot| (slot.key, slot.height);
    lines(a).map(key).eq(lines(b).map(key))
}
