//! Buttons and the other things that are pressed. Their grounds are ink over
//! whatever lies below, so they look the same on a row under the mouse.

use gpui::{
    App, BoxShadow, ClickEvent, Div, ElementId, FontWeight, InteractiveElement as _, MouseButton,
    ParentElement as _, Role, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _,
    Svg, Toggled, Window, div, point, prelude::FluentBuilder as _, rgb, transparent_black,
};

use super::parts::{icon, tabular};
use crate::{
    lively::Lively,
    theme::{Palette, mix},
    zoom::px,
};

/// In the settings a control is at least this wide, so that their left edges
/// are in one line too.
pub const LEAST: f32 = 116.;

/// The ground of a control at rest, under the mouse, and pressed or open.
const REST: f32 = 0.08;
const HOVER: f32 = 0.13;
const PRESSED: f32 = 0.18;

/// Shows where the keyboard is, everywhere in the window.
pub fn ring(p: &Palette) -> u32 {
    mix(p.accent, p.page, 0.8)
}

/// The same around something that has the colour of the ring itself: there is
/// a gap between them, in the colour of the `ground` on which it lies.
pub fn ring_beside(ground: u32, p: &Palette) -> Vec<BoxShadow> {
    let around = |colour, reach| BoxShadow {
        color: rgb(colour).into(),
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(reach),
        inset: false,
    };
    vec![around(ring(p), 4.), around(ground, 2.)]
}

/// What all controls share. The border is the ring for the keyboard; at rest
/// the ground shows through it. A press must not take the caret out of a field.
fn control(id: impl Into<ElementId>, role: Role, p: &Palette) -> Stateful<Div> {
    let ring = rgb(ring(p));
    plain_control(id, role).focus_visible(move |d| d.border_color(ring))
}

fn plain_control(id: impl Into<ElementId>, role: Role) -> Stateful<Div> {
    div()
        .id(id)
        .role(role)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .whitespace_nowrap()
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .tab_index(0)
        .border_2()
        .border_color(transparent_black())
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
}

/// A square button with an icon, for the page and what floats over it. Tell
/// what it does with `.aria_label()` and `.tooltip()`.
pub fn small_button(id: impl Into<ElementId>, name: &str, p: &Palette) -> Stateful<Div> {
    small_button_with(id, Lively::new(small_sign(name, p)), p)
}

/// The icon of a small button.
pub fn small_sign(name: &str, p: &Palette) -> Svg {
    icon(name, p.on_page(0.74)).size(px(17.))
}

pub fn small_button_with(id: impl Into<ElementId>, sign: Lively, p: &Palette) -> Stateful<Div> {
    small(id, sign, false, p)
}

/// A small button for a menu. It stays pressed while the menu is `open`.
pub fn small_menu_button(
    id: impl Into<ElementId>,
    name: &str,
    open: bool,
    p: &Palette,
) -> Stateful<Div> {
    small(id, Lively::new(small_sign(name, p)), open, p)
        .aria_expanded(open)
        .when(open, |d| d.bg(p.over(PRESSED)))
}

fn small(id: impl Into<ElementId>, sign: Lively, open: bool, p: &Palette) -> Stateful<Div> {
    let (hover, pressed) = (p.over(if open { PRESSED } else { 0.1 }), p.over(PRESSED));
    let button = control(id, Role::Button, p)
        .size(px(28.))
        .rounded(px(7.))
        .hover(move |d| d.bg(hover))
        .active(move |d| d.bg(pressed));
    sign.on(button)
}

/// A button with a word; `main` is the one that is suggested. 34 high.
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    main: bool,
    p: &Palette,
) -> Stateful<Div> {
    if main {
        // Fields, and rows with the keyboard, have this ground.
        return main_button(id, label, p.row_hovered(), p);
    }
    let label = label.into();
    let (hover, pressed) = (p.over(HOVER), p.over(PRESSED));
    control(id, Role::Button, p)
        .aria_label(label.clone())
        .h(px(34.))
        .px(px(13.))
        .rounded(px(8.))
        .child(label)
        .bg(p.over(REST))
        .text_color(rgb(p.ink))
        .hover(move |d| d.bg(hover))
        .active(move |d| d.bg(pressed))
}

