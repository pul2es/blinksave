//! The bar that shows how far a download is.

use std::time::{Duration, Instant};

use gpui::{
    Div, InteractiveElement as _, ParentElement as _, Role, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, div, relative, rgb,
};

use super::calm::SOON;
use crate::{
    theme::{Palette, mix},
    zoom::px,
};

/// The time in which the bar goes two thirds of the way.
const EASE: f32 = 0.12;
/// A frame that comes late moves it no further than this.
const LONGEST: f32 = 0.034;
/// Nobody sees a shorter way, in pixels of the screen.
const NOTHING: f32 = 0.5;

/// The very end of the way is not worth the wait.
const SLOWEST: Duration = Duration::from_millis(200);

/// How long the piece takes to cross the bar when the length is not known,
/// and how much of the bar it is.
const CROSSING: Duration = Duration::from_millis(1400);
const PIECE: f32 = 0.28;

/// Follows the progress smoothly, and only forwards.
#[derive(Default)]
pub struct Bar {
    shown: f32,
    target: f32,
    /// The frame before, while it moves, and when the next one was to come.
    last: Option<(Instant, Duration)>,
}

impl Bar {
    /// It is at this part of its way. Less than before does not count.
    pub fn aim(&mut self, part: f32) {
        self.target = part.clamp(self.target, 1.);
    }

    /// A download begins anew.
    pub fn restart(&mut self) {
        *self = Self::default();
    }

    /// Shows at once where it is.
    pub fn jump(&mut self) {
        (self.shown, self.last) = (self.target, None);
    }

    /// Goes on to `now`, on a bar that is `width` pixels of the screen wide.
    /// Says when it will have moved so far again that one can see it.
    pub fn step(&mut self, width: f32, now: Instant) -> Option<Duration> {
        if let Some((last, wait)) = self.last {
            let passed = now.saturating_duration_since(last).as_secs_f32();
            let dt = passed.min(LONGEST.max(wait.as_secs_f32()));
            self.shown += (self.target - self.shown) * (1. - (-dt / EASE).exp());
        }
        let way = (self.target - self.shown) * width;
        if way <= NOTHING {
            self.jump();
            return None;
        }
        let wait = -EASE * (1. - NOTHING / way).ln();
        let wait = Duration::from_secs_f32(wait).clamp(SOON, SLOWEST);
        self.last = Some((now, wait));
        Some(wait)
    }

    pub fn shown(&self) -> f32 {
        self.shown
    }
}

/// What the bar is filled with.
#[derive(Clone, Copy)]
pub enum Fill {
    Nothing,
    Part(f32),
    /// The length is not known: a piece crosses the bar, and is here on its
    /// way from 0 to 1.
    Crossing(f32),
}

/// Where the piece is after this time.
pub fn crossing(passed: Duration) -> f32 {
    let t = passed.as_secs_f32() / CROSSING.as_secs_f32() % 1.;
    (1. - (std::f32::consts::PI * t).cos()) / 2.
}

/// Where the piece stands when nothing may move.
pub const CROSSING_STILL: f32 = 0.46;

/// `rest`: how much of the colour of the accent it has lost, as it stands
/// still.
pub fn bar(title: SharedString, fill: Fill, rest: f32, p: &Palette) -> Stateful<Div> {
    let track = div()
        .id("bar")
        .role(Role::ProgressIndicator)
        .aria_label(title)
        .relative()
        .w_full()
        .h(px(4.))
        .rounded(px(2.))
        .overflow_hidden()
        .bg(p.over(0.14));
    let filled = div()
        .absolute()
        .top_0()
        .h(px(4.))
        .rounded(px(2.))
        .bg(rgb(mix(p.on_page(0.45), p.accent, rest)));
    match fill {
        Fill::Nothing => track.aria_numeric_value(0.),
        Fill::Part(part) => track
            // Never 100 before the end.
            .aria_numeric_value((part * 100. + 1e-3).floor().into())
            .aria_min_numeric_value(0.)
            .aria_max_numeric_value(100.)
            .child(filled.left_0().w(relative(part)).min_w(px(4.))),
        Fill::Crossing(way) => {
            // From just before the bar to just behind it.
            let left = way * (1. + PIECE) - PIECE;
            track.child(filled.left(relative(left)).w(relative(PIECE)))
        }
    }
}
