//! The ground of the picked row of a list, which glides from row to row.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, Hsla, IntoElement, Pixels, Styled, Window, canvas, ease_out_quint, fill, point,
    size,
};

const GLIDE: Duration = Duration::from_millis(150);

/// Draws one ground for a whole list, below all of its rows, so that it can
/// pass under their text. Put [`ground`](Self::ground) where it is painted
/// before the rows, and [`row`](Self::row) into the picked one.
///
/// Only the mouse makes it glide. With the keyboard it is there at once, as
/// is one that was in no row before.
pub struct Glide<K>(Rc<Cell<State<K>>>);

struct State<K> {
    /// The picked row of this frame.
    row: Option<(K, Bounds<Pixels>)>,
    /// The ground of the last frame.
    last: Option<Ground<K>>,
}

#[derive(Clone, Copy)]
struct Ground<K> {
    key: K,
    seen: Bounds<Pixels>,
    /// How far from the row it began, and when.
    from: Option<(Bounds<Pixels>, Instant)>,
}

impl<K> Default for Glide<K> {
    fn default() -> Self {
        Self(Rc::default())
    }
}

impl<K> Clone for Glide<K> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<K: Copy + PartialEq + 'static> Glide<K> {
    /// Marks the row it is put into, which is known by `key`.
    pub fn row(&self, key: K) -> impl IntoElement + use<K> {
        let glide = self.clone();
        canvas(
            move |bounds, _, _| {
                let last = glide.0.take().last;
                let row = Some((key, bounds));
                glide.0.set(State { row, last });
            },
            |_, _, _, _| (),
        )
        .absolute()
        .inset_0()
    }

    /// The ground itself. It takes no room.
    pub fn ground<C: Into<Hsla>>(&self, colour: C, corner: Pixels) -> impl IntoElement + use<K, C> {
        let (glide, colour) = (self.clone(), colour.into());
        canvas(
            |_, _, _| (),
            move |_, _, window, cx| {
                if let Some(bounds) = glide.step(window, cx) {
                    window.paint_quad(fill(bounds, colour).corner_radii(corner));
                }
            },
        )
        .absolute()
        .size_0()
    }

    /// Where the ground is now. All rows have told their places by then, as
    /// nothing is painted before.
    fn step(&self, window: &Window, cx: &App) -> Option<Bounds<Pixels>> {
        let State { row, last } = self.0.take();
        let (key, place) = row?;
        let now = cx.background_executor().now();
        let from = match last {
            Some(last) if last.key == key => last.from,
            Some(last) if !window.last_input_was_keyboard() && !cx.reduce_motion() => {
                Some((apart(last.seen, place), now))
            }
            _ => None,
        };
        let from = from.filter(|(_, since)| now.saturating_duration_since(*since) < GLIDE);
        let seen = from.map_or(place, |(from, since)| {
            window.request_animation_frame();
            let t = now.saturating_duration_since(since).as_secs_f32() / GLIDE.as_secs_f32();
            on_the_way(place, from, 1. - ease_out_quint()(t))
        });
        let last = Some(Ground { key, seen, from });
        self.0.set(State { row: None, last });
        Some(seen)
    }
}

impl<K> Default for State<K> {
    fn default() -> Self {
        Self {
            row: None,
            last: None,
        }
    }
}

fn apart(from: Bounds<Pixels>, to: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds {
        origin: from.origin - to.origin,
        size: size(
            from.size.width - to.size.width,
            from.size.height - to.size.height,
        ),
    }
}

fn on_the_way(to: Bounds<Pixels>, from: Bounds<Pixels>, left: f32) -> Bounds<Pixels> {
    Bounds {
        origin: to.origin + point(from.origin.x * left, from.origin.y * left),
        size: size(
            to.size.width + from.size.width * left,
            to.size.height + from.size.height * left,
        ),
    }
}
