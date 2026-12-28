//! Small pieces that the parts of the window share.

use std::{
    cell::Cell,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{
    AccessibleAction, Anchor, AnyElement, AnyView, App, AppContext as _, Bounds, BoxShadow,
    Context, Div, Element, ElementId, EmptyView, FocusHandle, Font, FontFeatures, FontWeight,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, Point, Render, Role,
    SharedString, Size, Stateful, StatefulInteractiveElement, Styled, Svg, TextRun, Window,
    WindowControlArea, anchored, black, canvas, div, ease_out_quint, font, point,
    prelude::FluentBuilder as _, relative, rgb, size, svg,
};
use gpui_component::{
    FocusTrapElement as _,
    scroll::{Scrollbar, ScrollbarHandle, ScrollbarMode},
};

use crate::{
    fading::Stage,
    lively::Lively,
    theme::{FONT, Palette, mix},
    zoom::px,
};

/// Where an element was laid out in this frame.
pub type Spot = Rc<Cell<Option<Bounds<Pixels>>>>;

/// Fills its parent and reports the bounds before anything is painted.
pub fn spot(at: &Spot) -> impl IntoElement + use<> {
    let at = at.clone();
    canvas(move |bounds, _, _| at.set(Some(bounds)), |_, _, _, _| ())
        .absolute()
        .inset_0()
}

/// The room beside the scrollbar, and its width.
const BAR_MARGIN: f32 = 2.;
const BAR: f32 = 8.;

/// What is free below it.
const BAR_END: f32 = 8.;

/// A list as the scrollbar has to see it. The bar is shorter than the list, and
/// would take the difference for something to scroll.
#[derive(Clone)]
struct Shorter<H> {
    list: H,
    by: Pixels,
}

impl<H: ScrollbarHandle> ScrollbarHandle for Shorter<H> {
    fn offset(&self) -> Point<Pixels> {
        self.list.offset()
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        self.list.set_offset(offset);
    }

    fn content_size(&self) -> Size<Pixels> {
        let all = self.list.content_size();
        size(all.width, all.height - self.by)
    }

    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.list.viewport_bounds()
    }

    fn start_drag(&self) {
        self.list.start_drag();
    }

    fn end_drag(&self) {
        self.list.end_drag();
    }
}

/// The scrollbar at the right edge of the sheet, beside the column and so over
/// none of its buttons. Its parent is as wide as the sheet and as high as the
/// list. `top` is free above it.
#[track_caller]
pub fn bar_beside<H>(list: &H, top: f32, p: &Palette) -> Div
where
    H: ScrollbarHandle + Clone + 'static,
{
    let (still, held) = (rgb(p.on_page(0.3)), rgb(p.on_page(0.45)));
    let bar = Scrollbar::vertical(&Shorter {
        list: list.clone(),
        by: px(top + BAR_END),
    })
    .mode(ScrollbarMode::Always)
    .viewport_from_layout()
    .styles(|styles| {
        styles
            .track(|track| track.width(px(BAR)))
            .thumb(|thumb| {
                thumb
                    .bg(still)
                    .width(px(BAR - 3.))
                    .inset(px(1.5))
                    .min_length(px(48.))
            })
            .thumb_hover(|thumb| thumb.bg(held).width(px(BAR - 2.)).inset(px(1.)))
            .thumb_active(|thumb| thumb.bg(held).width(px(BAR - 2.)).inset(px(1.)))
    });
    let list = list.clone();
    div()
        .absolute()
        .top(px(top))
        .bottom(px(BAR_END))
        .right(px(BAR_MARGIN))
        .w(px(BAR))
        // The list gets the wheel only over itself.
        .on_scroll(move |e, window, cx| {
            let was = list.offset();
            let most =
                (list.content_size().height - list.viewport_bounds().size.height).max(gpui::px(0.));
            let y = was.y + e.delta.pixel_delta(window.line_height()).y;
            let y = y.clamp(-most, gpui::px(0.));
            if y != was.y {
                list.set_offset(point(was.x, y));
                cx.stop_propagation();
                window.refresh();
            }
        })
        .child(bar)
}

