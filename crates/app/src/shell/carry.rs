//! Dragging a waiting row to another place in the line.

use std::time::{Duration, Instant};

use blinksave_engine::{
    api::Command,
    queue::{JobId, State},
};
use gpui::{
    Context, CursorStyle, DispatchPhase, IntoElement, MouseButton, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, Styled as _, Window, canvas,
};

use super::{
    Shell,
    places::{Key, Row, part, stack},
};
use crate::{scale::ui_scale, theme::mix};

/// The open and the closed hand: see `platform/hands.rs`.
pub const OPEN_HAND: CursorStyle = CursorStyle::Crosshair;
const CLOSED_HAND: CursorStyle = CursorStyle::ResizeUpRightDownLeft;

/// A shorter way is a click that trembled.
const THRESHOLD: f32 = 4.;
/// The time in which the row comes under the mouse, for two thirds of it.
const CATCH_UP: f32 = 0.016;
/// So near to an edge the list scrolls,
const EDGE: f32 = 48.;
/// and at the very edge so many pixels a second.
const FASTEST: f32 = 900.;
const LONGEST_FRAME: f32 = 0.034;
/// It glides home, and then its ground fades.
const HOME: Duration = Duration::from_millis(150);

#[derive(Default)]
pub enum Hold {
    #[default]
    None,
    /// The button of the mouse went down on a row, `grab` below its top.
    Pressed {
        id: JobId,
        at: Point<Pixels>,
        grab: f32,
    },
    Carried(Carry),
}

pub struct Carry {
    pub id: JobId,
    grab: f32,
    /// What it is still away from the mouse.
    lag: f32,
    /// Where it is now, and where it would land: its place among the rows,
    /// and the top of that.
    pub top: f32,
    to: Option<usize>,
    pub home: f32,
    pub height: f32,
    last: Instant,
}

/// A row that was let go.
pub struct Landing {
    pub id: JobId,
    since: Instant,
}

impl Landing {
    /// How much of its ground is left, or nothing when it is over.
    pub fn ground(&self, now: Instant) -> Option<f32> {
        let fading = part(Some(self.since + HOME), HOME, now);
        (fading < 1.).then_some(1. - fading)
    }
}

impl Shell {
    /// The ground of the row in the hand. Nothing shows through it.
    pub(super) fn carried_ground(&self) -> u32 {
        mix(self.palette.ink, self.palette.page, 0.09)
    }

    pub(super) fn carried(&self) -> Option<&Carry> {
        match &self.downloads.hold {
            Hold::Carried(carry) => Some(carry),
            _ => None,
        }
    }

    pub(super) fn press_row(&mut self, id: JobId, at: Point<Pixels>, cx: &mut Context<Self>) {
        let place = self.downloads.row_top(Key::Job(id));
        if let Some(top) = place {
            let grab = self.downloads.in_list(at).y - top;
            self.downloads.hold = Hold::Pressed { id, at, grab };
            cx.notify();
        }
    }

