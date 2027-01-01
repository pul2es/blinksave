//! What the user wants. A command for a job that is gone, or in a state it does not fit, does
//! nothing.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;

use super::ends::goes_on;
use super::{After, Attempt, Core, RunKind, groups};
use crate::api::{Command, Deleted, HistoryCommand, Note, Update};
use crate::files::Task;
use crate::queue::{Job, JobId, State, Step};
use crate::settings::Settings;
use crate::tools::{Tools, Why};
use crate::ytdlp::{Choice, Container, Kind, Media, is_web_address};

impl Attempt {
    /// The user has touched the job, so everything may be tried again.
    pub(super) fn renew(&mut self) {
        *self = Attempt {
            whole: self.whole,
            start: self.start,
            ..Attempt::default()
        };
    }
}

impl Core {
    pub(super) fn command(&mut self, command: Command) {
        match command {
            Command::Add(links) => self.add(&links),
            Command::TakeWholePlaylist(id) => self.take_whole_playlist(id),
            Command::Choose(id, choice) => self.choose(id, choice),
            Command::Pick(id, videos) => self.pick(id, &videos),
            Command::Start(id) => self.start_jobs(id),
            Command::Resume(id) => self.go(id, |state| {
                matches!(
                    state,
                    State::Paused | State::Pausing | State::Offline { .. }
                )
            }),
            Command::Retry(id) => {
                self.want_tools();
                self.go(id, |state| {
                    matches!(state, State::Failed(_) | State::Offline { .. })
                });
            }
            Command::Pause(id) => {
                for id in self.with_videos(id) {
                    self.pause(id);
                }
            }
            Command::PauseAll => {
                for id in self.queue.order() {
                    self.pause(id);
                }
            }
            Command::SkipPreparing(id) => {
                for id in self.with_videos(id) {
                    self.skip_preparing(id);
                }
            }
            Command::StopAndKeep(id) => self.stop_and_keep(id),
            Command::Remove(id) => self.remove(id),
            Command::UndoRemove(id) => self.undo_remove(id),
            Command::Forget(id) => self.forget(id),
            Command::ClearSaved => self.clear_saved(),
            Command::Move(id, place) => {
                groups::move_to(&mut self.queue, id, place);
                self.outbox.order();
            }
            Command::Set(settings) => self.set(settings),
            Command::CheckTools => self.with_tools(|tools| drop(tools.check(Why::Asked))),
            Command::RepairTools => self.with_tools(|tools| drop(tools.repair())),
            Command::CheckApp => {
                if let Some(updater) = &self.updater {
                    updater.ask();
                }
            }
            Command::TryNightly(id) => self.try_nightly(id),
            Command::History(command) => self.history_command(command),
            // Taken by `run`.
            Command::Shutdown(_) => {}
        }
    }

    fn add(&mut self, links: &[String]) {
        let mut refused = false;
        for link in links.iter().map(|link| link.trim()) {
            if link.is_empty() {
                continue;
            }
            if !is_web_address(link) || link.contains(char::is_whitespace) {
                refused = true;
                continue;
            }
            // Someone may want the sound of a video that is saved.
            if let Some(id) = self.unsaved(link, None) {
                self.outbox.note(Note::AlreadyThere(id));
                continue;
            }
            let job = self.new_job(link.into());
            self.put_on_list(job);
            self.want_tools();
        }
        if refused {
            self.outbox.note(Note::NotALink);
        }
    }

    /// Somebody waits, so missing tools are not left to the pause after a failed download.
    fn want_tools(&mut self) {
        if self.no_tools.is_some() || self.tools.lease().is_none() {
            self.no_tools = None;
            self.tools.try_now();
        }
    }

    /// The job for this address that is not saved yet.
    fn unsaved(&self, url: &str, item: Option<u32>) -> Option<JobId> {
        let same = |job: &&Job| {
            let page = job.media.as_ref().map(|media| media.page.as_str());
            job.item == item
                && (job.url == url || page == Some(url))
                && !matches!(job.state, State::Saved(_))
        };
        self.queue.jobs().iter().find(same).map(|job| job.id)
    }

