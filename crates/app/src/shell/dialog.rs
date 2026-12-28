//! Questions in the middle of the window. There are few: only what cannot be
//! undone or got round is worth one.

use std::rc::Rc;

use gpui::{
    Context, FocusHandle, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _,
    Role, SharedString, StatefulInteractiveElement as _, Styled as _, Window, black, div, point,
    prelude::FluentBuilder as _, px as exact,
};
use gpui_component::FocusTrapElement as _;

use super::{
    Shell,
    controls::{button, main_button},
    parts::{floating, heading, paragraph},
};
use crate::zoom::px;

type Run = Rc<dyn Fn(&mut Shell, &mut Window, &mut Context<Shell>)>;

/// What happened, what did not happen to the files of the user, and what to do
/// now. The word of the main button repeats the verb.
pub struct Question {
    pub title: SharedString,
    pub text: SharedString,
    main: SharedString,
    run: Run,
}

impl Question {
    pub fn new(
        title: impl Into<SharedString>,
        text: impl Into<SharedString>,
        main: impl Into<SharedString>,
        run: impl Fn(&mut Shell, &mut Window, &mut Context<Shell>) + 'static,
    ) -> Self {
        Self {
            title: title.into(),
            text: text.into(),
            main: main.into(),
            run: Rc::new(run),
        }
    }
}

pub struct OpenQuestion {
    question: Question,
    pub(super) focus: FocusHandle,
    /// What had the keyboard before.
    back: Option<FocusHandle>,
}

impl Shell {
    pub fn ask(&mut self, question: Question, window: &mut Window, cx: &mut Context<Self>) {
        self.menu.close(cx);
        let open = OpenQuestion {
            question,
            focus: cx.focus_handle(),
            back: window.focused(cx),
        };
        open.focus.focus(window, cx);
        self.question.open(open, cx);
        cx.notify();
    }

    fn close_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let back = self.question.close(cx).and_then(|open| open.back.take());
        self.give_back(back, window, cx);
        cx.notify();
    }

    fn answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let run = self.question.as_ref().map(|open| open.question.run.clone());
        if let Some(run) = run {
            self.close_question(window, cx);
            run(self, window, cx);
        }
    }

    fn question_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let on_card = |open: &super::OpenQuestion| open.focus.is_focused(window);
        match e.keystroke.key.as_str() {
            "escape" => self.close_question(window, cx),
            // On a button, Enter presses it. A key that is held down since
            // before does not answer.
            "enter" if !e.is_held && self.question.as_ref().is_some_and(on_card) => {
                self.answer(window, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(super) fn question(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let p = &self.palette;
        let (open, stage) = self.question.draw(window, cx)?;
        let question = &open.question;
        let close = cx.listener(|this, _, window, cx| this.close_question(window, cx));
        let answer = cx.listener(|this, _, window, cx| this.answer(window, cx));
        let buttons = div()
            .flex_none()
            .pt(px(20.))
            .flex()
            .flex_wrap()
            .justify_end()
            .gap(px(8.))
            .child(button("question-close", "Not now", false, p).on_click(close))
            .child(
                main_button(
                    "question-main",
                    question.main.clone(),
                    p.floating_ground(),
                    p,
                )
                .on_click(answer),
            );
        // Every button can be reached in the smallest window.
        let card = floating(p)
            .id("question-card")
            .role(Role::AlertDialog)
            .aria_label(question.title.clone())
            .aria_description(question.text.clone())
            .w(px(440.))
            .max_w_full()
            .max_h_full()
            .overflow_y_scroll()
            .p(px(22.))
            .flex()
            .flex_col()
            .when(stage.live, |d| {
                d.on_mouse_down_out(cx.listener(|this, _, window, cx| {
                    // A message above it is no reason to close it.
                    if !this.toast_hovered() {
                        this.close_question(window, cx);
                    }
                }))
            })
            .child(heading(question.title.clone()).flex_none())
            .child(
                paragraph(p, question.text.clone())
                    .id("question-text")
                    .role(Role::Label)
                    .aria_value(question.text.clone())
                    .flex_none()
                    .pt(px(8.)),
            )
            .child(buttons);
        // The keyboard comes to the card, so that its text is read out.
        let card = if stage.live {
            card.on_key_down(cx.listener(Self::question_key))
                .focus_trap("question-keys", &open.focus)
                .into_any_element()
        } else {
            card.into_any_element()
        };
        let place = div().max_w_full().max_h_full().flex().child(card);
        let ground = div()
            .id("question")
            .absolute()
            .inset_0()
            .p(exact(16.))
            .flex()
            .items_center()
            .justify_center()
            .bg(black().opacity(0.4 * stage.shown))
            .occlude()
            .child(stage.slide(place, point(px(0.), px(-6.))));
        Some(stage.picture(ground))
    }
}
