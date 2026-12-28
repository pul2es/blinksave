//! Icons that answer a press: they shrink under the finger and spring back.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    App, Entity, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, RenderOnce, SpringConfig, SpringState, Styled, Svg,
    Transformation, WeakEntity, Window, canvas, div, radians, size,
};

/// The scale of something that is pressed.
const PRESSED: f32 = 0.85;

/// A spring that settles within 150 ms and hardly swings over.
///
/// The distance to the target shrinks at least as fast as
/// `d * exp(-z * w * t) / sqrt(1 - z²)`. With `w = sqrt(1800) = 42.4`,
/// `z = 64 / (2 * w) = 0.754` and `d = 0.15`, that is 0.0019 after 150 ms,
/// less than [`EPSILON`]. The speed is `w` times that at most, which is what
/// [`SpringConfig::is_settled`] allows.
const SPRING: SpringConfig = SpringConfig::new(1800., 64., 1.);

/// Close enough to the target to stop animating.
const EPSILON: f32 = 0.002;

/// A short tap goes down this long as well, or nobody would see it.
const TAP: Duration = Duration::from_millis(60);

/// Swings over a little before it rests.
const POP: SpringConfig = SpringConfig::new(1600., 40., 1.);
/// How long that takes.
const POPPING: Duration = Duration::from_millis(200);

/// How far an icon has given way.
struct Press {
    spring: SpringState,
    target: f32,
    updated: Instant,
    pressed: Instant,
    held: bool,
}

impl Press {
    fn new(now: Instant) -> Self {
        Self {
            spring: SpringState {
                position: 1.,
                velocity: 0.,
            },
            target: 1.,
            updated: now,
            pressed: now,
            held: false,
        }
    }

    /// Goes on to `now`. Whether it still moves then.
    fn advance(&mut self, now: Instant) -> bool {
        let up = self.pressed + TAP;
        if !self.held && self.target != 1. && now >= up {
            self.step(up);
            self.target = 1.;
        }
        self.step(now);
        if SPRING.is_settled(self.spring, self.target, EPSILON) {
            self.spring = SpringState {
                position: self.target,
                velocity: 0.,
            };
            return !self.held && self.target != 1.;
        }
        true
    }

    fn step(&mut self, now: Instant) {
        let dt = now.saturating_duration_since(self.updated).as_secs_f32();
        self.spring = SPRING.step(self.spring, self.target, dt);
        self.updated = self.updated.max(now);
    }

    fn down(&mut self, now: Instant) {
        self.advance(now);
        self.target = PRESSED;
        self.pressed = now;
        self.held = true;
    }

    fn up(&mut self, now: Instant) {
        self.advance(now);
        self.held = false;
    }
}

/// An icon that shrinks while the button around it is pressed.
#[derive(IntoElement)]
pub struct Lively {
    icon: Svg,
    turn: f32,
    popped: Option<Instant>,
    /// Filled while drawing, for the button, which hears of the press.
    press: Rc<RefCell<Option<WeakEntity<Press>>>>,
}

impl Lively {
    /// Makes `icon` lively. A transformation of its own gets lost: see
    /// [`turned`](Self::turned).
    pub fn new(icon: Svg) -> Self {
        Self {
            icon,
            turn: 0.,
            popped: None,
            press: Rc::default(),
        }
    }

    /// Turned clockwise, in radians.
    pub fn turned(mut self, turn: f32) -> Self {
        self.turn = turn;
        self
    }

    /// Springs up from half its size at this time.
    pub fn popped(mut self, at: Option<Instant>) -> Self {
        self.popped = at;
        self
    }

    /// Puts the icon into its button, which needs an id.
    pub fn on<E: InteractiveElement + ParentElement>(self, button: E) -> E {
        self.pressed_with(button).child(self)
    }

    /// Only hears of the presses of `button`, for an icon deeper in it. It
    /// hears of them before anything that keeps a press to itself.
    pub fn pressed_with<E: InteractiveElement>(&self, button: E) -> E {
        let press = self.press.clone();
        button.capture_any_mouse_down(move |e: &MouseDownEvent, _, cx| {
            if e.button == MouseButton::Left {
                push(&press, cx);
            }
        })
    }
}

fn push(press: &RefCell<Option<WeakEntity<Press>>>, cx: &mut App) {
    let press = press.borrow().as_ref().and_then(WeakEntity::upgrade);
    if let Some(press) = press.filter(|_| !cx.reduce_motion()) {
        let now = cx.background_executor().now();
        press.update(cx, |press, cx| {
            press.down(now);
            cx.notify();
        });
    }
}

fn let_go(press: &Entity<Press>, cx: &mut App) {
    if press.read(cx).held {
        let now = cx.background_executor().now();
        press.update(cx, |press, cx| {
            press.up(now);
            cx.notify();
        });
    }
}

/// How much is left of the way up, `since` it began. It swings below 0.
fn pop(since: Instant, now: Instant) -> Option<f32> {
    let passed = now.saturating_duration_since(since);
    let start = SpringState {
        position: 1.,
        velocity: 0.,
    };
    (passed < POPPING).then(|| POP.step(start, 0., passed.as_secs_f32()).position)
}

impl RenderOnce for Lively {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let now = cx.background_executor().now();
        let press = window.use_keyed_state("press", cx, |_, _| Press::new(now));
        *self.press.borrow_mut() = Some(press.downgrade());
        let (mut scale, mut turn) = (1., self.turn);
        if !cx.reduce_motion() {
            // Not `update` with a notification, which would draw for ever.
            let moves = press.update(cx, |press, _| press.advance(now));
            scale = press.read(cx).spring.position;
            let left = self.popped.and_then(|since| pop(since, now));
            if let Some(left) = left {
                scale *= 1. - 0.5 * left;
                turn -= 0.6 * left;
            }
            if moves || left.is_some() {
                window.request_animation_frame();
            }
        }
        let shape = Transformation::scale(size(scale, scale)).with_rotation(radians(turn));
        div()
            .relative()
            .flex_none()
            .child(self.icon.with_transformation(shape))
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        // Wherever the button of the mouse comes up.
                        let up = press.clone();
                        window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                            if phase.capture() && e.button == MouseButton::Left {
                                let_go(&up, cx);
                            }
                        });
                        // It may have come up while this did not show.
                        window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                            if phase.capture() && e.pressed_button != Some(MouseButton::Left) {
                                let_go(&press, cx);
                            }
                        });
                    },
                )
                .absolute()
                .size_0(),
            )
    }
}