    fn new_job(&mut self, url: String) -> Job {
        let settings = self.settings.get();
        let (choice, folder) = (first_choice(settings), settings.folder.clone());
        Job::new(self.queue.new_id(), url, choice, folder)
    }

    fn put_on_list(&mut self, job: Job) {
        let id = job.id;
        self.queue.add_first(job);
        self.touch(id);
        self.outbox.order();
    }

    /// Reads the link again, this time with the playlist it names.
    fn take_whole_playlist(&mut self, id: JobId) {
        let fits = |job: &Job| {
            let ready = matches!(job.state, State::Ready | State::Failed(_));
            ready && job.media.as_ref().is_some_and(|media| media.in_playlist)
        };
        if !self.queue.get(id).is_some_and(fits) {
            return;
        }
        self.attempts.entry(id).or_default().whole = true;
        self.change(id, |job| {
            job.media = None;
            // That of one video is not that of the playlist.
            job.early_title = None;
            job.state = State::Reading;
        });
    }

    /// For a header it holds for its videos that have not begun.
    fn choose(&mut self, id: JobId, choice: Choice) {
        if self.queue.get(id).is_none() {
            return;
        }
        let videos = groups::videos(&self.queue, id);
        let is_header = !videos.is_empty();
        for video in videos.into_iter().chain([id]) {
            let fits = self.queue.get(video).is_some_and(|job| match job.state {
                State::Reading | State::Ready | State::Waiting => true,
                State::Paused | State::Failed(_) | State::Offline { .. } => {
                    !is_header || video == id || job.format_id.is_none()
                }
                _ => video == id && is_header,
            });
            // A stopped download may still be there. Reading a link does not ask for the choice.
            let run = self.runs.get(&video);
            if !fits || run.is_some_and(|run| run.kind != RunKind::Probe) {
                continue;
            }
            if is_header && video == id {
                // Its bar belongs to its videos.
                self.change(id, |job| job.choice = choice.clone());
                self.changed_groups.insert(id);
                continue;
            }
            self.change(video, |job| {
                if job.choice != choice {
                    job.choice = choice.clone();
                    // The parts of the old choice are of no use, so the run starts anew.
                    job.format_id = None;
                    job.done = 0;
                    job.total = None;
                }
            });
        }
        let mut settings = self.settings.get().clone();
        if settings.last.as_ref() != Some(&choice) {
            settings.last = Some(choice);
            self.settings.set(settings.clone());
            self.outbox.send(Update::Settings(settings));
        }
    }

    /// Takes the videos that were not picked and have not begun off the list.
    fn pick(&mut self, id: JobId, picked: &[JobId]) {
        let videos = groups::videos(&self.queue, id);
        if !videos.iter().any(|video| picked.contains(video)) {
            return;
        }
        let is_left = |video: &JobId| {
            let job = self.queue.get(*video);
            !picked.contains(video) && job.is_some_and(|job| job.state == State::Ready)
        };
        let left: Vec<JobId> = videos.iter().copied().filter(is_left).collect();
        for (_, job) in self.queue.remove(&left) {
            self.attempts.remove(&job.id);
            self.outbox.gone(job.id);
        }
        self.changed_groups.insert(id);
    }

    fn start_jobs(&mut self, id: JobId) {
        let ids = self.with_videos(id);
        let is = |id: &JobId, state: State| self.queue.get(*id).is_some_and(|j| j.state == state);
        let ready: Vec<JobId> = (ids.iter().copied())
            .filter(|id| is(id, State::Ready))
            .collect();
        if ready.is_empty() {
            // "Start now" on something that waits. Of a playlist only the next video goes ahead.
            if let Some(next) = ids.into_iter().find(|id| is(id, State::Waiting)) {
                self.attempts.entry(next).or_default().urgent = true;
            }
        }
        for id in ready {
            self.change(id, |job| job.state = State::Waiting);
        }
    }

