//! What the window remembers of a job to show it calmly: its bar, its words
//! and since when it is in its state.

use std::{
    mem::{Discriminant, discriminant},
    time::{Duration, Instant},
};

use blinksave_engine::queue::{Job, State};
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
/// The speed is that of about so many seconds.
const SPEED_OVER: f64 = 3.;

pub struct Look {
    state: Discriminant<State>,
    /// It was saved. A playlist can begin again after that.
    done: bool,
    pub since: Instant,
    pub bar: Bar,
    /// Whether the bar has the colour of something that stands still.
    pub rest: Way,
    speed: Option<(f64, Instant)>,
    /// The words that stand there, since when, and whether for little room.
    told: Option<(Line, Instant, bool)>,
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
            if self.done {
                self.bar.restart();
            }
            self.done = matches!(job.state, State::Saved(_));
            (self.state, self.since) = (state, now);
            let told = self.told.take().map(|(line, ..)| line);
            self.saved = matches!(job.state, State::Saved(_))
                .then_some(told)
                .flatten()
                .map(|line| (now, line));
            self.rest.turn(rests(&job.state), cx);
        }
        self.take(job, now);
    }

    fn take(&mut self, job: &Job, now: Instant) {
        match job.state {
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

    pub fn speed(&self) -> Option<f64> {
        self.speed.map(|(speed, _)| speed)
    }

    /// Whether its state has lasted long enough to be told.
    pub fn slow(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.since) >= TOLD_AFTER
    }

    /// Takes new words, unless the present ones are too young.
    pub fn tell(&mut self, tiny: bool, now: Instant, words: impl FnOnce() -> Line) {
        let stays = self.told.as_ref().is_some_and(|(line, at, was_tiny)| {
            let young = now.saturating_duration_since(*at) < WORDS_STAY;
            line.figures && young && *was_tiny == tiny
        });
        if stays {
            return;
        }
        let line = words();
        if self.told.as_ref().is_none_or(|(old, ..)| *old != line) {
            self.told = Some((line, now, tiny));
        }
    }

    pub fn line(&self) -> Line {
        let told = self.told.as_ref().map(|(line, ..)| line.clone());
        told.unwrap_or_default()
    }
}

fn rests(state: &State) -> bool {
    matches!(
        state,
        State::Paused | State::Pausing | State::Offline { .. } | State::Waiting
    )
}