    /// Follows the mouse wherever it goes while a row is held.
    pub(super) fn hands(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let shell = cx.weak_entity();
        let held = !matches!(self.downloads.hold, Hold::None);
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                if held {
                    window.set_window_cursor_style(CLOSED_HAND);
                }
                let up = shell.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = shell.update(cx, |this, cx| this.carry(e, cx));
                    }
                });
                window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                        let _ = up.update(cx, |this, cx| this.let_go(true, cx));
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    fn carry(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let (id, at, grab) = match self.downloads.hold {
            Hold::None => return,
            // It came up outside of the window.
            _ if e.pressed_button != Some(MouseButton::Left) => return self.let_go(true, cx),
            Hold::Carried(_) => return cx.notify(),
            Hold::Pressed { id, at, grab } => (id, at, grab),
        };
        let threshold = gpui::px(THRESHOLD * ui_scale());
        if (e.position - at).magnitude() < f64::from(threshold.as_f32()) {
            return;
        }
        let Some(top) = self.downloads.row_top(Key::Job(id)) else {
            return;
        };
        let under = self.downloads.in_list(e.position).y - grab;
        self.dragged = true;
        self.downloads.hold = Hold::Carried(Carry {
            id,
            grab,
            lag: top - under,
            top,
            to: None,
            home: top,
            height: 0.,
            last: cx.background_executor().now(),
        });
        cx.notify();
    }

    /// Ends it. `lands`: it stays where it is held, and does not go back.
    pub(super) fn let_go(&mut self, lands: bool, cx: &mut Context<Self>) {
        let carry = match std::mem::take(&mut self.downloads.hold) {
            Hold::None => return,
            Hold::Pressed { .. } => return cx.notify(),
            Hold::Carried(carry) => carry,
        };
        if let Some(to) = carry.to.filter(|_| lands) {
            self.move_row(carry.id, to, cx);
        }
        self.downloads.moved = true;
        self.downloads.landing = Some(Landing {
            id: carry.id,
            since: cx.background_executor().now(),
        });
        cx.notify();
    }

    /// Puts a row to this place among the rows, here and in the engine.
    pub(super) fn move_row(&mut self, id: JobId, to: usize, cx: &mut Context<Self>) {
        let mut rows: Vec<_> = self.rows().map(|job| job.id).collect();
        let Some(from) = rows.iter().position(|other| *other == id) else {
            return;
        };
        let to = to.min(rows.len() - 1);
        if from == to {
            return;
        }
        rows.remove(from);
        rows.insert(to, id);
        // The videos of a playlist follow it.
        let group = |id: &JobId| self.jobs.get(id).and_then(|job| job.group);
        let order = rows.iter().flat_map(|row| {
            let videos = self.order.iter().filter(|id| group(id) == Some(*row));
            std::iter::once(*row).chain(videos.copied())
        });
        self.order = order.collect();
        self.send(Command::Move(id, to));
        cx.notify();
    }

    /// Goes on to this frame: takes the row out of `rows` and puts it back
    /// where it would land.
    pub(super) fn carry_on(
        &mut self,
        rows: &mut Vec<Row>,
        now: Instant,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.carried().map(|carry| carry.id) else {
            return;
        };
        let waits = |id| {
            self.jobs
                .get(id)
                .is_some_and(|job| job.state == State::Waiting)
        };
        let from = rows.iter().position(|row| row.slot.key == Key::Job(id));
        let Some(from) = from.filter(|_| waits(&id)) else {
            // It began, or is gone.
            return self.let_go(false, cx);
        };
        let row = rows.remove(from);
        stack(rows);
        let still = cx.reduce_motion();
        let mouse = self.downloads.in_list(window.mouse_position()).y;
        let (above, below) = self.downloads.beyond_edges(window.mouse_position(), EDGE);
        let Hold::Carried(carry) = &mut self.downloads.hold else {
            return;
        };
        let dt = now.saturating_duration_since(carry.last).as_secs_f32();
        let dt = dt.min(LONGEST_FRAME);
        carry.last = now;
        carry.lag *= (-dt / CATCH_UP).exp();
        if still || carry.lag.abs() < 0.25 {
            carry.lag = 0.;
        }
        carry.top = mouse - carry.grab + carry.lag;
        carry.height = row.slot.height;
        // The upper edge decides. The tools stay above everything.
        let fixed = rows.iter().filter(|row| row.slot.key == Key::Tools).count();
        let before = |row: &&Row| carry.top > row.slot.top + row.whole() / 2.;
        let at = rows.iter().take_while(before).count().max(fixed);
        carry.to = Some(at - fixed);
        rows.insert(at, row);
        stack(rows);
        carry.home = rows[at].slot.top;
        let (lag, top) = (carry.lag, carry.top);
        let scrolls = (below - above) / EDGE * FASTEST * dt;
        let scrolled = scrolls != 0. && self.downloads.scroll_by(scrolls);
        let moves = self.downloads.places.chase(rows, dt, still);
        self.downloads.places.put(Key::Job(id), top);
        if lag != 0. || moves || scrolled || above + below > 0. {
            window.request_animation_frame();
        }
    }
}
