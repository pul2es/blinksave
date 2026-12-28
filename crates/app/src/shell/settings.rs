//! The sheet of the settings. Everything holds at once; there is no button to
//! save it.

use blinksave_engine::{
    api::{FirefoxStatus, Profile},
    settings::{AT_ONCE, FirefoxMode, Settings},
    ytdlp::Container,
};
use gpui::{
    Anchor, AnyElement, App, Context, Div, ElementId, FocusHandle, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _,
    PathPromptOptions, Pixels, Role, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, Window, anchored, deferred, div, point,
    prelude::FluentBuilder as _, rgb,
};

use super::{
    SHORTCUTS, Shell,
    app_update::Asked,
    controls::{LEAST, Size, button, list_button, segmented, stepper},
    menu::{Entry, Menu},
    parts::{bar_beside, follow_focus, long_card, long_tip, text_width},
    words::{container, quality, short_path},
};
use crate::{
    NAME,
    scale::ui_scale,
    zoom::{Layout, px, stepped},
};

/// Below this width every control goes under its text.
const SLIM: f32 = 320.;

/// Which formats there are for videos, and what each is good for.
const FORMATS: [(Container, &str, &str); 3] = [
    (Container::Mp4, "Plays everywhere", "MP4 plays everywhere"),
    (Container::Mkv, "Keeps everything", "MKV keeps everything"),
    (Container::Webm, "Smaller", "WebM files are smaller"),
];

const HEIGHTS: [Option<u32>; 6] = [
    None,
    Some(1440),
    Some(1080),
    Some(720),
    Some(480),
    Some(360),
];

const FIREFOX: [(FirefoxMode, &str); 3] = [
    (FirefoxMode::WhenNeeded, "When needed"),
    (FirefoxMode::Always, "Always"),
    (FirefoxMode::Never, "Never"),
];

/// What else there is to know of it.
const SIGN_IN: &str = "Blinksave does not save your cookies. While recording a live stream with \
                       your sign-in, other programs on this computer could read it.";

/// What the sheet remembers for itself.
pub(super) struct SettingsPage {
    pub focus: FocusHandle,
    /// The themes are one stop for Tab; the arrows go through them.
    pub themes: FocusHandle,
    pub scroll: ScrollHandle,
    /// Until there is an answer to `Check for updates`.
    pub tools_asked: Option<Asked>,
    pub app_asked: Option<Asked>,
}

impl SettingsPage {
    pub fn new(cx: &App) -> Self {
        Self {
            focus: cx.focus_handle(),
            themes: cx.focus_handle().tab_index(0).tab_stop(true),
            scroll: ScrollHandle::new(),
            tools_asked: None,
            app_asked: None,
        }
    }
}

/// A line of the settings: what it is, and the control for it.
pub(super) struct Row {
    /// Also when its name changes.
    id: &'static str,
    name: SharedString,
    about: SharedString,
    /// What there is no room for. It shows under the mouse, and while the
    /// keyboard is on the control.
    whole: Option<SharedString>,
    problem: SharedString,
    wide: bool,
    alone: bool,
}

impl Row {
    pub fn new(id: &'static str, about: impl Into<SharedString>) -> Self {
        Self {
            id,
            name: id.into(),
            about: about.into(),
            whole: None,
            problem: SharedString::default(),
            wide: false,
            alone: false,
        }
    }

    pub fn named(mut self, name: impl Into<SharedString>) -> Self {
        self.name = name.into();
        self
    }

    /// A tooltip says this, unless it is there already.
    pub fn whole(mut self, text: impl Into<SharedString>) -> Self {
        self.whole = Some(text.into()).filter(|whole| *whole != self.about);
        self
    }

    /// What went wrong, below the rest.
    pub fn problem(mut self, text: impl Into<SharedString>) -> Self {
        self.problem = text.into();
        self
    }

    /// It has no control.
    pub fn alone(mut self) -> Self {
        self.alone = true;
        self
    }

    /// The control needs much room, so in a small window it goes under the text.
    pub fn wide(mut self) -> Self {
        self.wide = true;
        self
    }
}