    /// Takes up those jobs again whose state fits.
    fn go(&mut self, id: JobId, fits: fn(&State) -> bool) {
        for id in self.with_videos(id) {
            let Some(job) = self.queue.get(id).filter(|job| fits(&job.state)) else {
                continue;
            };
            if job.state == State::Pausing {
                if let Some(run) = self.runs.get_mut(&id) {
                    run.after = Some(After::Go);
                }
                continue;
            }
            // That of a playlist can say that the account does not help.
            for touched in [Some(id), job.group].into_iter().flatten() {
                if let Some(attempt) = self.attempts.get_mut(&touched) {
                    attempt.renew();
                }
            }
            self.change(id, |job| job.state = goes_on(job));
        }
    }

    fn pause(&mut self, id: JobId) {
        let Some(job) = self.queue.get(id) else {
            return;
        };
        match job.state {
            // The state of a header follows from its videos.
            _ if !groups::videos(&self.queue, id).is_empty() => {}
            State::Waiting | State::Offline { .. } if job.media.is_some() => {
                if let Some(attempt) = self.attempts.get_mut(&id) {
                    attempt.urgent = false;
                }
                self.change(id, |job| job.state = State::Paused);
            }
            // A recording cannot go on later, so it has no pause, not even while it starts.
            State::Starting | State::Running | State::Finishing(Step::Preparing)
                if !job.is_live() =>
            {
                if let Some(run) = self.runs.get_mut(&id) {
                    run.after = Some(After::Pause);
                    run.stop.ask();
                    self.change(id, |job| {
                        job.state = State::Pausing;
                        job.speed = None;
                    });
                }
            }
            State::Pausing => {
                if let Some(run) = self.runs.get_mut(&id) {
                    run.after = Some(After::Pause);
                }
            }
            _ => {}
        }
    }

    fn skip_preparing(&mut self, id: JobId) {
        let state = self.queue.get(id).map(|job| &job.state);
        if state == Some(&State::Finishing(Step::Preparing))
            && let Some(run) = self.runs.get(&id)
        {
            run.stop.skip();
        }
    }

    fn stop_and_keep(&mut self, id: JobId) {
        let is_live = self
            .queue
            .get(id)
            .is_some_and(|job| job.state == State::Live);
        let run = self.runs.get_mut(&id).filter(|_| is_live);
        if let Some(run) = run.filter(|run| run.kind == RunKind::Download) {
            run.after = Some(After::Keep);
            run.stop.ask();
            self.change(id, |job| {
                job.state = State::Finishing(Step::Joining);
                job.speed = None;
            });
        }
    }

    fn with_videos(&self, id: JobId) -> Vec<JobId> {
        let videos = groups::videos(&self.queue, id);
        if videos.is_empty() { vec![id] } else { videos }
    }

    fn set(&mut self, mut new: Settings) {
        let old = self.settings.get().clone();
        // These belong to the engine, and the window's copy may be older.
        new.firefox_told |= old.firefox_told;
        new.bad_app_version.clone_from(&old.bad_app_version);
        let usual = |s: &Settings| (s.kind, s.quality, s.video_container, s.audio_container);
        new.last = if usual(&new) == usual(&old) {
            old.last.clone()
        } else {
            // What was set last counts, so the choice before it is forgotten.
            None
        };
        self.settings.set(new);
        let folder = self.settings.get().folder.clone();
        if folder != old.folder {
            let moves =
                |job: &&Job| job.folder == old.folder && !matches!(job.state, State::Saved(_));
            let ids: Vec<JobId> = (self.queue.jobs().iter())
                .filter(moves)
                .map(|job| job.id)
                .collect();
            // A run that is under way still puts its file into the old folder.
            for id in ids {
                if !self.runs.contains_key(&id) {
                    self.change(id, |job| job.folder.clone_from(&folder));
                }
            }
        }
        self.settings_changed();
    }

