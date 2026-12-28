//! What the window remembers of a job to show it calmly: its bar, its words
//! and since when it is in its state.

use std::{
    mem::{Discriminant, discriminant},
    time::{Duration, Instant},
};

use blinksave_engine::{
    queue::{Job, State, Step},
    ytdlp::Problem,
};
use gpui::App;

use super::{
    bar::Bar,
    line::{Line, progress},
    parts::Way,
};

/// Numbers that move are written anew only so often.
const WORDS_STAY: Duration = Duration::from_millis(500);
/// What is over sooner is not told at all.
pub const TOLD_AFTER: Duration = Duration::from_millis(300);
/// So long after its start a download may still learn how much is to come.
pub const LEARNS: Duration = Duration::from_secs(1);
/// The speed is that of about so many seconds.
const SPEED_OVER: f64 = 3.;

struct Told {
    line: Line,
    at: Instant,
    tiny: bool,
    /// Of the state before. They stay until there are others.
    old: bool,
}

pub struct Look {
    state: Discriminant<State>,
    /// It was saved. A playlist can begin again after that.
    done: bool,
    pub since: Instant,
    /// It is being prepared for editing, or was before its present state. The bar
    /// is that of the preparing then.
    pub prepares: bool,
    /// When it goes on, it is prepared from the beginning. The bar is empty.
    pub anew: bool,
    /// Since when `Skip` stands there.
    pub skips: Option<Instant>,
    /// A recording has no bar until it is prepared, and since when it has one.
    bare: bool,
    pub gets_bar: Option<Instant>,
    pub bar: Bar,
    /// Whether the bar has the colour of something that stands still.
    pub rest: Way,
    speed: Option<(f64, Instant)>,
    /// The words that stand there, since when, and whether for little room.
    told: Option<Told>,
    /// When it was saved before the eyes of the user, and what it said until
    /// then.
    pub saved: Option<(Instant, Line)>,
}

impl Look {
    pub fn new(job: &Job, now: Instant) -> Self {
        let mut look = Self {
            state: discriminant(&job.state),
            done: matches!(job.state, State::Saved(_)),
            since: now,
            prepares: false,
            anew: false,
            skips: None,
            bare: false,
            gets_bar: None,
            bar: Bar::default(),
            rest: Way::done(rests(&job.state)),
            speed: None,
            told: None,
            saved: None,
        };
        look.take(job, now);
        look.bar.jump();
        look
    }

    /// The job has changed.
    pub fn hear(&mut self, job: &Job, now: Instant, cx: &App) {
        let state = discriminant(&job.state);
        if state != self.state {
            // The choices stood in the place of the words, and an error is over
            // when it is tried again.
            let fits = [&State::Ready, &State::Failed(Problem::Network)];
            if fits.map(discriminant).contains(&self.state) {
                self.told = None;
            }
            if self.done {
                self.bar.restart();
            }
            self.done = matches!(job.state, State::Saved(_));
            (self.state, self.since) = (state, now);
            let told = self.told.as_mut().map(|told| {
                told.old = true;
                told.line.clone()
            });
            self.saved = matches!(job.state, State::Saved(_))
                .then_some(told)
                .flatten()
                .map(|line| (now, line));
            self.rest.turn(rests(&job.state), cx);
        }
        self.take(job, now);
    }

    fn take(&mut self, job: &Job, now: Instant) {
        let preparing = job.state == State::Finishing(Step::Preparing);
        if !preparing {
            self.gets_bar = None;
        } else if self.bare {
            self.gets_bar = Some(now);
        }
        let ends = matches!(job.state, State::Live | State::Finishing(_));
        self.bare = job.is_live() && ends && !preparing;
        if preparing && (!self.prepares || job.prepared.is_none()) {
            self.bar.restart();
        }
        let waits = matches!(
            job.state,
            State::Pausing | State::Paused | State::Waiting | State::Starting
        );
        let saved = matches!(job.state, State::Saved(_));
        self.prepares = preparing || self.prepares && (waits || saved);
        match job.state {
            State::Finishing(Step::Preparing) => {
                self.bar.aim(job.prepared.unwrap_or_default() as f32);
            }
            // It stays where it was, though all of the download is there.
            _ if waits && (self.prepares || self.anew) => {}
            State::Reading | State::Ready | State::Failed(_) => self.bar.restart(),
            State::Waiting | State::Starting if job.done == 0 => self.bar.restart(),
            State::Finishing(_) | State::Saved(_) => self.bar.aim(1.),
            _ => self.bar.aim(progress(job)),
        }
        self.speed = job.speed.map(|new| match self.speed {
            Some((old, at)) => {
                let dt = now.saturating_duration_since(at).as_secs_f64();
                (new + (old - new) * (-dt / SPEED_OVER).exp(), now)
            }
            None => (new, now),
        });
    }

    /// Empties the bar when it is prepared `anew`, and fills it again if it is
    /// not after all, because the setting was changed.
    pub fn begin_anew(&mut self, job: &Job, anew: bool) {
        if anew && !self.anew {
            self.bar.restart();
        } else if self.anew && !anew && job.state == State::Paused {
            self.bar.aim(progress(job));
        }
        self.anew = anew;
    }

    pub fn speed(&self) -> Option<f64> {
        self.speed.map(|(speed, _)| speed)
    }

    /// Whether its state has lasted long enough to be told.
    pub fn slow(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.since) >= TOLD_AFTER
    }

    /// From then on it is told that nobody knows how much is to come. Most
    /// downloads learn it at once.
    pub fn unmeasured(&self) -> Instant {
        self.since + LEARNS
    }

    pub fn settled(&self, now: Instant) -> bool {
        now >= self.unmeasured()
    }

    /// Takes new words, unless the present ones are too young. None: there is
    /// nothing to tell yet.
    pub fn tell(&mut self, tiny: bool, now: Instant, words: impl FnOnce() -> Option<Line>) {
        let stays = self.told.as_ref().is_some_and(|told| {
            let young = now.saturating_duration_since(told.at) < WORDS_STAY;
            told.line.figures && young && told.tiny == tiny && !told.old
        });
        if stays {
            return;
        }
        let Some(line) = words() else { return };
        let same = |told: &Told| told.line == line && !told.old && told.tiny == tiny;
        if !self.told.as_ref().is_some_and(same) {
            self.told = Some(Told {
                line,
                at: now,
                tiny,
                old: false,
            });
        }
    }

    pub fn line(&self) -> Line {
        let told = self.told.as_ref().map(|told| told.line.clone());
        told.unwrap_or_default()
    }
}

fn rests(state: &State) -> bool {
    matches!(
        state,
        State::Paused | State::Pausing | State::Offline { .. } | State::Waiting
    )
}
