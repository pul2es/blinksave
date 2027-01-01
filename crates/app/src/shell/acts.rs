//! What the buttons of the rows do.

use std::{collections::HashSet, time::Duration};

use blinksave_engine::{
    api::{Command, HistoryCommand},
    queue::{Job, JobId, State, Step},
    settings::Tab,
};
use gpui::{ClickEvent, Context, PathPromptOptions};

use super::{
    Shell,
    line::{Together, title, weight},
    row::Act,
    tile::is_picture,
    toast::Action,
    words::format_of,
};

/// So long `Skip` does nothing after it has appeared.
const SKIP_WAITS: Duration = Duration::from_millis(700);

impl Shell {
    /// A click on the main button. The second click of two must not do what
    /// the first one has put there: `Download` turns into `Pause`. To pause
    /// and to go on at once is meant.
    pub(super) fn clicked(&mut self, id: JobId, act: Act, e: &ClickEvent, cx: &mut Context<Self>) {
        if self.comes_too_soon(id, act) {
            return;
        }
        let turns = |act| matches!(act, Act::Pause | Act::Resume);
        let before = self.downloads.clicked.replace((id, act));
        let meant = before.is_some_and(|(old, before)| old == id && turns(before) && turns(act));
        if let ClickEvent::Mouse(click) = e
            && !turns(act)
        {
            self.downloads.quiet = Some((id, click.up.position));
        }
        if e.click_count() == 1 || meant {
            self.act(id, act, cx);
        }
    }

    /// `Skip` takes the place of `Pause` by itself, and nothing brings back
    /// what it ends. Who acts right then has meant the other.
    pub(super) fn comes_too_soon(&self, id: JobId, act: Act) -> bool {
        let since = self.downloads.looks.get(&id).and_then(|look| look.skips);
        act == Act::Skip && since.is_none_or(|since| since.elapsed() < SKIP_WAITS)
    }

    /// A click on the x. After a double click the next row is under the mouse.
    pub(super) fn remove_clicked(&mut self, id: JobId, e: &ClickEvent, cx: &mut Context<Self>) {
        if e.click_count() == 1
            && let Some(job) = self.jobs.get(&id).cloned()
        {
            self.remove(&job, cx);
        }
    }

    pub(super) fn act(&mut self, id: JobId, act: Act, cx: &mut Context<Self>) {
        let Some(job) = self.jobs.get(&id).cloned() else {
            return;
        };
        match act {
            Act::Download if self.is_playlist(id) => {
                let picked = self.picked(id);
                if !picked.is_empty() {
                    self.send(Command::Pick(id, picked));
                    self.send(Command::Start(id));
                }
            }
            Act::Download | Act::StartNow => self.send(Command::Start(id)),
            Act::Pause => self.send(Command::Pause(id)),
            Act::Resume => self.send(Command::Resume(id)),
            Act::Skip => self.send(Command::SkipPreparing(id)),
            Act::RetryNow | Act::Retry => self.send(Command::Retry(id)),
            Act::StopAndKeep => self.send(Command::StopAndKeep(id)),
            Act::Nightly => self.send(Command::TryNightly(id)),
            Act::ChangeFolder => self.other_folder(id, cx),
            Act::Again => self.download_again(&job),
            Act::Folder => {
                let State::Saved(file) = &job.state else {
                    return;
                };
                let file = file.path.clone();
                if self.is_playlist(id) && job.is_post() {
                    let saved = self
                        .videos_of(id)
                        .into_iter()
                        .filter_map(|job| match &job.state {
                            State::Saved(file) => Some(file.path.clone()),
                            _ => None,
                        });
                    self.show_in_folder(saved.collect(), cx);
                } else if self.is_playlist(id) {
                    self.open_folder(file, cx);
                } else {
                    self.show_in_folder(vec![file], cx);
                }
            }
        }
    }

    pub(super) fn fetch_tools_again(&mut self, cx: &mut Context<Self>) {
        if self.downloads.first_start.failed() {
            self.send(Command::CheckTools);
            cx.notify();
        }
    }

