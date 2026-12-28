//! Short messages at the bottom of the window, one at a time.

use std::{rc::Rc, time::Duration};

use gpui::{
    Context, FocusHandle, FontWeight, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Role, SharedString, StatefulInteractiveElement as _, Styled as _, Task,
    Window, div, point, prelude::FluentBuilder as _, relative, rgb, transparent_black,
};

use super::{
    Shell,
    controls::ring,
    parts::{Way, arriving, floating, text_width},
};
use crate::{scale::ui_scale, zoom::px};

/// How long a message stays,
const SHOWN: Duration = Duration::from_secs(6);
/// and how long after the mouse has left it.
const AFTER_HOVER: Duration = Duration::from_secs(3);

type Run = Rc<dyn Fn(&mut Shell, &mut Window, &mut Context<Shell>)>;
type Gone = Rc<dyn Fn(&mut Shell, &mut Context<Shell>)>;

/// The button of a message.
#[derive(Clone)]
pub struct Action {
    label: SharedString,
    run: Run,
    undo: bool,
    unused: Option<Gone>,
}

impl Action {
    pub fn new(
        label: impl Into<SharedString>,
        run: impl Fn(&mut Shell, &mut Window, &mut Context<Shell>) + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            run: Rc::new(run),
            undo: false,
            unused: None,
        }
    }

    /// `Undo`, which Ctrl Z runs too.
    pub fn undo(run: impl Fn(&mut Shell, &mut Window, &mut Context<Shell>) + 'static) -> Self {
        Self {
            undo: true,
            ..Self::new("Undo", run)
        }
    }

    /// Runs once when the message has left and the button was not used: from
    /// then on what was done cannot be undone.
    pub fn or_else(mut self, unused: impl Fn(&mut Shell, &mut Context<Shell>) + 'static) -> Self {
        self.unused = Some(Rc::new(unused));
        self
    }
}

pub struct Toast {
    text: SharedString,
    action: Option<Action>,
    way: Way,
    /// `None` while the mouse or the keyboard is on it.
    timer: Option<Task<()>>,
    focus: FocusHandle,
    under_mouse: bool,
    /// Its button has the keyboard.
    has_keys: bool,
}

impl Shell {
    pub fn show_toast(
        &mut self,
        text: impl Into<SharedString>,
        action: Option<Action>,
        cx: &mut Context<Self>,
    ) {
        // The mouse does not come anew to one that takes the place of another.
        let under_mouse = self.toast_hovered();
        self.drop_toast(cx);
        let mut way = Way::done(false);
        way.turn(true, cx);
        self.toast = Some(Toast {
            text: text.into(),
            action,
            way,
            timer: (!under_mouse).then(|| Self::toast_timer(SHOWN, cx)),
            focus: cx.focus_handle(),
            under_mouse,
            has_keys: false,
        });
        cx.notify();
    }