/// The suggested one, on this ground.
pub fn main_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    ground: u32,
    p: &Palette,
) -> Stateful<Div> {
    let (label, ring) = (label.into(), ring_beside(ground, p));
    let (rest, ink) = (p.accent, p.on_accent);
    plain_control(id, Role::Button)
        .focus_visible(move |d| d.shadow(ring.clone()))
        .aria_label(label.clone())
        .h(px(34.))
        .px(px(13.))
        .rounded(px(8.))
        .child(label)
        .bg(rgb(rest))
        .text_color(rgb(ink))
        .hover(move |d| d.bg(rgb(mix(ink, rest, 0.1))))
        .active(move |d| d.bg(rgb(mix(ink, rest, 0.2))))
}

/// The same for a row of a list. 30 high.
pub fn row_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    main: bool,
    p: &Palette,
) -> Stateful<Div> {
    button(id, label, main, p).h(px(30.)).px(px(11.))
}

/// The main one of a row when there is nothing to do it with. It keeps its
/// place, and the keyboard if it had it.
pub fn none_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    p: &Palette,
) -> Stateful<Div> {
    let (ground, ring) = (mix(p.accent, p.page, 0.25), ring_beside(p.row_hovered(), p));
    plain_control(id, Role::Button)
        .focus_visible(move |d| d.shadow(ring.clone()))
        .h(px(30.))
        .px(px(11.))
        .rounded(px(8.))
        .bg(rgb(ground))
        .text_color(rgb(p.small_on(ground)))
        .cursor_default()
        .child(label.into())
}

/// How high a control is: 30 in a row of a list, 34 in the settings.
#[derive(Clone, Copy, PartialEq)]
pub enum Size {
    Row,
    Settings,
}

/// Opens a menu, and shows the `value` that is chosen there. `name` says of
/// what, for screen readers. `open`: the menu is there.
pub fn list_button(
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    value: impl Into<SharedString>,
    size: Size,
    open: bool,
    p: &Palette,
) -> Stateful<Div> {
    let value = value.into();
    let (hover, pressed) = (p.over(if open { PRESSED } else { HOVER }), p.over(PRESSED));
    let button = control(id, Role::ComboBox, p)
        .aria_label(name)
        .aria_value(value.clone())
        .aria_expanded(open)
        .rounded(px(8.))
        .bg(p.over(if open { PRESSED } else { REST }))
        .text_color(rgb(p.ink))
        .hover(move |d| d.bg(hover))
        .active(move |d| d.bg(pressed));
    let button = match size {
        Size::Row => button
            .h(px(30.))
            .pl(px(9.))
            .pr(px(7.))
            .gap(px(6.))
            .text_size(px(13.)),
        Size::Settings => button
            .h(px(34.))
            .min_w(px(LEAST))
            .justify_between()
            .pl(px(12.))
            .pr(px(10.))
            .gap(px(8.)),
    };
    button
        .child(div().min_w_0().truncate().child(value))
        .child(icon("caret-down", p.on_page(0.6)).size(px(12.)).flex_none())
}