    /// The file is gone. The history knows how it was downloaded.
    fn download_again(&self, job: &Job) {
        let State::Saved(file) = &job.state else {
            return;
        };
        let entry = self
            .history
            .iter()
            .rfind(|entry| entry.paths().contains(&file.path.as_path()));
        // First, or the link would be on the list already.
        self.send(Command::Forget(job.id));
        self.send(match entry {
            Some(entry) => Command::History(HistoryCommand::Again(entry.id)),
            None => Command::Add(vec![job.url.clone()]),
        });
    }

    /// The disk is full or closed. The new folder counts for this job too.
    fn other_folder(&mut self, id: JobId, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = answer.await else {
                return;
            };
            let Some(folder) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.change_settings(|settings| settings.folder = folder, cx);
                this.send(Command::Retry(id));
            });
        })
        .detach();
    }

    /// Hides a row. For a while it can come back.
    pub(super) fn remove(&mut self, job: &Job, cx: &mut Context<Self>) {
        let id = job.id;
        self.send(Command::Remove(id));
        let at = self.downloads.at;
        let undo = Action::undo(move |this, window, cx| {
            this.send(Command::UndoRemove(id));
            this.show_tab(Tab::Downloads, false, window, cx);
            this.downloads.expect_back(id, at);
        })
        .or_else(move |this, _| {
            this.send(Command::Forget(id));
            this.downloads.forget_choices(&this.jobs);
        });
        let title = title(job);
        self.show_toast(format!("“{title}” removed"), Some(undo), cx);
        // After the toast before it has let go of its own.
        self.downloads.keep_choices(id);
    }

    /// How far the videos of a playlist are. None if it is not one.
    pub(super) fn together(&self, header: JobId) -> Option<Together> {
        if !self.is_playlist(header) {
            return None;
        }
        let videos = self.videos_of(header);
        let mut sum = Together {
            all: videos.len(),
            ..Together::default()
        };
        let seconds = |job: &Job| job.media.as_ref().and_then(|media| media.seconds);
        let editing = self.editing();
        let (mut bytes, mut length) = (0., 0.);
        let (mut preparing, mut coming, mut waiting) = (false, false, false);
        let mut endings = HashSet::new();
        for job in &videos {
            match is_picture(job) {
                true => sum.pictures += 1,
                false => sum.clips += 1,
            }
            sum.bytes += match &job.state {
                State::Saved(file) => file.bytes,
                _ => job.done,
            };
            match &job.state {
                State::Finishing(Step::Preparing) => preparing = true,
                State::Saved(file) => {
                    sum.unprepared += usize::from(file.unprepared.is_some());
                    endings.extend(file.path.extension());
                }
                State::Waiting | State::Offline { .. } => waiting = true,
                State::Paused | State::Failed(_) => {}
                _ => coming = true,
            }
            sum.saved += usize::from(matches!(job.state, State::Saved(_)));
            sum.failed += usize::from(matches!(job.state, State::Failed(_)));
            if let (Some(weight), Some(seconds)) = (weight(job, editing), seconds(job)) {
                bytes += weight as f64;
                length += seconds as f64;
            }
        }
        sum.prepares = preparing && !coming;
        sum.only_prepares = sum.prepares && !waiting;
        if endings.len() == 1 {
            let mut endings = endings.iter();
            sum.format = endings.next().map(|it| format_of(&it.to_string_lossy()));
        }
        // Those that have not begun are taken to weigh as much a second.
        let rest = videos.iter().filter(|job| {
            !matches!(
                job.state,
                State::Saved(_) | State::Failed(_) | State::Paused
            )
        });
        let left = |job: &&Job| {
            let weight = weight(job, editing)
                .map(|weight| weight as f64)
                .or_else(|| {
                    let seconds = seconds(job).filter(|_| length > 0.)?;
                    Some(seconds as f64 * bytes / length)
                });
            weight.map(|weight| (weight - job.done as f64).max(0.))
        };
        sum.left = rest.map(left).sum();
        Some(sum)
    }
}
