//! The top row: tabs, the place to drag the window by, and its buttons. The
//! active tab and the sheet below are one shape, which glides to another tab.

use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

use blinksave_engine::settings::Tab;
use gpui::{
    Bounds, Context, FontWeight, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Pixels, Role, StatefulInteractiveElement as _, Styled as _, Window,
    WindowControlArea, canvas, div, ease_out_quint, point, prelude::FluentBuilder as _, rgb, size,
};

use super::{
    Shell,
    outline::sheet_outline,
    parts::{CAPTION, beside_words, caption_buttons, icon, spot, tabular, tip},
};
use crate::{
    lively::Lively,
    theme::mix,
    zoom::{Layout, px},
};

const HEIGHT: f32 = 42.;
/// The corners of the sheet, and the foot of its tab.
const CORNER: f32 = 11.;
/// The edge of the sheet, its corner and the foot of the first tab.
const START: f32 = 30.;
/// A tab that shows only its icon.
const ICON_TAB: f32 = 46.;
/// The narrowest window with a name in the active tab: `START`, "Downloads"
/// with its number, two icons and the buttons of the window.
const NAMED: f32 = 390.;
const GLIDE: Duration = Duration::from_millis(150);

pub(super) const TABS: [(Tab, &str, &str, &str); 3] = [
    (Tab::Downloads, "Downloads", "download-simple", "Ctrl 1"),
    (Tab::History, "History", "clock-counter-clockwise", "Ctrl 2"),
    (Tab::Settings, "Settings", "gear-six", "Ctrl ,"),
];

/// Where the tab part of the outline is, and where it comes from.
#[derive(Default)]
pub(super) struct Gliding {
    /// The next new place is glided to and not jumped to.
    glides: bool,
    goal: Option<Bounds<Pixels>>,
    seen: Option<Bounds<Pixels>>,
    from: Option<(Bounds<Pixels>, Instant)>,
}

impl Gliding {
    fn step(&mut self, goal: Bounds<Pixels>, now: Instant) -> Bounds<Pixels> {
        if self.goal != Some(goal) {
            let from = self.seen.filter(|_| self.glides);
            self.from = from.map(|from| (from, now));
            self.goal = Some(goal);
        }
        self.glides = false;
        let t = self.from.map_or(1., |(_, since)| {
            now.saturating_duration_since(since).as_secs_f32() / GLIDE.as_secs_f32()
        });
        let seen = match self.from {
            Some((from, _)) if t < 1. => between(from, goal, ease_out_quint()(t)),
            _ => {
                self.from = None;
                goal
            }
        };
        self.seen = Some(seen);
        seen
    }
}

fn between(from: Bounds<Pixels>, to: Bounds<Pixels>, t: f32) -> Bounds<Pixels> {
    let way = |from: Pixels, to: Pixels| from + (to - from) * t;
    Bounds::new(
        point(way(from.left(), to.left()), way(from.top(), to.top())),
        size(
            way(from.size.width, to.size.width),
            way(from.size.height, to.size.height),
        ),
    )
}

impl Shell {
    /// `by_mouse`: the outline glides there. By key it is there at once.
    pub fn show_tab(
        &mut self,
        tab: Tab,
        by_mouse: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if tab == self.settings.tab {
            return;
        }
        if by_mouse {
            self.glide_outline(cx);
        }
        self.menu.close(cx);
        self.shown_since = Some(cx.background_executor().now());
        self.change_settings(|settings| settings.tab = tab, cx);
        self.give_back(None, window, cx);
    }

    pub(super) fn step_tab(&mut self, by: usize, window: &mut Window, cx: &mut Context<Self>) {
        let now = TABS.iter().position(|(tab, ..)| *tab == self.settings.tab);
        let next = (now.unwrap_or(0) + by) % TABS.len();
        self.show_tab(TABS[next].0, false, window, cx);
    }

    /// Call this with a change that gives the active tab another place.
    pub(super) fn glide_outline(&self, cx: &Context<Self>) {
        self.gliding.borrow_mut().glides = !cx.reduce_motion();
    }

