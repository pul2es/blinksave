//! The outline of the page sheet and its active tab.

use gpui::{Bounds, Path, PathBuilder, Pixels, Point, point, px};

type Spot = (f32, f32);

fn at((x, y): Spot) -> Point<Pixels> {
    point(px(x), px(y))
}

/// The sheet and its active tab as one shape, so that no seam shows between
/// them. `foot` is the outward curve where the tab meets the sheet. Beside the
/// tab the sheet needs room for its own corner and the foot. With less room
/// both shrink by the same ratio; with none, tab and sheet share one edge.
pub fn sheet_outline(
    sheet: Bounds<Pixels>,
    tab: Option<Bounds<Pixels>>,
    corner: f32,
    foot: f32,
    scale: f32,
) -> Option<Path<Pixels>> {
    // Straight edges lie on whole device pixels, else they look blurred.
    let snap = |v: Pixels| (v.as_f32() * scale).round() / scale;
    let (left, top) = (snap(sheet.left()), snap(sheet.top()));
    let (right, bottom) = (snap(sheet.right()), snap(sheet.bottom()));
    let (mut left_corner, mut right_corner) = (corner, corner);
    let mut path = PathBuilder::fill();

    let step = tab.map(|tab| {
        // A step too small for a real curve would look broken, so the edges
        // line up instead.
        let near = 0.45 * (corner + foot);
        let (mut l, mut r) = (snap(tab.left()).max(left), snap(tab.right()).min(right));
        if l - left < near {
            l = left;
        }
        if right - r < near {
            r = right;
        }
        let share = |room: f32| {
            let k = (room / (corner + foot)).clamp(0., 1.);
            (corner * k, foot * k)
        };
        let (left_foot, right_foot);
        (left_corner, left_foot) = share(l - left);
        (right_corner, right_foot) = share(right - r);
        (l, r, snap(tab.top()), left_foot, right_foot)
    });

    path.move_to(at((left, top + left_corner)));
    turn(
        &mut path,
        (left, top + left_corner),
        (left + left_corner, top),
        false,
    );
    if let Some((l, r, t, left_foot, right_foot)) = step {
        let c = corner.min((r - l) / 2.);
        path.line_to(at((l - left_foot, top)));
        turn(&mut path, (l - left_foot, top), (l, top - left_foot), true);
        path.line_to(at((l, t + c)));
        turn(&mut path, (l, t + c), (l + c, t), false);
        path.line_to(at((r - c, t)));
        turn(&mut path, (r - c, t), (r, t + c), true);
        path.line_to(at((r, top - right_foot)));
        turn(
            &mut path,
            (r, top - right_foot),
            (r + right_foot, top),
            false,
        );
    }
    path.line_to(at((right - right_corner, top)));
    turn(
        &mut path,
        (right - right_corner, top),
        (right, top + right_corner),
        true,
    );
    path.line_to(at((right, bottom - corner)));
    turn(
        &mut path,
        (right, bottom - corner),
        (right - corner, bottom),
        false,
    );
    path.line_to(at((left + corner, bottom)));
    turn(
        &mut path,
        (left + corner, bottom),
        (left, bottom - corner),
        true,
    );
    path.close();
    path.build().ok()
}

/// A quarter circle between two points. It starts sideways when `flat`, else
/// upwards or downwards.
pub(super) fn turn(path: &mut PathBuilder, from: Spot, to: Spot, flat: bool) {
    /// Bends a cubic curve into a quarter circle.
    const K: f32 = 0.5523;
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    if dx.abs() < 0.05 || dy.abs() < 0.05 {
        return path.line_to(at(to));
    }
    let (a, b) = if flat {
        ((from.0 + dx * K, from.1), (to.0, to.1 - dy * K))
    } else {
        ((from.0, from.1 + dy * K), (to.0 - dx * K, to.1))
    };
    path.cubic_bezier_to(at(to), at(a), at(b));
}