impl Shell {
    pub(super) fn settings_sheet(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let page = &self.settings_page;
        let top = if self.layout() == Layout::Tiny {
            20.
        } else {
            26.
        };
        let zoom = self.zoom_row(window, cx).child(self.rule());
        let look = [self.theme_tiles(window, cx), div().child(zoom)];
        let content = self
            .column()
            .pb(px(48.))
            .child(section("Downloads").pt(px(top)))
            .child(self.card(self.download_rows(window, cx)))
            .child(section("Firefox sign-in"))
            .child(self.card(self.firefox_rows(window, cx)))
            .child(section("Appearance"))
            .child(self.group().children(look))
            .child(section("Updates"))
            .child(self.card(self.update_rows(window, cx)))
            .child(section("Shortcuts"))
            .child(self.group().py(px(8.)).child(self.shortcuts()))
            .child(section("About"))
            .child(self.group().child(self.about_row(window, cx)));
        div().child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .track_focus(&page.focus)
                .on_key_down(cx.listener(Self::settings_key))
                .child(
                    div()
                        .id("settings-list")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&page.scroll)
                        .child(content),
                )
                .child(bar_beside(&page.scroll, 9., &self.palette)),
        )
    }

    /// The keys that scroll.
    fn settings_key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let scroll = &self.settings_page.scroll;
        let page = scroll.bounds().size.height * 0.9;
        let y = scroll.offset().y;
        let y = match e.keystroke.key.as_str() {
            _ if e.keystroke.modifiers.modified() => return,
            "up" => y + px(48.),
            "down" => y - px(48.),
            "pageup" => y + page,
            "pagedown" => y - page,
            "home" => Pixels::ZERO,
            "end" => -scroll.max_offset().y,
            _ => return,
        };
        let y = y.max(-scroll.max_offset().y).min(Pixels::ZERO);
        scroll.set_offset(point(scroll.offset().x, y));
        cx.stop_propagation();
        cx.notify();
    }

    /// The ground on which the settings of a section stand together.
    fn group(&self) -> Div {
        div()
            .px(px(self.inset()))
            .rounded(px(12.))
            .bg(rgb(self.palette.card()))
    }

    fn inset(&self) -> f32 {
        match self.layout() {
            Layout::Tiny => 14.,
            _ => 16.,
        }
    }

    /// Rows with lines between them.
    fn card<const N: usize>(&self, rows: [Stateful<Div>; N]) -> Div {
        let rows = rows.into_iter().enumerate();
        self.group()
            .children(rows.map(|(ix, row)| row.when(ix > 0, |d| d.child(self.rule()))))
    }

    /// The line above a row.
    fn rule(&self) -> Div {
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(1.))
            .bg(rgb(self.palette.on_page(0.09)))
    }

    // ---- The parts ----

    fn download_rows(&self, window: &mut Window, cx: &mut Context<Self>) -> [Stateful<Div>; 6] {
        let p = &self.palette;
        let settings = &self.settings;
        let folder = button("folder", "Change...", false, p)
            .min_w(px(LEAST))
            .on_click(cx.listener(|this, _, _, cx| this.choose_folder(cx)));
        let path = settings.folder.display().to_string();
        let room = self.column_width() - 2. * self.inset();
        let room = match self.width < SLIM {
            true => room,
            false => {
                let label =
                    text_width(&"Change...".into(), 14., FontWeight::MEDIUM, window).as_f32();
                room - 20. - LEAST.max(30. + label / ui_scale())
            }
        };
        let short = short_path(&path, |text| {
            let text = text.to_owned().into();
            text_width(&text, 13., FontWeight::NORMAL, window) < px(room)
        });
        let format = if settings.prepare_for_editing {
            let row = Row::new("Format", "Always MP4 while files are prepared for editing").alone();
            self.setting(row, div(), window, cx)
        } else {
            let chosen = settings.video_container;
            let about = FORMATS.iter().find(|(format, ..)| *format == chosen);
            self.setting(
                Row::new("Format", about.map_or("", |(.., about)| about)),
                self.list_setting("format", "Format", container(chosen), format_menu, cx),
                window,
                cx,
            )
        };
        let prepare = self.on_off(
            "prepare",
            "Prepare for editing",
            settings.prepare_for_editing,
            cx,
            |settings, on| {
                settings.prepare_for_editing = on;
            },
        );
        let many = settings.at_once;
        let step = change(cx, |this, way, _, cx| {
            this.change_settings(
                |settings| {
                    let many = settings.at_once.saturating_add_signed(way);
                    settings.at_once = many.clamp(*AT_ONCE.start(), *AT_ONCE.end());
                },
                cx,
            );
        });
        let (least, most) = (many == *AT_ONCE.start(), many == *AT_ONCE.end());
        let many = stepper(
            "at-once",
            "At the same time",
            many.to_string(),
            least,
            most,
            p,
            step,
        );
        let start = self.on_off(
            "start",
            "Start at once",
            settings.start_at_once,
            cx,
            |settings, on| {
                settings.start_at_once = on;
            },
        );
        [
            self.setting(Row::new("Folder", short).whole(path), folder, window, cx),
            self.setting(
                Row::new("Quality", "New links start with this"),
                self.list_setting(
                    "quality",
                    "Quality",
                    quality(settings.quality),
                    quality_menu,
                    cx,
                ),
                window,
                cx,
            ),
            format,
            self.setting(
                Row::new(
                    "Prepare for editing",
                    "Saves videos as H.264 MP4 for DaVinci Resolve and After Effects, with simple \
                     names like My\u{2011}video.mp4. Takes longer, and files can be larger.",
                ),
                prepare,
                window,
                cx,
            ),
            self.setting(
                Row::new(
                    "At the same time",
                    "How many downloads run together. The others wait.",
                ),
                many,
                window,
                cx,
            ),
            self.setting(
                Row::new(
                    "Start at once",
                    "A pasted link starts by itself with the choices above",
                ),
                start,
                window,
                cx,
            ),
        ]
    }

    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        let asked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select folder".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(answer) = asked.await else { return };
            let _ = this.update(cx, |this, cx| match answer {
                Ok(Some(folders)) => {
                    if let Some(folder) = folders.into_iter().next() {
                        this.change_settings(|settings| settings.folder = folder, cx);
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    this.show_toast(format!("Couldn't ask for the folder: {error}"), None, cx);
                }
            });
        })
        .detach();
    }

    fn firefox_rows(&self, window: &mut Window, cx: &mut Context<Self>) -> [Stateful<Div>; 2] {
        let now = self.settings.firefox;
        let chosen = FIREFOX.iter().position(|(mode, _)| *mode == now);
        let mode = if self.width < SLIM {
            // Three choices side by side have no room.
            let label = FIREFOX[chosen.unwrap_or(0)].1;
            self.list_setting("firefox", "Use my sign-in", label, firefox_menu, cx)
                .into_any_element()
        } else {
            let pick = change(cx, |this, ix: usize, _, cx| {
                this.change_settings(|settings| settings.firefox = FIREFOX[ix].0, cx);
            });
            let names = FIREFOX.map(|(_, name)| name);
            segmented(
                "firefox",
                &names,
                chosen.unwrap_or(0),
                Size::Settings,
                &self.palette,
                pick,
            )
            .aria_label("Use my sign-in")
            .into_any_element()
        };
        let mode = self.setting(
            Row::new(
                "Use my sign-in",
                "For videos that need an account. A site may limit an account that downloads a lot.",
            )
            .whole(SIGN_IN)
            .wide(),
            mode,
            window,
            cx,
        );
        let status = |about: &'static str| Row::new("Firefox", about).alone();
        let found = match &self.firefox {
            None => self.setting(status("Looking for Firefox..."), div(), window, cx),
            Some(FirefoxStatus::Missing) => {
                self.setting(status("Firefox is not installed"), div(), window, cx)
            }
            Some(FirefoxStatus::NoProfile) => self.setting(
                status("Firefox has no profile yet. It makes one at its first start."),
                div(),
                window,
                cx,
            ),
            Some(FirefoxStatus::Found(profiles)) if profiles.len() < 2 => {
                self.setting(status("Firefox found"), div(), window, cx)
            }
            Some(FirefoxStatus::Found(profiles)) => {
                let chosen = self.settings.firefox_profile.as_deref();
                let label = match (chosen, profile_named(profiles, chosen)) {
                    (None, _) => USED_LAST.into(),
                    (_, Some(profile)) => profile.name.clone(),
                    (Some(_), None) => "Not there any more".into(),
                };
                self.setting(
                    Row::new("Profile", "Firefox found"),
                    self.list_setting("profile", "Profile", label, profile_menu, cx),
                    window,
                    cx,
                )
            }
        };
        [mode, found]
    }

    fn zoom_row(&self, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let zoom = self.settings.zoom;
        let step = change(cx, |this, way, window, cx| {
            this.set_zoom(stepped(this.settings.zoom, way), window, cx);
        });
        let (least, most) = (stepped(zoom, -1) == zoom, stepped(zoom, 1) == zoom);
        let steps = stepper(
            "zoom",
            "Zoom",
            format!("{zoom}%"),
            least,
            most,
            &self.palette,
            step,
        );
        let row = Row::new("Zoom", "Ctrl + and Ctrl - change it anywhere");
        self.setting(row, steps, window, cx)
    }

    fn shortcuts(&self) -> Div {
        let p = &self.palette;
        let rows = SHORTCUTS.iter().map(|(keys, what)| {
            let keys = keys.iter().map(|key| {
                div()
                    .h(px(24.))
                    .min_w(px(24.))
                    .px(px(7.))
                    .rounded(px(6.))
                    .bg(rgb(p.on_page(0.08)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(*key)
            });
            div()
                .h(px(36.))
                .gap(px(14.))
                .flex()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .child(*what),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .gap(px(4.))
                        .text_size(px(12.5))
                        .text_color(rgb(p.on_page(0.8)))
                        .children(keys),
                )
        });
        // Below this the longest name would be cut beside its keys.
        let columns = if self.width < 600. { 1 } else { 2 };
        div()
            .grid()
            .grid_cols(columns)
            .gap_x(px(44.))
            .children(rows)
    }

    fn about_row(&self, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let licences = button("licences", "Licences", false, &self.palette)
            .min_w(px(LEAST))
            .on_click(cx.listener(|this, _, window, cx| this.show_licences(window, cx)));
        let row = Row::new("About", "Free and open, MIT or Apache-2.0")
            .named(app_named(env!("CARGO_PKG_VERSION")));
        self.setting(row, licences, window, cx)
    }

    // ---- Shared by them ----

    pub(super) fn setting(
        &self,
        row: Row,
        control: impl IntoElement,
        window: &mut Window,
        cx: &mut App,
    ) -> Stateful<Div> {
        let p = &self.palette;
        let under = self.width < SLIM || row.wide && self.layout() == Layout::Tiny;
        let small = |text: SharedString, colour: u32| {
            div()
                .mt(px(1.))
                .text_size(px(13.))
                .line_height(px(19.))
                .text_color(rgb(colour))
                .child(text)
        };
        let words = div()
            .min_w_0()
            .max_w_full()
            .when(!under, |d| d.flex_1())
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .child(row.name.clone()),
            )
            .when(!row.about.is_empty(), |d| {
                d.child(small(row.about, p.small_on(p.card())))
            })
            .when(!row.problem.is_empty(), |d| {
                d.child(small(row.problem, p.warning()))
            });
        let key = (ElementId::from("control"), row.id);
        let focus = window.use_keyed_state(key, cx, |_, cx| cx.focus_handle());
        let focus = focus.read(cx).clone();
        // The same for screen readers.
        let control = div()
            .id("control")
            .when_some(row.whole.clone(), |d, whole| {
                d.role(Role::Group)
                    .aria_label(row.name.clone())
                    .aria_description(whole)
            })
            .child(control);
        let words = match row.whole {
            None => words.into_any_element(),
            Some(whole) => {
                let keys = focus.contains_focused(window, cx) && window.last_input_was_keyboard();
                let card = keys.then(|| {
                    // It must not hide the control.
                    let (anchor, spot) = match under {
                        true => (Anchor::BottomLeft, div().top_0()),
                        false => (Anchor::TopLeft, div().bottom_0()),
                    };
                    let card = div().py(px(6.)).child(long_card(whole.clone(), p, window));
                    let card = anchored()
                        .anchor(anchor)
                        .snap_to_window_with_margin(gpui::px(8.))
                        .child(card);
                    spot.absolute().left_0().size_0().child(deferred(card))
                });
                words
                    .relative()
                    .children(card)
                    .id("words")
                    .when(!keys, |d| d.tooltip(long_tip(p, whole)))
                    .into_any_element()
            }
        };
        let line = div()
            .id(row.id)
            .min_h(px(60.))
            .py(px(10.))
            .flex()
            .map(|d| match under {
                true => d
                    .flex_col()
                    .items_start()
                    .when(!row.alone, |d| d.gap(px(10.))),
                false => d.items_center().gap(px(20.)),
            })
            .child(words)
            .child(
                control
                    .track_focus(&focus)
                    // A click between two buttons is for neither.
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .flex_none()
                    .max_w_full(),
            );
        follow_focus(
            line,
            (ElementId::from("setting"), row.id),
            &self.settings_page.scroll,
            window,
            cx,
        )
    }

    /// A button that opens a list to choose from.
    fn list_setting(
        &self,
        id: &'static str,
        name: &'static str,
        label: impl Into<SharedString>,
        menu: fn() -> Menu,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = ElementId::from(id);
        let open = self.menu_open(&key);
        let button = list_button(id, name, label, Size::Settings, open, &self.palette);
        self.opens_menu(button, key, menu, cx).into_any_element()
    }

    pub(super) fn on_off(
        &self,
        id: &'static str,
        name: &'static str,
        on: bool,
        cx: &mut Context<Self>,
        set: fn(&mut Settings, bool),
    ) -> AnyElement {
        let pick = change(cx, move |this, ix: usize, _, cx| {
            this.change_settings(|settings| set(settings, ix == 1), cx);
        });
        let choices = ["Off", "On"];
        segmented(id, &choices, on.into(), Size::Settings, &self.palette, pick)
            .aria_label(name)
            .into_any_element()
    }
}