    pub(super) fn settings_changed(&mut self) {
        let settings = self.apply_settings();
        self.outbox.send(Update::Settings(settings));
    }

    /// Passes the settings on to everybody but the window.
    pub(super) fn apply_settings(&mut self) -> Settings {
        let settings = self.settings.get().clone();
        self.tools.set_channel(settings.channel);
        self.tools.set_automatic(settings.tool_updates);
        if let Some(updater) = &self.updater {
            updater.set_automatic(settings.app_updates);
        }
        self.look_for_firefox();
        settings
    }

    /// One at a time: a second click while the first is at work does nothing.
    fn with_tools(&self, work: impl FnOnce(&Tools) + Send + 'static) {
        if self.tools_busy.swap(true, Ordering::AcqRel) {
            return;
        }
        let tools = Arc::clone(&self.tools);
        let busy = Arc::clone(&self.tools_busy);
        let work = move || {
            work(&tools);
            busy.store(false, Ordering::Release);
        };
        let started = thread::Builder::new()
            .name("tools-asked".into())
            .spawn(work);
        if started.is_err() {
            self.tools_busy.store(false, Ordering::Release);
        }
    }

    fn history_command(&mut self, command: HistoryCommand) {
        match command {
            HistoryCommand::Remove(id) => {
                if let Some(entry) = self.history.remove(id) {
                    self.removed_history.insert(id, entry);
                }
                self.outbox.history();
            }
            HistoryCommand::UndoRemove(id) => {
                if let Some(entry) = self.removed_history.remove(&id) {
                    self.history.put_back(entry);
                }
                self.outbox.history();
            }
            HistoryCommand::DeleteFile(id) => {
                let entry = self.history.entries().iter().find(|entry| entry.id == id);
                let reason = match entry {
                    None => "it is not in the history any more",
                    Some(entry) => {
                        let task =
                            Task::Recycle(id, entry.paths().into_iter().map(Into::into).collect());
                        if self.files.send(task).is_ok() {
                            return;
                        }
                        "Blinksave could not begin"
                    }
                };
                self.deleted(id, Deleted::Not(reason.into()));
            }
            HistoryCommand::Again(id) => self.again(id),
        }
    }

    pub(super) fn deleted(&mut self, id: u64, outcome: Deleted) {
        if !matches!(outcome, Deleted::Not(_)) {
            if let Some(entry) = self.history.remove(id) {
                self.removed_history.insert(id, entry);
            }
            self.outbox.history();
        }
        self.outbox.send(Update::FileDeleted { id, outcome });
    }

    /// Downloads an entry of the history once more, with the same choice and without a question.
    fn again(&mut self, id: u64) {
        let entry = self.history.entries().iter().find(|entry| entry.id == id);
        let Some(entry) = entry.cloned() else {
            return;
        };
        if !is_web_address(&entry.page) {
            return;
        }
        if let Some(id) = self.unsaved(&entry.page, entry.item) {
            self.outbox.note(Note::AlreadyThere(id));
            return;
        }
        let mut job = self.new_job(entry.page.clone());
        job.choice = entry.choice;
        job.item = entry.item;
        job.thumb = entry.thumbnail;
        if entry.item.is_some() {
            // Reading the page would give all its videos and not this one.
            job.media = Some(Media {
                title: entry.title,
                site: entry.site,
                page: entry.page,
                ..Media::default()
            });
            job.state = State::Waiting;
        } else {
            self.attempts.entry(job.id).or_default().start = true;
        }
        self.put_on_list(job);
    }
}

/// What a new link starts with: the last choice, or the usual one from the settings.
fn first_choice(settings: &Settings) -> Choice {
    settings.last.clone().unwrap_or_else(|| Choice {
        kind: settings.kind,
        height: settings.quality,
        container: usual_container(settings),
        subs: Vec::new(),
    })
}

fn usual_container(settings: &Settings) -> Container {
    match settings.kind {
        Kind::Video => settings.video_container,
        Kind::Audio => settings.audio_container,
    }
}
