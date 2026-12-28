//! The themes to choose from, each as a small picture of the window.

use gpui::{
    Bounds, Context, Div, ElementId, FontWeight, InteractiveElement as _, IntoElement,
    KeyDownEvent, ParentElement as _, Path, PathBuilder, Pixels, Point, Role, ScrollHandle,
    Stateful, StatefulInteractiveElement as _, Styled as _, Toggled, Window, canvas, div, point,
    prelude::FluentBuilder as _, relative, rgb,
};

use super::{Shell, controls::ring_beside, outline::turn, parts::icon};
use crate::{
    theme::{Palette, mix},
    themes::{self, themes},
    zoom::{Layout, px},
};

/// How high the drawing of a window is, and the picture that shows it.
const HEIGHT: f32 = 88.;
const SHOWN: f32 = 56.;

impl Shell {
    pub(super) fn theme_tiles(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let most = match self.layout() {
            _ if self.width < 280. => 1,
            _ if self.width < 340. => 2,
            Layout::Tiny => 3,
            Layout::Narrow => 4,
            Layout::Wide => 6,
        };
        // No theme is alone in the last row, also when the user has added some.
        let many = themes().len();
        let columns = (2..=most).rev().find(|columns| many % columns != 1);
        let columns = columns.unwrap_or(most);
        let now = self.settings.theme.as_deref();
        let on = themes().iter().position(|theme| Some(theme.name) == now);
        let on = on.unwrap_or(0);
        let page = &self.settings_page;
        let focused = page.themes.is_focused(window) && window.last_input_was_keyboard();
        let keys = cx.listener(move |this, e: &KeyDownEvent, _, cx| {
            let last = themes().len() - 1;
            let next = match e.keystroke.key.as_str() {
                _ if e.keystroke.modifiers.modified() => return,
                "left" => on.saturating_sub(1),
                "right" => (on + 1).min(last),
                "up" => on.checked_sub(columns).unwrap_or(on),
                "down" if on + columns <= last => on + columns,
                "down" => on,
                "home" => 0,
                "end" => last,
                _ => return,
            };
            cx.stop_propagation();
            if next != on {
                this.set_theme(themes()[next].name, cx);
            }
        });
        let tiles = themes().iter().enumerate().map(|(ix, theme)| {
            let tile = self.theme_tile(theme, ix == on, focused, cx);
            // The arrows can leave the window at the bottom or the top.
            tile.when(ix == on && focused, |d| {
                d.relative().child(reveal(page.scroll.clone(), theme.name))
            })
        });
        let tiles = div()
            .id("themes")
            .role(Role::RadioGroup)
            .track_focus(&page.themes)
            .on_key_down(keys)
            .pt(px(12.))
            .pb(px(14.))
            // The ring of a tile stands out by this much.
            .mx(px(-5.))
            .grid()
            .grid_cols(columns as u16)
            .gap_x(px(8.))
            .gap_y(px(12.))
            .children(tiles);
        let problems = themes::problems();
        div().child(tiles).when(!problems.is_empty(), |d| {
            d.child(
                div()
                    .pb(px(14.))
                    .text_size(px(13.))
                    .line_height(px(19.))
                    .text_color(rgb(self.palette.warning()))
                    .child(problems.join("\n")),
            )
        })
    }

    fn theme_tile(
        &self,
        theme: &'static Palette,
        on: bool,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let p = &self.palette;
        let (name, ground) = (theme.name, p.card());
        let (edge, hover) = match on {
            true => (p.accent, p.accent),
            false => (ground, p.on_page(0.2)),
        };
        div()
            .id(name)
            .role(Role::RadioButton)
            .aria_label(name)
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .group(name)
            .min_w_0()
            .cursor_pointer()
            .child(
                div()
                    .rounded(px(13.))
                    .p(px(3.))
                    .border_2()
                    .border_color(rgb(edge))
                    .bg(rgb(ground))
                    .when(on && focused, |d| d.shadow(ring_beside(ground, p)))
                    .group_hover(name, move |d| d.border_color(rgb(hover)))
                    .child(small_window(theme)),
            )
            .child(
                div()
                    .mt(px(4.))
                    .mx(px(5.))
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(name)
                    .when(on, |d| d.child(icon("check", p.accent).size(px(15.)))),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.set_theme(name, cx)))
    }
}

