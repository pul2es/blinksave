//! The part of the settings about newer versions of the app and its tools.

use std::time::Duration;

use blinksave_engine::{
    api::Command,
    tools::{Busy, Channel, Tool, ToolStatus},
};
use gpui::{
    Context, Div, ParentElement as _, SharedString, Stateful, StatefulInteractiveElement as _,
    Styled as _, Task, Window, div,
};

use super::{
    Shell,
    controls::{Size, button, segmented},
    days,
    parts::tabular,
    settings::{Row, app_named, change},
    words::size_of,
};
use crate::zoom::px;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// An answer that comes sooner needs no word about waiting.
const SOON: Duration = Duration::from_millis(300);
/// No answer after this means that there is nothing to tell.
const LONG: Duration = Duration::from_secs(20);

/// The order in which they are named.
const NAMED: [Tool; 3] = [Tool::YtDlp, Tool::Ffmpeg, Tool::Deno];

/// How far the updater of the app is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppUpdate {
    /// This is the newest version.
    Same,
    Downloading {
        done: u64,
        total: u64,
    },
    /// The version that a restart puts in.
    Ready(String),
    /// A whole sentence for the user.
    Failed(String),
}

/// `Check for updates` was pressed.
pub(super) struct Asked {
    /// It takes so long that the row says it.
    slow: bool,
    _timer: Task<()>,
}

impl Shell {
    pub fn set_app_update(&mut self, state: AppUpdate, cx: &mut Context<Self>) {
        self.app_update = Some(state);
        self.settings_page.app_asked = None;
        cx.notify();
    }

    fn restart_to_update(&mut self, cx: &mut Context<Self>) {
        // The updater is joined to the window together with the engine.
        self.show_toast("Couldn't restart: there is no updater yet", None, cx);
    }

    pub(super) fn update_rows(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> [Stateful<Div>; 5] {
        let settings = &self.settings;
        let app = self.on_off("app-updates", settings.app_updates, cx, |settings, on| {
            settings.app_updates = on;
        });
        let tools = self.on_off("tool-updates", settings.tool_updates, cx, |settings, on| {
            settings.tool_updates = on;
        });
        let channels = [Channel::Stable, Channel::Nightly];
        let pick = change(cx, move |this, ix: usize, _, cx| {
            this.change_settings(|settings| settings.channel = channels[ix], cx);
        });
        let channel = segmented(
            "channel",
            &["Stable", "Nightly"],
            usize::from(settings.channel == Channel::Nightly),
            Size::Settings,
            &self.palette,
            pick,
        );
        [
            self.app_row(window, cx),
            self.setting(
                Row::new(
                    "Update the app automatically",
                    "A new version is put in at a restart and never stops a download",
                ),
                app,
                window,
                cx,
            ),
            self.setting(
                Row::new(
                    "Update tools automatically",
                    "Sites change often, and old tools stop working",
                ),
                tools,
                window,
                cx,
            ),
            self.tools_row(window, cx),
            self.setting(
                Row::new("yt-dlp channel", "Nightly gets fixes sooner"),
                channel,
                window,
                cx,
            ),
        ]
    }

    fn app_row(&self, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = &self.palette;
        let row = |about: SharedString| Row::new("app", about).named(app_named(VERSION)).wide();
        let check = |busy: bool| {
            waiting(button("check-app", "Check for updates", false, p), busy).on_click(cx.listener(
                move |this, _, _, cx| {
                    if !busy && this.settings_page.app_asked.is_none() {
                        this.settings_page.app_asked =
                            Some(Self::asked(cx, |this| &mut this.settings_page.app_asked));
                        this.send(Command::CheckApp);
                        cx.notify();
                    }
                },
            ))
        };
        let slow = is_slow(&self.settings_page.app_asked);
        let (row, control) = match &self.app_update {
            Some(AppUpdate::Ready(version)) => {
                let row = row("Without a restart it is put in at the next start".into())
                    .named(format!("{} is ready", app_named(version)));
                let restart = button("restart", "Restart to update", false, p)
                    .on_click(cx.listener(|this, _, _, cx| this.restart_to_update(cx)));
                (row, restart)
            }
            Some(AppUpdate::Downloading { done, total }) => {
                let about = format!("Getting a newer version, {}", size_of(*done, *total));
                (row(about.into()), check(true))
            }
            _ if slow => (row("Looking for a newer version...".into()), check(true)),
            Some(AppUpdate::Same) => (row("This is the newest version".into()), check(false)),
            Some(AppUpdate::Failed(problem)) => {
                let row = row(SharedString::default()).problem(problem.clone());
                (row, check(false))
            }
            None => (
                row("No newer version was looked for yet".into()),
                check(false),
            ),
        };
        tabular(self.setting(row, control, window, cx))
    }

    fn tools_row(&self, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = &self.palette;
        let busy = self.tools.iter().any(|tool| tool.busy.is_some());
        let about = match arriving(&self.tools) {
            Some(text) => text,
            None if is_slow(&self.settings_page.tools_asked) => {
                "Looking for newer versions...".into()
            }
            None => versions(&self.tools),
        };
        let problem = self.tools.iter().find_map(|tool| tool.problem.clone());
        let row = Row::new("Tools", about)
            .problem(problem.filter(|_| !busy).unwrap_or_default())
            .wide();
        let repair = waiting(button("repair", "Repair", false, p), busy).on_click(cx.listener(
            move |this, _, _, _| {
                if !busy {
                    this.send(Command::RepairTools);
                }
            },
        ));
        let check = waiting(button("check-tools", "Check for updates", false, p), busy).on_click(
            cx.listener(move |this, _, _, cx| {
                if !busy && this.settings_page.tools_asked.is_none() {
                    this.settings_page.tools_asked =
                        Some(Self::asked(cx, |this| &mut this.settings_page.tools_asked));
                    this.send(Command::CheckTools);
                    cx.notify();
                }
            }),
        );
        let buttons = div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .child(repair)
            .child(check);
        tabular(self.setting(row, buttons, window, cx))
    }

    /// `place` is where the result is kept.
    fn asked(cx: &mut Context<Self>, place: fn(&mut Shell) -> &mut Option<Asked>) -> Asked {
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SOON).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(asked) = place(this) {
                    asked.slow = true;
                }
                cx.notify();
            });
            cx.background_executor().timer(LONG).await;
            let _ = this.update(cx, |this, cx| {
                *place(this) = None;
                cx.notify();
            });
        });
        Asked {
            slow: false,
            _timer: timer,
        }
    }
}

