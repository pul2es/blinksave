//! `Restart to update`: a new version takes the place of the running one.

use std::{path::PathBuf, sync::Arc, thread, time::Duration};

use blinksave_engine::{
    api::Command,
    app_update::{AppUpdateState, AppUpdater, UpdateError},
};
use gpui::{
    AnyElement, AsyncApp, Context, FontWeight, FutureExt as _, InteractiveElement as _,
    IntoElement as _, MouseButton, ParentElement as _, Role, StatefulInteractiveElement as _,
    Styled as _, WeakEntity, Window, div, prelude::FluentBuilder as _, rgb, transparent_black,
};

use super::{
    Shell,
    parts::{icon, motion, tip},
    telling::is_under_way,
    toast::Action,
};
use crate::{
    OnlyInstance, SHUTDOWN,
    platform::{give_way, handle_of, say},
    theme::mix,
    zoom::{Layout, px},
};

/// How often it is asked whether dragged files are still out.
const LOOKS_AGAIN: Duration = Duration::from_millis(100);

/// What replaces the running program.
#[derive(Clone)]
pub struct Updating {
    /// The engine has it too.
    pub updater: Arc<AppUpdater>,
    /// The running program.
    pub exe: PathBuf,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Restart {
    No,
    /// The user wants it, and downloads go on.
    AfterDownloads,
    Now,
}

impl Shell {
    pub(super) fn update_ready(&self) -> bool {
        matches!(self.app_update, Some(AppUpdateState::Ready(_)))
    }

    /// The first press waits for the downloads, the second one does not.
    pub(super) fn restart_to_update(&mut self, cx: &mut Context<Self>) {
        match self.restart {
            Restart::Now => {}
            Restart::No if self.jobs.values().any(|job| is_under_way(&job.state)) => {
                self.restart = Restart::AfterDownloads;
                let cancel = Action::new("Cancel", |this, _, cx| {
                    if this.restart == Restart::AfterDownloads {
                        this.restart = Restart::No;
                        cx.notify();
                    }
                });
                let text = "Blinksave restarts when the downloads are done";
                self.show_toast(text, Some(cancel), cx);
            }
            Restart::No | Restart::AfterDownloads => self.restart_now(cx),
        }
    }

    pub(super) fn restart_if_done(&mut self, cx: &mut Context<Self>) {
        if self.restart == Restart::AfterDownloads
            && !self.jobs.values().any(|job| is_under_way(&job.state))
        {
            self.restart_now(cx);
        }
    }

    fn restart_now(&mut self, cx: &mut Context<Self>) {
        let Some(updating) = self.updating.clone() else {
            self.restart = Restart::No;
            return self.show_toast("Couldn't restart: this is only a scene", None, cx);
        };
        self.restart = Restart::Now;
        cx.notify();
        cx.spawn(async move |this, cx| {
            if let Err(error) = prepare(updating.clone()).await {
                let _ = this.update(cx, |this, cx| {
                    this.restart = Restart::No;
                    // Another copy of the app is at it, and will say what comes of it.
                    if !matches!(error, UpdateError::Busy) {
                        this.show_toast(format!("Couldn't update Blinksave: {error}"), None, cx);
                    }
                    cx.notify();
                });
                return;
            }
            // Another program may still be at work with dragged files.
            let out = |this: &Shell, _: &_| this.files_are_out();
            while this.read_with(cx, out).unwrap_or(false) {
                cx.background_executor().timer(LOOKS_AGAIN).await;
            }
            // There is no way back from here.
            swap(this, updating, cx).await;
        })
        .detach();
    }

    pub(super) fn restart_label(&self) -> &'static str {
        match self.restart {
            Restart::AfterDownloads => "Restart now",
            _ => "Restart to update",
        }
    }

    /// Stands behind the tabs. The smallest window has a dot at the settings in its place.
    pub(super) fn restart_button(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.update_ready() || self.layout() == Layout::Tiny {
            return None;
        }
        let p = &self.palette;
        let named = self.layout() == Layout::Wide;
        let label = self.restart_label();
        let ring = rgb(mix(p.accent, p.shell, 0.8));
        let (hover, pressed) = (rgb(p.on_shell(0.13)), rgb(p.on_shell(0.18)));
        let seen = self
            .ready_since
            .map_or(1., |since| motion(since, window, cx));
        let busy = self.restart == Restart::Now;
        let button = div()
            .id("restart-to-update")
            .role(Role::Button)
            .aria_label(label)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .h(px(28.))
            .mb(px(3.))
            .rounded(px(8.))
            .border_2()
            .border_color(transparent_black())
            .bg(rgb(p.on_shell(0.08)))
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .whitespace_nowrap()
            .tab_index(0)
            .focus_visible(move |d| d.border_color(ring))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .opacity(if busy { 0.5 } else { seen })
            .when(!busy, |d| {
                d.cursor_pointer()
                    .hover(move |d| d.bg(hover))
                    .active(move |d| d.bg(pressed))
                    .on_click(cx.listener(|this, _, _, cx| this.restart_to_update(cx)))
            });
        let button = if named {
            button.ml(px(12.)).px(px(9.)).child(label)
        } else {
            let sign = icon("arrow-clockwise", p.shell_ink).size(px(17.));
            let button = button.ml(px(6.)).w(px(28.)).child(sign);
            button.tooltip(tip(p, label, ""))
        };
        Some(button.into_any_element())
    }
}

/// Checks and unpacks the new version, which takes a moment, on a thread of its own.
async fn prepare(Updating { updater, exe }: Updating) -> Result<(), UpdateError> {
    let (answer, result) = async_channel::bounded(1);
    let work = move || {
        let _ = answer.try_send(updater.prepare(&exe));
    };
    let thread = thread::Builder::new().name("prepare-update".into());
    thread.spawn(work)?;
    result
        .recv()
        .await
        .unwrap_or(Err(UpdateError::NothingReady))
}

/// Ends this process in favour of the new version.
async fn swap(this: WeakEntity<Shell>, updating: Updating, cx: &mut AsyncApp) {
    let stopped = this.update(cx, |this, _| {
        this.closing();
        let (answer, stopped) = async_channel::bounded(1);
        this.send(Command::Shutdown(answer));
        stopped
    });
    // Closed by the user meanwhile. The update is put in at the next start.
    let Ok(stopped) = stopped else { return };
    let executor = cx.background_executor().clone();
    let _ = stopped.recv().with_timeout(SHUTDOWN, &executor).await;

    let window = cx.update(|cx| {
        if let Some(guard) = cx.global_mut::<OnlyInstance>().0.take() {
            guard.release();
        }
        let window = cx.windows().first().copied()?;
        window.update(cx, |_, window, _| handle_of(window)).ok()?
    });
    if let Some(window) = window {
        // The old process may have to wait a while for the first frame of the new one.
        give_way(window);
    }
    let error = updating.updater.swap_and_restart();
    say(&format!(
        "Couldn't start Blinksave again: {error}. Open it from the Start menu."
    ));
    std::process::exit(1);
}
