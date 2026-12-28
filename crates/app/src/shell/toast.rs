//! Short messages at the bottom of the window, one at a time.

use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    Context, FocusHandle, FontWeight, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Role, SharedString, StatefulInteractiveElement as _, Styled as _, Task,
    Window, div, point, prelude::FluentBuilder as _, relative, rgb, transparent_black,
};

use super::{
    Shell,
    parts::{arriving, floating, motion},
};
use crate::zoom::{Layout, px};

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
    since: Instant,
    /// Set while it fades out.
    leaving: Option<Instant>,
    /// `None` while the mouse or the keyboard is on it.
    timer: Option<Task<()>>,
    focus: FocusHandle,
    /// Whether its button has the keyboard.
    held: bool,
}

impl Shell {
    pub fn show_toast(
        &mut self,
        text: impl Into<SharedString>,
        action: Option<Action>,
        cx: &mut Context<Self>,
    ) {
        self.drop_toast(cx);
        self.toast = Some(Toast {
            text: text.into(),
            action,
            since: cx.background_executor().now(),
            leaving: None,
            timer: Some(Self::toast_timer(SHOWN, cx)),
            focus: cx.focus_handle(),
            held: false,
        });
        cx.notify();
    }

    fn toast_timer(stays: Duration, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(stays).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(toast) = &mut this.toast {
                    toast.leaving = Some(cx.background_executor().now());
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
        self.toast
            .as_ref()
            .is_some_and(|toast| toast.timer.is_none())
    }

    fn hover_toast(&mut self, over: bool, cx: &mut Context<Self>) {
        if let Some(toast) = self.toast.as_mut() {
            if over {
                toast.leaving = None;
                toast.timer = None;
            } else {
                toast.timer = Some(Self::toast_timer(AFTER_HOVER, cx));
            }
            cx.notify();
        }
    }

    pub(super) fn toast(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        // It stays while its button is used by key.
        let toast = self.toast.as_ref()?;
        let held = toast.focus.contains_focused(window, cx);
        if held != toast.held {
            self.hover_toast(held, cx);
            if let Some(toast) = &mut self.toast {
                toast.held = held;
            }
        }
        let gone = |since| motion(since, window, cx) == 1.;
        if self.toast.as_ref()?.leaving.is_some_and(gone) {
            self.drop_toast(cx);
        }
        let p = &self.palette;
        let toast = self.toast.as_ref()?;
        let t = match toast.leaving {
            Some(since) => 1. - motion(since, window, cx),
            None => motion(toast.since, window, cx),
        };
        let (hover, pressed) = (p.over(0.1), p.over(0.18));
        let action = toast.action.as_ref().map(|action| {
            div()
                .id("toast-action")
                .role(Role::Button)
                .aria_label(action.label.clone())
                .tab_index(0)
                .border_2()
                .border_color(transparent_black())
                .focus_visible(|d| d.border_color(rgb(p.accent)))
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
        // No room for the text beside the button.
        let slim = self.width < 300. && action.is_some();
        let card = floating(p)
            .id("toast")
            .role(Role::Status)
            .aria_label(toast.text.clone())
            .track_focus(&toast.focus)
            // Only Tab brings the keyboard here.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_hover(cx.listener(|this, over: &bool, _, cx| this.hover_toast(*over, cx)))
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
                    // In a small window it takes several lines.
                    .map(|d| match self.layout() == Layout::Tiny {
                        true => d.py(px(12.)).line_height(relative(1.43)).line_clamp(4),
                        false => d.truncate(),
                    })
                    .child(toast.text.clone()),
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