/// Scrolls `list` so far that `row` is seen whole, when the keyboard comes to
/// the row or to something in it. The mouse never moves the list this way.
/// `key` is the row's own in this list.
pub fn follow_focus<H>(
    row: Stateful<Div>,
    key: impl Into<ElementId>,
    list: &H,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div>
where
    H: ScrollbarHandle + Clone,
{
    let state = window.use_keyed_state(key, cx, |_, cx| {
        (cx.focus_handle(), Rc::new(Cell::new(false)))
    });
    let (focus, had) = state.read(cx).clone();
    let list = list.clone();
    row.relative()
        .track_focus(&focus)
        // A click beside its buttons leaves the keyboard where it was.
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .child(
            canvas(
                move |row, window, cx| {
                    let has = focus.contains_focused(window, cx);
                    if has && !had.replace(has) && window.last_input_was_keyboard() {
                        bring_into_view(&list, row, window);
                    }
                    had.set(has);
                },
                |_, _, _, _| (),
            )
            .absolute()
            .inset_0(),
        )
}

fn bring_into_view(list: &impl ScrollbarHandle, row: Bounds<Pixels>, window: &mut Window) {
    let (view, was, margin) = (list.viewport_bounds(), list.offset(), px(8.));
    let above = view.top() + margin - row.top();
    let below = row.bottom() - (view.bottom() - margin);
    // The top counts more if it does not fit.
    let by = if above > gpui::px(0.) {
        above
    } else {
        -below.max(gpui::px(0.)).min(-above)
    };
    let most = (list.content_size().height - view.size.height).max(gpui::px(0.));
    let y = (was.y + by).clamp(-most, gpui::px(0.));
    if y != was.y {
        list.set_offset(point(was.x, y));
        window.request_animation_frame();
    }
}

pub fn icon(name: &str, colour: u32) -> Svg {
    svg()
        .path(SharedString::from(format!("{name}.svg")))
        .size(px(18.))
        .flex_none()
        .text_color(rgb(colour))
}

/// An icon that stands beside words. The letters of Commissioner sit low in
/// their line, so it goes 1 down to share their middle.
pub fn beside_words(icon: impl IntoElement) -> Div {
    div().relative().top(px(1.)).flex_none().child(icon)
}

/// Figures of one width, for numbers that move. Elsewhere they look loose.
pub fn tabular<E: Styled>(element: E) -> E {
    element.font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
}

/// The size of small text in a row.
pub fn small_line(ink: u32) -> Div {
    div()
        .text_size(px(12.5))
        .line_height(px(18.))
        .text_color(rgb(ink))
}

/// How long things move. They only fade and slide, and take keys and clicks
/// from the first frame.
const MOVE: Duration = Duration::from_millis(150);

/// How far a movement that began at `since` has got, from 0 to 1. Asks for the
/// next frame until it is done.
pub fn motion(since: Instant, window: &mut Window, cx: &App) -> f32 {
    let t = moved(since, cx);
    if t < 1. {
        window.request_animation_frame();
    }
    t
}

pub fn moved(since: Instant, cx: &App) -> f32 {
    let passed = cx.background_executor().now() - since;
    if cx.reduce_motion() || passed >= MOVE {
        return 1.;
    }
    // Never quite 1 before the end, or the last frame would be missing.
    let t = ease_out_quint()(passed.as_secs_f32() / MOVE.as_secs_f32());
    t.min(0.999)
}

/// The way of something that comes and goes. It turns round where it is.
#[derive(Clone, Copy, Default)]
pub struct Way {
    pub on: bool,
    from: f32,
    since: Option<Instant>,
}

impl Way {
    /// Already there, or gone.
    pub fn done(on: bool) -> Self {
        Self {
            on,
            ..Self::default()
        }
    }

    pub fn turn(&mut self, on: bool, cx: &App) {
        if self.on != on {
            *self = Self {
                on,
                from: self.place(cx),
                since: Some(cx.background_executor().now()),
            };
        }
    }

    /// How much of it shows, from 0 to 1.
    pub fn place(&self, cx: &App) -> f32 {
        self.after(self.since.map_or(1., |since| moved(since, cx)))
    }

    /// The same while drawing: asks for the next frame until it is there.
    pub fn draw(&self, window: &mut Window, cx: &App) -> f32 {
        self.after(self.since.map_or(1., |since| motion(since, window, cx)))
    }

    fn after(&self, t: f32) -> f32 {
        let to = f32::from(u8::from(self.on));
        self.from + (to - self.from) * t
    }
}

/// How wide a line in the font of the window is.
pub fn text_width(text: &SharedString, size: f32, weight: FontWeight, window: &Window) -> Pixels {
    let run = TextRun {
        len: text.len(),
        font: Font {
            weight,
            ..font(FONT)
        },
        color: black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .shape_line(text.clone(), px(size), &[run], None);
    line.width.ceil()
}

/// Shows `element` at `t` of its way in from `from`, fading.
pub fn arriving<E: Styled>(element: E, t: f32, from: Point<Pixels>) -> E {
    element
        .relative()
        .left(from.x * (1. - t))
        .top(from.y * (1. - t))
        .opacity(t)
}

/// A menu on its way in from `from`, or back there. While it is open it keeps
/// the keyboard.
pub fn trapped(
    id: &'static str,
    menu: impl InteractiveElement + ParentElement + Styled + Element,
    focus: &FocusHandle,
    stage: Stage,
    from: Point<Pixels>,
) -> AnyElement {
    if stage.live {
        return stage.slide(menu.focus_trap(id, focus), from);
    }
    stage.slide(menu, from)
}

/// What a control does, and its keys.
struct Tip {
    text: SharedString,
    keys: &'static str,
    /// It is a text of several lines.
    long: bool,
    palette: Palette,
}

impl Render for Tip {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let p = &self.palette;
        // The mouse is somewhere on the thing that this tells of. So it keeps
        // away from it, whether it has room below the mouse or goes above it.
        let away = div().py(px(26.));
        if self.long {
            return away.child(long_card(self.text.clone(), p, window));
        }
        away.child(
            floating(p)
                .h(px(28.))
                .px(px(10.))
                .gap(px(8.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .text_size(px(12.5))
                .font_family(FONT)
                .child(self.text.clone())
                .when(!self.keys.is_empty(), |d| {
                    d.child(div().text_color(rgb(p.float_small())).child(self.keys))
                }),
        )
    }
}

/// For `.tooltip()`. `keys` is as in the list of shortcuts, or empty.
pub fn tip(
    p: &Palette,
    text: impl Into<SharedString>,
    keys: &'static str,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let (palette, text) = (*p, text.into());
    move |_, cx| {
        let text = text.clone();
        cx.new(|_| Tip {
            text,
            keys,
            long: false,
            palette,
        })
        .into()
    }
}

/// The same for a text that has no room where it stands.
pub fn long_tip(
    p: &Palette,
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let (palette, text) = (*p, text.into());
    move |_, cx| {
        let text = text.clone();
        cx.new(|_| Tip {
            text,
            keys: "",
            long: true,
            palette,
        })
        .into()
    }
}

/// A title in `element`. If it is cut, a tooltip above it says the whole, so that
/// what lies below stays free.
pub fn cut_title(
    element: Stateful<Div>,
    title: SharedString,
    weight: FontWeight,
    p: &Palette,
) -> Stateful<Div> {
    let whole = title.clone();
    cut_text(
        element,
        title,
        (14., weight),
        Anchor::BottomLeft,
        move |cut| cut.then(|| whole.clone()),
        p,
    )
}

/// The small line under a title. Its tooltip is below it, and there is one also
/// if it has more to say than fits here: the `whole`.
pub fn cut_line(
    element: Stateful<Div>,
    text: SharedString,
    whole: Option<SharedString>,
    p: &Palette,
) -> Stateful<Div> {
    let shown = text.clone();
    cut_text(
        element,
        text,
        (12.5, FontWeight::NORMAL),
        Anchor::TopLeft,
        move |cut| whole.clone().or_else(|| cut.then(|| shown.clone())),
        p,
    )
}

/// `anchor` is the corner of the tooltip that touches the text. `says` gets
/// whether the text is cut.
fn cut_text(
    element: Stateful<Div>,
    text: SharedString,
    (size, weight): (f32, FontWeight),
    anchor: Anchor,
    says: impl Fn(bool) -> Option<SharedString> + 'static,
    p: &Palette,
) -> Stateful<Div> {
    let (at, palette) = (Spot::default(), *p);
    element
        .min_w_0()
        .truncate()
        .relative()
        .child(text.clone())
        .child(spot(&at))
        .tooltip(move |window, cx| {
            let wide = text_width(&text, size, weight, window);
            let said = at
                .get()
                .and_then(|at| says(wide > at.size.width + gpui::px(1.)).map(|text| (at, text)));
            match said {
                Some((at, text)) => cx
                    .new(|_| WholeTip {
                        text,
                        at,
                        anchor,
                        palette,
                    })
                    .into(),
                None => cx.new(|_| EmptyView).into(),
            }
        })
}

/// What a text says that has no room where it stands.
struct WholeTip {
    text: SharedString,
    /// Of the text that it belongs to.
    at: Bounds<Pixels>,
    anchor: Anchor,
    palette: Palette,
}

impl Render for WholeTip {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let gap = px(6.);
        let (corner, up) = match self.anchor {
            Anchor::BottomLeft => (self.at.origin, -gap),
            _ => (self.at.bottom_left(), gap),
        };
        // It has no size of its own, so the window does not move it to the mouse.
        div().size_0().child(
            anchored()
                .anchor(self.anchor)
                .position(corner + point(px(0.), up))
                .snap_to_window_with_margin(gpui::px(8.))
                .child(long_card(self.text.clone(), &self.palette, window)),
        )
    }
}

/// A text of several lines that floats over the page.
pub fn long_card(text: SharedString, p: &Palette, window: &Window) -> Div {
    floating(p)
        .max_w(px(360.).min(window.viewport_size().width - gpui::px(16.)))
        .px(px(12.))
        .py(px(8.))
        .rounded(px(8.))
        .text_size(px(12.5))
        .line_height(px(18.))
        .font_family(FONT)
        .child(text)
}

/// The surface of what floats over the page. It has no line around it: two
/// shadows lift it, a near one and a far one.
pub fn floating(p: &Palette) -> Div {
    let (near, far) = if p.dark { (0.28, 0.5) } else { (0.10, 0.22) };
    let shadow = |shade, down, blur, spread| BoxShadow {
        color: black().opacity(shade),
        offset: point(px(0.), px(down)),
        blur_radius: px(blur),
        spread_radius: px(spread),
        inset: false,
    };
    div()
        .bg(rgb(p.floating_ground()))
        .text_color(rgb(p.ink))
        .rounded(px(12.))
        .shadow(vec![shadow(near, 1., 6., 0.), shadow(far, 10., 30., -6.)])
        .occlude()
}

/// The heading of a dialog.
pub fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .text_size(px(18.))
        .line_height(px(24.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}

pub fn paragraph(p: &Palette, text: impl Into<SharedString>) -> Div {
    div()
        .line_height(relative(1.5))
        .text_color(rgb(p.on_page(0.74)))
        .child(text.into())
}

/// The width of the three buttons of the window.
pub const CAPTION: f32 = 126.;

/// Minimise, maximise and close. Windows itself acts on them.
pub fn caption_buttons(p: &Palette, window: &Window) -> Div {
    let middle = if window.is_maximized() {
        "copy"
    } else {
        "square"
    };
    div()
        .h_full()
        .w(px(CAPTION))
        .flex()
        .flex_none()
        .child(caption(p, "minimize", "minus", WindowControlArea::Min))
        .child(caption(p, "maximize", middle, WindowControlArea::Max))
        .child(caption(p, "close", "x", WindowControlArea::Close))
}

/// The hit area reaches the edge of the window; only the inner part shows.
fn caption(p: &Palette, id: &'static str, name: &str, area: WindowControlArea) -> Stateful<Div> {
    let close = area == WindowControlArea::Close;
    // Windows acts on the mouse. This is for screen readers alone.
    let (label, act): (_, fn(&mut Window)) = match area {
        WindowControlArea::Min => ("Minimize", |window| window.minimize_window()),
        WindowControlArea::Max if name == "copy" => ("Restore", |window| window.zoom_window()),
        WindowControlArea::Max => ("Maximize", |window| window.zoom_window()),
        _ => ("Close", |window| window.remove_window()),
    };
    let hover = if close { 0xd8354f } else { p.on_shell(0.12) };
    let pressed = if close { 0x000000 } else { p.shell_ink };
    let sign = icon(name, p.on_shell(0.78)).size(px(14.)).when(close, |d| {
        d.group_hover(id, |d| d.text_color(rgb(0xffffff)))
    });
    let sign = Lively::new(sign);
    sign.pressed_with(div().id(id))
        .group(id)
        .h_full()
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .occlude()
        .window_control_area(area)
        .role(Role::Button)
        .aria_label(label)
        .on_a11y_action(AccessibleAction::Click, move |_, window, _| act(window))
        .child(
            div()
                .id("chip")
                .w(px(34.))
                .h(px(28.))
                .rounded(px(7.))
                .flex()
                .items_center()
                .justify_center()
                .group_hover(id, move |d| d.bg(rgb(hover)))
                .group_active(id, move |d| d.bg(rgb(mix(pressed, hover, 0.12))))
                .child(sign),
        )
}