/// Scrolls until its parent is visible, once each time that the keyboard gets
/// there.
fn reveal(scroll: ScrollHandle, id: &'static str) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            let key = ElementId::from((ElementId::from("reveal"), id));
            window.with_global_id(key, |key, window| {
                window.with_element_state(key, |done: Option<()>, window| {
                    if done.is_none() {
                        let (view, margin) = (scroll.bounds(), px(20.));
                        let below = (bounds.bottom() + margin - view.bottom()).max(Pixels::ZERO);
                        let above = (view.top() + margin - bounds.top()).max(Pixels::ZERO);
                        if below > Pixels::ZERO || above > Pixels::ZERO {
                            let offset = scroll.offset();
                            scroll.set_offset(point(offset.x, offset.y - below + above));
                            window.on_next_frame(|window, _| window.refresh());
                        }
                    }
                    ((), ())
                })
            });
        },
        |_, _, _, _| (),
    )
    .absolute()
    .inset_0()
}

/// A length in the drawing.
fn drawn(length: f32) -> Pixels {
    px(length * SHOWN / HEIGHT)
}

/// A row with a download, under the field and a tab, in the colours of `t`.
fn small_window(t: &'static Palette) -> Div {
    let px = drawn;
    let bar = |left: f32, top: f32, height: f32, colour: u32| {
        div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .h(px(height))
            .bg(rgb(colour))
    };
    div()
        .relative()
        .h(px(HEIGHT))
        .w_full()
        .rounded(crate::zoom::px(8.))
        .overflow_hidden()
        .bg(rgb(t.shell))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    if let Some(sheet) = sheet(bounds) {
                        window.paint_path(sheet, rgb(t.page));
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .child(
            bar(22., 30., 14., t.on_page(0.1))
                .right_0()
                .rounded_l(px(4.)),
        )
        .child(
            bar(22., 54., 18., t.on_page(0.16))
                .w(px(32.))
                .rounded(px(3.)),
        )
        .child(
            // The words and the bar are a part of the room that is there.
            div()
                .absolute()
                .left(px(62.))
                .right_0()
                .top_0()
                .bottom_0()
                .child(
                    bar(0., 56., 4., t.on_page(0.62))
                        .w(relative(0.48))
                        .rounded(px(2.)),
                )
                .child(
                    bar(0., 67., 3., mix(t.ink, t.page, 0.14))
                        .right_0()
                        .rounded_l(px(1.5)),
                )
                .child(
                    bar(0., 67., 3., t.accent)
                        .w(relative(0.57))
                        .rounded(px(1.5)),
                ),
        )
}

/// The sheet with its tab. It runs out of the picture at the right and at the
/// bottom, where only the corner of the picture itself is round.
fn sheet(picture: Bounds<Pixels>) -> Option<Path<Pixels>> {
    let (origin, px) = (picture.origin, drawn);
    let to = |(x, y): (f32, f32)| {
        (
            origin.x.as_f32() + px(x).as_f32(),
            origin.y.as_f32() + px(y).as_f32(),
        )
    };
    let right = picture.size.width.as_f32() / px(1.).as_f32();
    let at = |spot| -> Point<Pixels> {
        let (x, y) = to(spot);
        point(gpui::px(x), gpui::px(y))
    };
    let mut path = PathBuilder::fill();
    let start = (8., HEIGHT);
    path.move_to(at(start));
    let mut from = start;
    // Where a straight line ends, where the curve after it does, and whether
    // that begins sideways.
    let edges = [
        ((8., 24.), (14., 18.), false),
        ((16., 18.), (20., 14.), true),
        ((20., 12.), (24., 8.), false),
        ((56., 8.), (60., 12.), true),
        ((60., 14.), (64., 18.), false),
        ((right, 18.), (right, 18.), true),
        ((right, HEIGHT - 8.), (right - 8., HEIGHT), false),
    ];
    for (straight, curve, flat) in edges {
        if straight != from {
            path.line_to(at(straight));
        }
        if curve != straight {
            turn(&mut path, to(straight), to(curve), flat);
        }
        from = curve;
    }
    path.close();
    path.build().ok()
}
