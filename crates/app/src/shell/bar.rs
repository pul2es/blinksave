//! The bar that shows how far a download is.

use std::time::{Duration, Instant};

use gpui::{
    Div, InteractiveElement as _, ParentElement as _, Role, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, div, relative, rgb,
};

use crate::{
    theme::{Palette, mix},
    zoom::px,
};

/// The time in which the bar goes two thirds of the way.
const EASE: f32 = 0.12;
/// A frame that comes late moves it no further than this.
const LONGEST: f32 = 0.034;
/// Nobody sees a shorter way, in pixels.
const NOTHING: f32 = 0.25;

/// How long the piece takes to cross the bar when the length is not known,
/// and how much of the bar it is.
const CROSSING: Duration = Duration::from_millis(1400);
const PIECE: f32 = 0.28;

/// Follows the progress smoothly, and only forwards.
#[derive(Default)]
pub struct Bar {
    shown: f32,
    target: f32,
    /// The frame before, while it moves.
    last: Option<Instant>,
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

    /// Goes on to `now`, on a bar that is `width` wide. Says whether it needs
    /// another frame.
    pub fn step(&mut self, width: f32, now: Instant) -> bool {
        if (self.target - self.shown) * width <= NOTHING {
            self.jump();
            return false;
        }
        let passed = self
            .last
            .map_or(0., |last| now.saturating_duration_since(last).as_secs_f32());
        self.last = Some(now);
        let dt = passed.min(LONGEST);
        self.shown += (self.target - self.shown) * (1. - (-dt / EASE).exp());
        true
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
            .aria_numeric_value((part * 100.).round().into())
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