fn is_slow(asked: &Option<Asked>) -> bool {
    asked.as_ref().is_some_and(|asked| asked.slow)
}

/// A button that does nothing while `busy`. It keeps its place, and the
/// keyboard if it had it.
fn waiting(button: Stateful<Div>, busy: bool) -> Stateful<Div> {
    if busy {
        button.opacity(0.5).cursor_default()
    } else {
        button
    }
}

/// "Getting yt-dlp and Deno, 12 of 72 MB".
fn arriving(tools: &[ToolStatus]) -> Option<String> {
    let of = |tool: &Tool| tools.iter().find(|status| status.tool == *tool);
    let busy: Vec<_> = NAMED.iter().filter_map(of).collect();
    let (mut names, mut sum, mut whole) = (Vec::new(), 0, Some(0));
    for status in &busy {
        if let Some(Busy::Fetching { done, total }) = status.busy {
            names.push(status.tool.name());
            sum += done;
            whole = whole.zip(total).map(|(all, one)| all + one);
        }
    }
    if names.is_empty() {
        let new = busy
            .iter()
            .find(|status| status.busy == Some(Busy::Installing))?;
        return Some(format!("Putting in {}...", new.tool.name()));
    }
    let names = in_a_row(&names);
    Some(match whole.filter(|whole| *whole > 0) {
        Some(whole) => format!("Getting {names}, {}", size_of(sum, whole)),
        None => format!("Getting {names}..."),
    })
}

/// "yt-dlp 2026.12.21, ffmpeg 8.0.1, Deno 2.6.1. Checked today at 14:05."
fn versions(tools: &[ToolStatus]) -> String {
    let of = |tool: &Tool| tools.iter().find(|status| status.tool == *tool);
    let known: Vec<_> = NAMED.iter().filter_map(of).collect();
    let there: Vec<_> = known
        .iter()
        .filter_map(|status| {
            Some(format!(
                "{} {}",
                status.tool.name(),
                status.version.as_ref()?
            ))
        })
        .collect();
    let missing: Vec<_> = known
        .iter()
        .filter(|status| status.version.is_none())
        .map(|status| status.tool.name())
        .collect();
    let mut parts = Vec::new();
    if !there.is_empty() {
        parts.push(format!("{}.", there.join(", ")));
    }
    if !missing.is_empty() {
        let verb = if missing.len() == 1 { "is" } else { "are" };
        parts.push(format!("{} {verb} missing.", in_a_row(&missing)));
    }
    // The one that was checked longest ago tells how old the answer is.
    let checked = known.iter().map(|status| status.checked).min().flatten();
    if let Some(checked) = checked {
        parts.push(format!("Checked {}.", days::moment(checked)));
    }
    parts.join(" ")
}

/// "yt-dlp, ffmpeg and Deno".
fn in_a_row(names: &[&str]) -> String {
    match names {
        [first @ .., last] if !first.is_empty() => format!("{} and {last}", first.join(", ")),
        _ => names.concat(),
    }
}
