//! Stand-ins for the three sheets, until each has a file of its own. They
//! have the right column, fields and controls.

use blinksave_engine::{
    api::Command,
    queue::{Job, JobId, State},
    settings::AT_ONCE,
};
use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement as _, IntoElement as _, ObjectFit,
    ParentElement as _, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _,
    StyledImage as _, Window, div, img, rgb,
};
use gpui_component::input::Input;

use super::{
    Shell,
    controls::{Size, button, list_button, segmented, small_button, stepper},
    dialog::Question,
    menu::{Entry, Menu},
    parts::{bar_beside, heading, tip},
    toast::Action,
};
use crate::{
    themes::themes,
    zoom::{px, stepped},
};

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
                self.row(
                    job.thumb.clone(),
                    title,
                    about,
                    Some(remove.into_any_element()),
                )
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

    pub(super) fn history(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let text = Input::new(&self.search);
        let field = self.field("search", "magnifying-glass", text, &self.search, window, cx);
        let rows: Vec<_> = self
            .history
            .iter()
            .rev()
            .map(|entry| {
                let (title, site) = (entry.title.clone().into(), entry.site.clone().into());
                self.row(entry.thumbnail.clone(), title, site, None)
            })
            .collect();
        let list = self.scrolling("history-list", window, cx, |d| d.children(rows));
        div().child(self.field_box(field, None)).child(list)
    }

    fn row(
        &self,
        picture: Option<std::path::PathBuf>,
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
            .child(
                div()
                    .w(px(114.))
                    .h(px(64.))
                    .flex_none()
                    .rounded(px(8.))
                    .bg(rgb(p.row_hovered()))
                    .children(picture.map(|file| {
                        img(file)
                            .size_full()
                            .rounded(px(8.))
                            .object_fit(ObjectFit::Cover)
                    })),
            )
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

    pub(super) fn settings_sheet(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let p = &self.palette;
        let settings = &self.settings;
        let this = cx.weak_entity();
        let quality = "quality".into();
        let quality_button = list_button(
            "quality",
            "Quality",
            quality_name(settings.quality),
            Size::Settings,
            self.menu_open(&quality),
            p,
        );
        let theme = "theme".into();
        let theme_button = list_button(
            "theme",
            "Theme",
            self.palette.name,
            Size::Settings,
            self.menu_open(&theme),
            p,
        );
        let many = settings.at_once;
        let step_many = {
            let this = this.clone();
            move |way: i32, _: &mut Window, cx: &mut gpui::App| {
                let _ = this.update(cx, |this, cx| {
                    this.change_settings(
                        |settings| settings.at_once = settings.at_once.saturating_add_signed(way),
                        cx,
                    );
                });
            }
        };
        let step_zoom = {
            let this = this.clone();
            move |way: i32, window: &mut Window, cx: &mut gpui::App| {
                let _ = this.update(cx, |this, cx| {
                    this.set_zoom(stepped(this.settings.zoom, way), window, cx);
                });
            }
        };
        let at_once = usize::from(settings.start_at_once);
        let zoom = settings.zoom;
        let rows = [
            self.setting(
                "Folder",
                settings.folder.display().to_string(),
                button("folder", "Change...", false, p),
            ),
            self.setting(
                "Quality",
                "New links start with this",
                self.opens_menu(quality_button, quality, quality_menu, cx),
            ),
            self.setting(
                "At the same time",
                "How many downloads run together. The others wait.",
                stepper(
                    "at-once",
                    "At the same time",
                    many.to_string(),
                    many == *AT_ONCE.start(),
                    many == *AT_ONCE.end(),
                    p,
                    step_many,
                ),
            ),
            self.setting(
                "Start at once",
                "A pasted link starts by itself with the choices above",
                segmented(
                    "start",
                    &["Off", "On"],
                    at_once,
                    Size::Settings,
                    p,
                    move |ix, _, cx| {
                        let _ = this.update(cx, |this, cx| {
                            this.change_settings(|settings| settings.start_at_once = ix == 1, cx);
                        });
                    },
                ),
            ),
            self.setting(
                "Tools",
                "yt-dlp, ffmpeg and Deno",
                button("repair", "Repair", false, p).on_click(cx.listener(
                    |this, _, window, cx| {
                        let question = Question::new(
                            "Get the tools again?",
                            "Blinksave fetches fresh copies of yt-dlp, ffmpeg and Deno. Your \
                             downloads and saved files stay as they are.",
                            "Get tools",
                            |this, _, _| this.send(Command::RepairTools),
                        );
                        this.ask(question, window, cx);
                    },
                )),
            ),
            self.setting(
                "Theme",
                "Colours of the window",
                self.opens_menu(theme_button, theme, theme_menu, cx),
            ),
            self.setting(
                "Interface",
                "Ctrl + and Ctrl - change it anywhere",
                stepper(
                    "zoom",
                    "Interface",
                    format!("{zoom}%"),
                    stepped(zoom, -1) == zoom,
                    stepped(zoom, 1) == zoom,
                    p,
                    step_zoom,
                ),
            ),
        ];
        self.scrolling("settings-list", window, cx, |d| {
            d.pb(px(48.))
                .child(heading("Downloads").pt(px(24.)).pb(px(6.)))
                .children(rows)
        })
    }

    fn setting(
        &self,
        name: &'static str,
        about: impl Into<SharedString>,
        control: impl gpui::IntoElement,
    ) -> Div {
        let small = rgb(self.palette.page_small());
        div()
            .min_h(px(58.))
            .py(px(9.))
            .gap(px(20.))
            .flex()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().font_weight(FontWeight::MEDIUM).child(name))
                    .child(
                        div()
                            .mt(px(1.))
                            .text_size(px(13.))
                            .line_height(px(19.))
                            .text_color(small)
                            .child(about.into()),
                    ),
            )
            .child(control)
    }
}

fn quality_name(height: Option<u32>) -> String {
    height.map_or_else(|| "Best".into(), |height| format!("{height}p"))
}

fn quality_menu() -> Menu {
    Menu::new(
        "Quality",
        176.,
        |shell| {
            let heights = [
                None,
                Some(1440),
                Some(1080),
                Some(720),
                Some(480),
                Some(360),
            ];
            let entry = |height| {
                let chosen = shell.settings.quality == height;
                Entry::new(height, quality_name(height))
                    .chosen(chosen)
                    .item()
            };
            heights.map(entry).into()
        },
        |shell, height, _, cx| shell.change_settings(|settings| settings.quality = height, cx),
    )
    .right()
}

fn theme_menu() -> Menu {
    Menu::new(
        "Theme",
        176.,
        |shell| {
            let entry = |theme: &crate::theme::Palette| {
                let chosen = shell.palette.name == theme.name;
                Entry::new(theme.name, theme.name).chosen(chosen).item()
            };
            themes().iter().map(entry).collect()
        },
        |shell, name, _, cx| shell.set_theme(name, cx),
    )
    .right()
    .most_rows(8.5)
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
