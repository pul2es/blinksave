//! What Downloads shows when there is nothing on the list.

use std::time::{Duration, Instant};

use blinksave_engine::settings::Tab;
use gpui::{
    Context, Div, FontWeight, InteractiveElement as _, MouseButton, ParentElement as _, Role,
    Stateful, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, rgb, transparent_black,
};

use super::{
    Shell,
    parts::{beside_words, heading, icon, motion},
};
use crate::{theme::mix, zoom::px};

/// The last row is gone by then.
const LATER: Duration = Duration::from_millis(120);

impl Shell {
    /// `since`: when the list became empty before the eyes of the user.
    pub(super) fn empty_downloads(
        &self,
        since: Option<Instant>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = match since.map(|since| since + LATER) {
            None => 1.,
            Some(from) if from > cx.background_executor().now() && !cx.reduce_motion() => {
                window.request_animation_frame();
                0.
            }
            Some(from) => motion(from, window, cx),
        };
        let paste = self
            .thing_to_do("paste", "clipboard-text", "Paste link", "Ctrl V")
            .on_click(cx.listener(|this, _, window, cx| this.paste_asked(window, cx)));
        let folder = self
            .thing_to_do(
                "open-folder",
                "folder-open",
                "Open downloads folder",
                "Ctrl O",
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.open_folder(this.settings.folder.clone(), cx);
            }));
        let history = (!self.history.is_empty()).then(|| {
            self.thing_to_do("to-history", "clock-counter-clockwise", "History", "Ctrl 2")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.show_tab(Tab::History, true, window, cx);
                }))
        });
        div()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .pb(px(34.))
            .opacity(t)
            .child(heading("Nothing is downloading").flex_none().mb(px(14.)))
            .child(paste)
            .child(folder)
            .children(history)
    }

    fn thing_to_do(
        &self,
        id: &'static str,
        sign: &'static str,
        words: &'static str,
        keys: &'static str,
    ) -> Stateful<Div> {
        let p = &self.palette;
        let (hover, pressed) = (rgb(p.on_page(0.07)), rgb(p.on_page(0.13)));
        let ring = rgb(mix(p.accent, p.page, 0.8));
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(words)
            .aria_keyshortcuts(keys)
            .tab_index(0)
            .border_2()
            .border_color(transparent_black())
            .focus_visible(move |d| d.border_color(ring))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .w(px(270.))
            .h(px(36.))
            .flex_none()
            .px(px(8.))
            .gap(px(11.))
            .rounded(px(8.))
            .flex()
            .items_center()
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(p.on_page(0.84)))
            .cursor_pointer()
            .hover(move |d| d.bg(hover))
            .active(move |d| d.bg(pressed))
            .child(beside_words(icon(sign, p.on_page(0.74))))
            .child(div().flex_1().child(words))
            // In a very narrow window the words are enough.
            .when(self.width >= 330., |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(rgb(p.row_small()))
                        .child(keys),
                )
            })
    }
}
