//! What the app tells outside of its window: how far the downloads are, in the taskbar, and that
//! they are done, in a notification of Windows.

use std::collections::HashSet;

use blinksave_engine::queue::{Job, JobId, State, Step};
use gpui::{App, Context, SystemNotification, Window};

use super::{
    Shell,
    line::{prepares_anew, progress},
};
use crate::platform::{Progress, Taskbar, handle_of, is_in_front};

/// The name of the one notification. A new one replaces it.
const DONE: &str = "all-done";

#[derive(Default)]
pub(super) struct Telling {
    taskbar: Taskbar,
    /// The rows that were under way since nothing was. One that is saved still counts, or the
    /// progress would go back. It does go back when the preparing of one begins, as the bar in its
    /// row does.
    together: HashSet<JobId>,
}

/// Something is being done for it, or will be without the user.
pub(super) fn is_under_way(state: &State) -> bool {
    match state {
        State::Waiting
        | State::Starting
        | State::Running
        | State::Pausing
        | State::Live
        | State::Finishing(_)
        | State::Offline { .. } => true,
        State::Reading | State::Ready | State::Paused | State::Saved(_) | State::Failed(_) => false,
    }
}

impl Shell {
    pub(super) fn show_in_taskbar(&mut self, window: &Window) {
        let progress = self.progress();
        if let Some(window) = handle_of(window) {
            self.telling.taskbar.show(window, progress);
        }
    }

    fn progress(&mut self) -> Progress {
        let under_way = self.rows().filter(|job| is_under_way(&job.state));
        let under_way: Vec<JobId> = under_way.map(|job| job.id).collect();
        if under_way.is_empty() {
            self.telling.together.clear();
            return Progress::None;
        }
        self.telling.together.extend(under_way);
        let (mut done, mut all, mut known) = (0., 0., false);
        for job in self.rows() {
            if !self.telling.together.contains(&job.id) {
                continue;
            }
            let weight = videos_of(job);
            let look = self.downloads.looks.get(&job.id);
            let was = look.is_some_and(|look| look.prepares);
            let part = match job.state {
                // As the bar of its row.
                State::Finishing(Step::Preparing) => job.prepared.unwrap_or_default(),
                State::Saved(_) | State::Finishing(_) => 1.,
                // A recording has no end that could be known, and the others wait for the user.
                State::Live | State::Paused | State::Failed(_) => continue,
                State::Pausing if was => continue,
                _ if prepares_anew(job, was, self.editing()) => 0.,
                _ => f64::from(progress(job)),
            };
            // Of a recording only the preparing can be measured.
            known |= job.total.is_some() || job.prepared.is_some();
            done += weight * part;
            all += weight;
        }
        if all == 0. {
            Progress::None
        } else if known {
            Progress::Part((done / all * 100.) as u8)
        } else {
            Progress::Unknown
        }
    }

    /// Only if the user is elsewhere.
    pub(super) fn tell_all_done(saved: usize, window: &Window, cx: &App) {
        if is_in_front(window) {
            return;
        }
        let title = if saved == 1 {
            "1 download saved".into()
        } else {
            format!("{saved} downloads saved")
        };
        cx.show_system_notification(SystemNotification {
            tag: DONE.into(),
            title: title.into(),
            body: "".into(),
            actions: Vec::new(),
        });
    }

    /// A click on the notification leads to the window.
    pub(super) fn answer_notifications(window: &Window, cx: &App) {
        let window = window.window_handle();
        cx.on_system_notification_response(move |_, cx| {
            // It fails only when the window is gone.
            let _ = window.update(cx, |_, window, _| window.activate_window());
        });
    }

    /// Who is in the window needs no notification about it.
    pub(super) fn window_activated(&self, window: &Window, cx: &mut Context<Self>) {
        if window.is_window_active() {
            cx.dismiss_system_notification(DONE);
        }
    }
}

/// How much of the whole a row is.
fn videos_of(job: &Job) -> f64 {
    let entries = job.media.as_ref().map_or(0, |media| media.entries.len());
    match job.total {
        // Of a playlist only the chosen videos count, in thousandths.
        Some(total) if entries > 0 => total as f64 / 1000.,
        _ => 1.,
    }
}
