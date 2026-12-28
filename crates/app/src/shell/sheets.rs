//! A stand-in for the sheet of the downloads, until it has a file of its own.

use blinksave_engine::{
    api::Command,
    queue::{Job, JobId, State},
};
use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement as _, IntoElement as _,
    ParentElement as _, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, div, rgb,
};
use gpui_component::input::Input;

use super::{
    Shell,
    controls::small_button,
    parts::{bar_beside, tip},
    picture::Frame,
    toast::Action,
};
use crate::zoom::px;

impl Shell {
    pub(super) fn downloads(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let text = Input::new(&self.link);
        let field = self.field("link", "link", text, &self.link, window, cx);
        let rows: Vec<_> = self
            .rows()
            .map(|job| {
                let title = title(job);
                let remove = small_button(("remove", job.id.0 as usize), "x", &self.palette)
                    .aria_label("Remove")
                    .tooltip(tip(&self.palette, "Remove", "Delete"))
                    .on_click({
                        let (id, title) = (job.id, title.clone());
                        cx.listener(move |this, _, _, cx| this.remove(id, &title, cx))
                    });
                let about: SharedString = state_name(&job.state).into();
                let picture =
                    self.picture(job.thumb.as_deref(), "film-strip", Frame::LARGE, window, cx);
                self.row(picture, title, about, Some(remove.into_any_element()))
            })
            .collect();
        let list = self.scrolling("downloads-list", window, cx, |d| d.children(rows));
        div().child(self.field_box(field, None)).child(list)
    }

    fn remove(&mut self, id: JobId, title: &str, cx: &mut Context<Self>) {
        self.send(Command::Remove(id));
        let undo = Action::undo(move |this, _, _| this.send(Command::UndoRemove(id)))
            .or_else(move |this, _| this.send(Command::Forget(id)));
        let mut short: String = title.chars().take(32).collect();
        if short.len() < title.len() {
            short.truncate(short.trim_end().len());
            short.push('…');
        }
        self.show_toast(format!("“{short}” removed"), Some(undo), cx);
    }

    fn row(
        &self,
        picture: Div,
        title: SharedString,
        about: SharedString,
        end: Option<AnyElement>,
    ) -> Div {
        let p = &self.palette;
        div()
            .h(px(88.))
            .mb(px(4.))
            .gap(px(14.))
            .flex()
            .items_center()
            .child(picture)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .mt(px(3.))
                            .text_size(px(12.5))
                            .line_height(px(18.))
                            .text_color(rgb(p.row_small()))
                            .truncate()
                            .child(about),
                    ),
            )
            .children(end)
    }

    /// A list in the column, and its scrollbar beside it.
    fn scrolling(
        &self,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        fill: impl FnOnce(Div) -> Div,
    ) -> Div {
        let handle = window.use_keyed_state(id, cx, |_, _| ScrollHandle::new());
        let handle = handle.read(cx).clone();
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .id(id)
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&handle)
                    .child(fill(self.column().pb(px(14.)))),
            )
            .child(bar_beside(&handle, 4., &self.palette))
    }
}

fn title(job: &Job) -> SharedString {
    let title = job.media.as_ref().map(|media| media.title.clone());
    title.unwrap_or_else(|| job.url.clone()).into()
}

fn state_name(state: &State) -> String {
    match state {
        State::Saved(file) => format!("Saved, {}", file.path.display()),
        other => format!("{other:?}"),
    }
}