    pub(super) fn top_row(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let icons = START + 3. * ICON_TAB + CAPTION;
        let shown = |tab: Tab| self.width >= icons || tab == self.settings.tab;
        // At 200 % in the smallest window, the start gives way.
        let start = START.min(self.width - ICON_TAB - CAPTION).max(8.);
        let tabs: Vec<_> = (0..TABS.len())
            .filter(|ix| shown(TABS[*ix].0))
            .map(|ix| self.tab(ix, window, cx).into_any_element())
            .collect();
        let handle = || div().h_full().window_control_area(WindowControlArea::Drag);
        div()
            .h(px(HEIGHT))
            .flex_none()
            .flex()
            .items_end()
            .child(handle().w(px(start)).flex_none())
            .child(
                div()
                    .id("tabs")
                    .role(Role::TabList)
                    .flex()
                    .flex_none()
                    .children(tabs),
            )
            .children(self.restart_button(window, cx))
            .child(handle().flex_1().min_w_0())
            .child(caption_buttons(&self.palette, window))
    }

    fn tab(
        &self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let p = &self.palette;
        let (tab, name, sign, keys) = TABS[ix];
        let on = tab == self.settings.tab;
        let named = match self.layout() {
            Layout::Tiny => on && self.width >= NAMED,
            _ => true,
        };
        let focus = &self.tab_focus[ix];
        let ringed = focus.is_focused(window) && window.last_input_was_keyboard();
        let ink = if on { p.ink } else { p.on_shell(0.74) };
        let (hover, pressed) = (rgb(p.on_shell(0.08)), rgb(p.on_shell(0.14)));
        let count = Some(self.at_work())
            .filter(|count| tab == Tab::Downloads && *count > 0 && named)
            .map(|count| {
                let ink = if on { p.page_small() } else { p.tab_small() };
                tabular(div())
                    .min_w(px(8.))
                    .flex()
                    .justify_center()
                    .text_size(px(12.5))
                    .text_color(rgb(ink))
                    .child(count.to_string())
            });
        let popped = self.history_popped.filter(|_| tab == Tab::History);
        let sign = Lively::new(icon(sign, ink)).popped(popped);
        // It lies inside of the tab, away from the edge of the outline.
        let chip = div()
            .id("chip")
            .absolute()
            .left(px(4.))
            .right(px(4.))
            .top(px(3.))
            .bottom(px(3.))
            .rounded(px(8.))
            .when(!on, |d| {
                d.group_hover(name, move |d| d.bg(hover))
                    .group_active(name, move |d| d.bg(pressed))
            })
            .when(ringed, |d| {
                d.border_2().border_color(rgb(mix(p.accent, p.shell, 0.8)))
            });
        // There is no room for a button beside the tabs.
        let dotted = tab == Tab::Settings && self.layout() == Layout::Tiny && self.update_ready();
        let dot = dotted.then(|| {
            div()
                .absolute()
                .left(px(28.))
                .top(px(7.))
                .size(px(6.))
                .rounded_full()
                .bg(rgb(p.accent))
        });
        let spoken = if dotted {
            "Settings, a new version is ready"
        } else {
            name
        };
        sign.pressed_with(div().id(name))
            .group(name)
            .role(Role::Tab)
            .aria_label(spoken)
            .aria_selected(on)
            .track_focus(&focus.clone().tab_index(0).tab_stop(true))
            .relative()
            .flex_none()
            .h(px(35.))
            .px(px(14.))
            .gap(px(8.))
            .flex()
            .items_center()
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(ink))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(move |this, e: &gpui::ClickEvent, window, cx| {
                let by_mouse = !matches!(e, gpui::ClickEvent::Keyboard(_));
                this.show_tab(tab, by_mouse, window, cx);
            }))
            .when(!named, |d| d.tooltip(tip(p, name, keys)))
            .when(on, |d| d.child(spot(&self.tab_at)))
            .child(chip)
            .child(beside_words(sign))
            .children(dot)
            .when(named, |d| d.child(name))
            .children(count)
    }

    /// Paints the ground of the sheet and the active tab, from where they were
    /// laid out in this frame.
    pub(super) fn ground(&self) -> impl IntoElement + use<> {
        let (tab, sheet) = (self.tab_at.clone(), self.sheet_at.clone());
        let gliding: Rc<RefCell<Gliding>> = self.gliding.clone();
        let page = rgb(self.palette.page);
        canvas(
            |_, _, _| (),
            move |_, _, window, cx| {
                let now = cx.background_executor().now();
                let mut gliding = gliding.borrow_mut();
                let tab = tab.get().map(|goal| gliding.step(goal, now));
                if gliding.from.is_some() {
                    window.request_animation_frame();
                }
                let corner = px(CORNER).as_f32();
                let scale = window.scale_factor();
                let path = sheet
                    .get()
                    .and_then(|sheet| sheet_outline(sheet, tab, corner, corner, scale));
                if let Some(path) = path {
                    window.paint_path(path, page);
                }
            },
        )
        .absolute()
        .size_0()
    }
}