/// Some choices side by side, of which one holds. `pick` gets its number.
pub fn segmented(
    id: impl Into<ElementId>,
    options: &[&'static str],
    chosen: usize,
    size: Size,
    p: &Palette,
    pick: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let pick = std::rc::Rc::new(pick);
    let option = |(ix, label): (usize, &&'static str)| {
        let (label, on, pick) = (*label, ix == chosen, pick.clone());
        let (hover, pressed) = (p.over(REST), p.over(HOVER));
        control(ix, Role::RadioButton, p)
            .aria_label(label)
            .aria_toggled(toggled(on))
            .rounded(px(5.))
            .map(|d| match size {
                Size::Row => d.h(px(24.)).px(px(8.)).text_size(px(13.)),
                // Two short ones share the least width equally.
                Size::Settings => d.h(px(28.)).px(px(11.)).min_w(px((LEAST - 9.) / 2.)),
            })
            .map(|d| match on {
                true => d.bg(p.over(0.16)).text_color(rgb(p.ink)),
                false => d
                    .text_color(rgb(p.on_page(0.78)))
                    .hover(move |d| d.bg(hover))
                    .active(move |d| d.bg(pressed)),
            })
            .flex_grow_1()
            .child(label)
            .on_click(move |_, window, cx| pick(ix, window, cx))
    };
    div()
        .id(id)
        .role(Role::RadioGroup)
        .flex()
        .flex_none()
        .p(px(3.))
        .gap(px(if size == Size::Row { 2. } else { 3. }))
        .when(size == Size::Settings, |d| d.min_w(px(LEAST)))
        .rounded(px(8.))
        .bg(p.over(REST))
        .children(options.iter().enumerate().map(option))
}

fn toggled(on: bool) -> Toggled {
    if on { Toggled::True } else { Toggled::False }
}

/// A value between a minus and a plus. `least` and `most`: it is at that end.
/// `name` says of what, for screen readers. `step` gets -1 or 1.
pub fn stepper(
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    value: impl Into<SharedString>,
    least: bool,
    most: bool,
    p: &Palette,
    step: impl Fn(i32, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let (name, value) = (name.into(), value.into());
    let step = std::rc::Rc::new(step);
    let end = |id: &'static str, sign, word: &str, way: i32, off: bool| {
        let step = step.clone();
        let label = SharedString::from(format!("{name}: {word}"));
        let shade = if off { 0.28 } else { 0.74 };
        let sign = Lively::new(icon(sign, p.on_page(shade)).size(px(14.)));
        if off {
            // It keeps its place, and the keyboard if it had it.
            return control(id, Role::Button, p)
                .aria_label(label)
                .aria_value(value.clone())
                .size(px(28.))
                .rounded(px(5.))
                .cursor_default()
                .child(sign);
        }
        small_button_with(id, sign, p)
            .aria_label(label)
            .aria_value(value.clone())
            .rounded(px(5.))
            .on_click(move |_: &ClickEvent, window, cx| step(way, window, cx))
    };
    let shown = tabular(div())
        .min_w(px(48.))
        .flex()
        .justify_center()
        .font_weight(FontWeight::MEDIUM)
        .child(value.clone());
    div()
        .id(id)
        .role(Role::SpinButton)
        .aria_label(name.clone())
        .aria_value(value.clone())
        .h(px(34.))
        .min_w(px(LEAST))
        .p(px(3.))
        .rounded(px(8.))
        .flex()
        .flex_none()
        .items_center()
        .justify_between()
        .bg(p.over(REST))
        .child(end("less", "minus", "less", -1, least))
        .child(shown)
        .child(end("more", "plus", "more", 1, most))
}

/// How many of the things that a checkbox stands for are taken.
#[derive(Clone, Copy, PartialEq)]
pub enum Ticked {
    None,
    Some,
    All,
}

/// Only the box. The row around it is what is clicked.
pub fn checkbox(ticked: Ticked, p: &Palette) -> Div {
    let sign = match ticked {
        Ticked::None => None,
        Ticked::Some => Some("minus"),
        Ticked::All => Some("check"),
    };
    div()
        .size(px(18.))
        .flex_none()
        .rounded(px(5.))
        .flex()
        .items_center()
        .justify_center()
        .map(|d| match sign {
            Some(sign) => d
                .bg(rgb(p.accent))
                .child(icon(sign, p.on_accent).size(px(13.))),
            None => d.border(px(1.5)).border_color(rgb(p.on_page(0.48))),
        })
}
