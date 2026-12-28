//! What opens over the window and closes again: menus, bars and dialogs.
//!
//! A closed one stays in sight for a moment and fades. It is only a picture
//! then: nothing can be clicked on it, what is below it can.

use std::ops::Deref;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, ContentMask, Element, ElementId, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, Point, Styled, Window, ease_out_quint, point, px, size,
};

const OPENING: Duration = Duration::from_millis(150);

/// Less, as nobody waits for something to be gone.
const CLOSING: Duration = Duration::from_millis(120);

/// Holds a `T` while it is open, and what is left of it while it fades. Reads
/// like an `Option<T>` that is empty as soon as it was closed.
pub struct Fading<T> {
    open: Option<T>,
    closed: Option<T>,
    /// When it was opened or closed last, and how much of it showed then.
    since: Option<Instant>,
    from: f32,
}

/// How something that is [`Fading`] has to be drawn now.
#[derive(Clone, Copy, Debug)]
pub struct Stage {
    /// How much of it shows, from 0 to 1.
    pub shown: f32,
    /// Whether it is open, and not only a picture.
    pub live: bool,
}

impl<T> Default for Fading<T> {
    fn default() -> Self {
        Self {
            open: None,
            closed: None,
            since: None,
            from: 0.,
        }
    }
}

impl<T> Deref for Fading<T> {
    type Target = Option<T>;

    fn deref(&self) -> &Option<T> {
        &self.open
    }
}

impl<T> Fading<T> {
    /// Shows `value`. In place of an open one it is there at once, and one
    /// that is closing comes back from where it is.
    pub fn open(&mut self, value: T, cx: &App) {
        if self.open.is_none() {
            self.turn(cx);
        }
        self.open = Some(value);
        self.closed = None;
    }

    /// Closes it, and gives what it leaves behind.
    pub fn close(&mut self, cx: &App) -> Option<&mut T> {
        let value = self.open.take()?;
        self.closed = Some(value);
        // It was open until now.
        self.from = Self::opened(self.from, self.since, cx);
        self.since = Some(cx.background_executor().now());
        self.closed.as_mut()
    }

    /// Takes it away without a trace, as something else takes its place.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// The open one.
    pub fn as_mut(&mut self) -> Option<&mut T> {
        self.open.as_mut()
    }

    /// The open one, or else the one that fades.
    pub fn last(&self) -> Option<&T> {
        self.open.as_ref().or(self.closed.as_ref())
    }

    /// What to draw. Asks for the next frame while it moves.
    pub fn draw(&self, window: &mut Window, cx: &App) -> Option<(&T, Stage)> {
        let live = self.open.is_some();
        let value = self.last()?;
        let shown = self.shown(cx);
        if !live && shown <= 0. {
            return None;
        }
        if !live || shown < 1. {
            window.request_animation_frame();
        }
        Some((value, Stage { shown, live }))
    }

    /// Lets go of one that has faded. Call this before drawing.
    pub fn sweep(&mut self, cx: &App) {
        if self.closed.is_some() && self.shown(cx) <= 0. {
            self.clear();
        }
    }

    fn turn(&mut self, cx: &App) {
        self.from = self.shown(cx);
        self.since = Some(cx.background_executor().now());
    }

    fn shown(&self, cx: &App) -> f32 {
        if self.open.is_some() {
            Self::opened(self.from, self.since, cx)
        } else if self.closed.is_some() {
            let left = 1. - passed(self.since, CLOSING, cx);
            // Slower at the end, but gone in time.
            self.from * left * left
        } else {
            0.
        }
    }

    fn opened(from: f32, since: Option<Instant>, cx: &App) -> f32 {
        let t = passed(since, OPENING, cx);
        if t >= 1. {
            return 1.;
        }
        // Never quite 1 before the end, or the last frame would be missing.
        (from + (1. - from) * ease_out_quint()(t)).min(0.999)
    }
}

/// How much of `whole` has gone by, from 0 to 1.
fn passed(since: Option<Instant>, whole: Duration, cx: &App) -> f32 {
    let Some(since) = since.filter(|_| !cx.reduce_motion()) else {
        return 1.;
    };
    let passed = cx.background_executor().now() - since;
    (passed.as_secs_f32() / whole.as_secs_f32()).min(1.)
}

impl Stage {
    /// `element` on its way in from `from`, or back there.
    pub fn slide<E: Styled + IntoElement>(self, element: E, from: Point<Pixels>) -> AnyElement {
        let left = 1. - self.shown;
        self.picture(
            element
                .relative()
                .left(from.x * left)
                .top(from.y * left)
                .opacity(self.shown),
        )
    }

    /// Lets the mouse through `element` while it closes.
    pub fn picture(self, element: impl IntoElement) -> AnyElement {
        let element = element.into_any_element();
        if self.live {
            element
        } else {
            Picture(element).into_any_element()
        }
    }
}

/// Draws an element that the mouse does not find.
struct Picture(AnyElement);

impl IntoElement for Picture {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Picture {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.0.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // The places for the mouse are cut to this; what is painted is not.
        let nowhere = Bounds::new(point(px(-1e6), px(-1e6)), size(px(0.), px(0.)));
        window.with_content_mask(Some(ContentMask { bounds: nowhere }), |window| {
            self.0.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0.paint(window, cx);
    }
}