/// "Blinksave 0.1.0".
pub(super) fn app_named(version: &str) -> String {
    format!("{NAME} {version}")
}

/// Lets a control, which knows only the app, change the window.
pub(super) fn change<T: 'static>(
    cx: &Context<Shell>,
    change: impl Fn(&mut Shell, T, &mut Window, &mut Context<Shell>) + 'static,
) -> impl Fn(T, &mut Window, &mut App) + 'static {
    let this = cx.weak_entity();
    move |what, window, cx| {
        let _ = this.update(cx, |this, cx| change(this, what, window, cx));
    }
}

fn section(name: &'static str) -> Div {
    div()
        .pt(px(28.))
        .pb(px(10.))
        .text_size(px(15.))
        .line_height(px(20.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(name)
}

// ---- Menus ----

fn quality_menu() -> Menu {
    Menu::new(
        "Quality",
        176.,
        |shell| {
            let entry = |height| {
                Entry::new(height, quality(height))
                    .chosen(shell.settings.quality == height)
                    .item()
            };
            HEIGHTS.map(entry).into()
        },
        |shell, height, _, cx| shell.change_settings(|settings| settings.quality = height, cx),
    )
    .right()
}

fn format_menu() -> Menu {
    Menu::new(
        "Format",
        236.,
        |shell| {
            let entry = |(format, remark, _)| {
                Entry::new(format, container(format))
                    .remark(remark)
                    .chosen(shell.settings.video_container == format)
                    .item()
            };
            FORMATS.map(entry).into()
        },
        |shell, format, _, cx| {
            shell.change_settings(|settings| settings.video_container = format, cx);
        },
    )
    .right()
}

fn firefox_menu() -> Menu {
    Menu::new(
        "Use my sign-in",
        176.,
        |shell| {
            let entry = |(mode, name)| {
                Entry::new(mode, name)
                    .chosen(shell.settings.firefox == mode)
                    .item()
            };
            FIREFOX.map(entry).into()
        },
        |shell, mode, _, cx| shell.change_settings(|settings| settings.firefox = mode, cx),
    )
}

/// Without a choice, yt-dlp takes this one.
const USED_LAST: &str = "Used last";

fn profile_named<'a>(profiles: &'a [Profile], folder: Option<&str>) -> Option<&'a Profile> {
    profiles
        .iter()
        .find(|profile| Some(profile.folder.as_str()) == folder)
}

fn profile_menu() -> Menu {
    Menu::new(
        "Profile",
        236.,
        |shell| {
            let chosen = &shell.settings.firefox_profile;
            let mut items = vec![Entry::new(None, USED_LAST).chosen(chosen.is_none()).item()];
            if let Some(FirefoxStatus::Found(profiles)) = &shell.firefox {
                items.extend(profiles.iter().map(|profile| {
                    let folder = Some(profile.folder.clone());
                    let on = *chosen == folder;
                    let remark = if profile.store { "" } else { "No sign-ins" };
                    Entry::new(folder, profile.name.clone())
                        .remark(remark)
                        .chosen(on)
                        .item()
                }));
            }
            items
        },
        |shell, folder, _, cx| {
            shell.change_settings(|settings| settings.firefox_profile = folder, cx);
        },
    )
    .right()
    .most_rows(8.5)
}