    fn toast_timer(stays: Duration, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(stays).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(toast) = &mut this.toast {
                    toast.way.turn(false, cx);
                    cx.notify();
                }
            });
        })
    }

    /// Takes it away, without its button having been used.
    fn drop_toast(&mut self, cx: &mut Context<Self>) {
        let action = self.toast.take().and_then(|toast| toast.action);
        if let Some(unused) = action.and_then(|action| action.unused) {
            unused(self, cx);
        }
    }

    fn use_toast(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let toast = self.toast.take();
        if let Some(toast) = &toast
            && toast.focus.contains_focused(window, cx)
        {
            self.give_back(None, window, cx);
        }
        if let Some(action) = toast.and_then(|toast| toast.action) {
            (action.run)(self, window, cx);
        }
        cx.notify();
    }

    /// For Ctrl Z. Says whether there was something to undo.
    pub(super) fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let action = self.toast.as_ref().and_then(|toast| toast.action.as_ref());
        let undo = action.is_some_and(|action| action.undo);
        if undo {
            self.use_toast(window, cx);
        }
        undo
    }

    pub(super) fn toast_hovered(&self) -> bool {
        self.toast.as_ref().is_some_and(|toast| toast.under_mouse)
    }

    /// The mouse or the keyboard has come to it or left it. It goes only when
    /// both are elsewhere.
    fn hold_toast(&mut self, change: impl FnOnce(&mut Toast), cx: &mut Context<Self>) {
        let Some(toast) = self.toast.as_mut() else {
            return;
        };
        change(toast);
        if toast.under_mouse || toast.has_keys {
            toast.way.turn(true, cx);
            toast.timer = None;
        } else {
            toast.timer = Some(Self::toast_timer(AFTER_HOVER, cx));
        }
        cx.notify();
    }

    fn toast_width(&self, text: &SharedString, weight: FontWeight, window: &Window) -> f32 {
        text_width(text, 14., weight, window).as_f32() / ui_scale()
    }

    pub(super) fn toast(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        // It stays while its button is used by key.
        let toast = self.toast.as_ref()?;
        let has_keys = toast.focus.contains_focused(window, cx);
        if has_keys != toast.has_keys {
            self.hold_toast(|toast| toast.has_keys = has_keys, cx);
        }
        let way = self.toast.as_ref()?.way;
        let t = way.draw(window, cx);
        if !way.on && t == 0. {
            self.drop_toast(cx);
        }
        let p = &self.palette;
        let toast = self.toast.as_ref()?;
        let (hover, pressed) = (p.over(0.1), p.over(0.18));
        let action = toast.action.as_ref().map(|action| {
            div()
                .id("toast-action")
                .role(Role::Button)
                .aria_label(action.label.clone())
                .tab_index(0)
                .border_2()
                .border_color(transparent_black())
                .focus_visible(|d| d.border_color(rgb(ring(p))))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .flex_none()
                .h(px(28.))
                .px(px(7.))
                .flex()
                .items_center()
                .rounded(px(7.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.accent))
                .cursor_pointer()
                .hover(move |d| d.bg(hover))
                .active(move |d| d.bg(pressed))
                .child(action.label.clone())
                .on_click(cx.listener(|this, _, window, cx| this.use_toast(window, cx)))
        });
        let text = toast.text.clone();
        // What is there beside the paddings and the button.
        let button = toast
            .action
            .as_ref()
            .map(|action| 8. + 18. + self.toast_width(&action.label, FontWeight::SEMIBOLD, window));
        // No room for the text beside the button.
        let slim = self.width < 300. && action.is_some();
        let room = (self.width - 32.).min(460.)
            - 16.
            - 2.
            - match button {
                Some(button) if !slim => 8. + button,
                Some(_) => 8.,
                None => 16.,
            };
        let shown = shorter(&text, |text| {
            self.toast_width(&text.to_owned().into(), FontWeight::NORMAL, window) <= room
        });
        let card = floating(p)
            .id("toast")
            .role(Role::Status)
            .aria_label(toast.text.clone())
            .track_focus(&toast.focus)
            // Only Tab brings the keyboard here.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                this.hold_toast(|toast| toast.under_mouse = *over, cx);
            }))
            .min_w_0()
            .max_w(px(460.))
            .min_h(px(44.))
            .pl(px(16.))
            .pr(px(if action.is_some() { 8. } else { 16. }))
            .gap(px(8.))
            .flex()
            .items_center()
            .when(slim, |d| {
                d.flex_wrap().justify_end().gap_y(px(0.)).pb(px(8.))
            })
            .child(
                div()
                    .min_w_0()
                    .when(slim, |d| d.w_full())
                    // What is still too long takes several lines.
                    .py(px(12.))
                    .line_height(relative(1.43))
                    .line_clamp(4)
                    .child(shown),
            )
            .children(action);
        Some(
            div()
                .absolute()
                .bottom(px(26.))
                .left(px(16.))
                .right(px(16.))
                .flex()
                .justify_center()
                .child(arriving(card, t, point(px(0.), px(8.)))),
        )
    }
}

/// `text` with so much less of the title in its quotes that it fits. The end of
/// the sentence says what has happened, so it always stays.
fn shorter(text: &SharedString, fits: impl Fn(&str) -> bool) -> SharedString {
    /// With less of it one would not know which it is.
    const LEAST: usize = 8;
    /// More than ever fits, so that a huge title is not measured for long.
    const MOST: usize = 120;
    let quotes = text.find('“').zip(text.rfind('”'));
    let Some((from, to)) = quotes.filter(|(from, to)| from < to && !fits(text)) else {
        return text.clone();
    };
    let from = from + '“'.len_utf8();
    let title: Vec<char> = text[from..to].chars().take(MOST).collect();
    let cut = |keep: usize| {
        let title: String = title[..keep].iter().collect();
        format!("{}{}…{}", &text[..from], title.trim_end(), &text[to..])
    };
    let mut cuts = (LEAST..title.len()).rev().map(cut);
    let fitting = cuts.find(|cut| fits(cut));
    // What is still too long takes several lines.
    let shortest = || (title.len() > LEAST).then(|| cut(LEAST));
    fitting
        .or_else(shortest)
        .map_or_else(|| text.clone(), Into::into)
}
