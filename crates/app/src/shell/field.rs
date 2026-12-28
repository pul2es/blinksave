//! The column of the sheet, and the text field at its top.

use gpui::{
    AnyElement, App, Div, Entity, Focusable as _, InteractiveElement as _, MouseButton,
    ParentElement as _, Stateful, Styled as _, Window, div, prelude::FluentBuilder as _, rgb,
};
use gpui_component::input::{Input, InputState};

use super::{
    Shell,
    parts::{beside_words, icon},
};
use crate::{
    theme::mix,
    zoom::{Layout, px},
};

/// The widest that the content of a sheet gets.
const COLUMN: f32 = 860.;

impl Shell {
    /// The free room at both sides of the column.
    pub fn side(&self) -> f32 {
        match self.layout() {
            Layout::Wide => 48.,
            Layout::Narrow => 26.,
            Layout::Tiny => 22.,
        }
    }

    /// Everything in a sheet stands in such a column. The scrollbar is beside
    /// it, so a list has the same edges as the field above it.
    pub fn column(&self) -> Div {
        div()
            .w_full()
            .max_w(px(COLUMN + 2. * self.side()))
            .mx_auto()
            .px(px(self.side()))
    }

    /// The field for a link or for the search, in its place: 48 high, and 28
    /// below it for a `note`. Both tabs have it at the same place.
    /// Make `field` with [`field`](Self::field).
    pub fn field_box(&self, field: Stateful<Div>, note: Option<&'static str>) -> Div {
        self.field_box_with(field, note, None)
    }

    /// With something at the right end of the line below it.
    pub fn field_box_with(
        &self,
        field: Stateful<Div>,
        note: Option<&'static str>,
        end: Option<AnyElement>,
    ) -> Div {
        let p = &self.palette;
        let top = if self.layout() == Layout::Tiny {
            22.
        } else {
            26.
        };
        self.column().flex_none().pt(px(top)).child(field).child(
            div()
                .h(px(28.))
                .pt(px(6.))
                .pb(px(2.))
                .pl(px(16.))
                .flex()
                .items_center()
                .text_size(px(12.5))
                .line_height(px(20.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(rgb(p.warning()))
                        .children(note),
                )
                .children(end),
        )
    }

    /// Buttons at its right end are more children of it.
    pub fn field(
        &self,
        id: &'static str,
        sign: &'static str,
        text: Input,
        input: &Entity<InputState>,
        window: &Window,
        cx: &App,
    ) -> Stateful<Div> {
        let p = &self.palette;
        let hover = rgb(p.on_page(0.09));
        let ringed = self.ringed && input.focus_handle(cx).is_focused(window);
        let input = input.clone();
        div()
            .id(id)
            .relative()
            .h(px(48.))
            .pl(px(16.))
            .pr(px(7.))
            .gap(px(12.))
            .rounded(px(12.))
            .flex()
            .items_center()
            .bg(rgb(p.row_hovered()))
            .hover(move |d| d.bg(hover))
            .cursor_text()
            // Also beside the text.
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                input.update(cx, |input, cx| input.focus(window, cx));
            })
            .child(beside_words(icon(sign, p.row_small())))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(text.appearance(false).px_0().text_size(px(15.))),
            )
            .when(ringed, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(12.))
                        .border_2()
                        .border_color(rgb(mix(p.accent, p.page, 0.7))),
                )
            })
    }
}
