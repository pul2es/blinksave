//! The engine: one thread that owns the queue, the history and the settings, and starts a run for
//! each job in its turn. Everything else happens on other threads, which only send it messages.

mod commands;
mod ends;
mod groups;
mod outbox;
mod removal;
mod schedule;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use async_channel::{Receiver, Sender};

use crate::api::{Backend, Command, Deleted, FirefoxStatus, Note, Update};
use crate::app_update::{AppUpdateState, AppUpdater};
use crate::files::{self, Task};
use crate::firefox;
use crate::history::{History, HistoryEntry};
use crate::net::Net;
use crate::paths::Paths;
use crate::queue::{Job, JobId, Opened, Queue, State};
use crate::runner::{News, Stop, work_dir};
use crate::settings::SettingsFile;
use crate::store::{HELD, Patience, Recovered, clear_way};
use crate::thumbs::{Thumbs, is_picture};
use crate::tools::{CheckResult, Sources, Tool, ToolEvent, Tools};
use crate::ytdlp::quick::Reading;
use crate::ytdlp::{Problem, SignIn, ToolSet};
use outbox::Outbox;

pub use crate::files::Recycle;
pub use crate::runner::Limits;

/// Between two writes of the queue, so that many changes in a row become one.
const SAVE: Duration = Duration::from_millis(300);
/// Each takes about half a megabyte of memory.
const READINGS: usize = 20;
/// How often things without a time of their own are looked at.
const TICK: Duration = Duration::from_secs(1);
/// `Shutdown` has to answer within 2 s. After the first time the programs are ended by force.
const ANSWER: Duration = Duration::from_millis(700);
const LAST_ANSWER: Duration = Duration::from_millis(1400);
/// Until everything is written down.
const LONGEST_CLOSE: Duration = Duration::from_millis(1700);

pub struct Engine {
    inbox: mpsc::Sender<Msg>,
    updates: Receiver<Update>,
}

/// What an engine is made of. Tests give their own places and times.
pub struct Options {
    pub paths: Paths,
    pub sources: Sources,
    /// The folders to look for Firefox in, see `firefox::places`.
    pub firefox: Vec<PathBuf>,
    pub limits: Limits,
    /// Looks for new versions of the app. Without one `CheckApp` does nothing.
    pub updater: Option<Arc<AppUpdater>>,
    pub recycle: Recycle,
}

impl Engine {
    /// The window keeps the updater too, for the restart into a new version.
    ///
    /// With `go` it touches nothing before something arrives there, and nothing at all if the
    /// sender is dropped. Commands wait meanwhile.
    pub fn start(
        paths: Paths,
        sources: Sources,
        updater: Arc<AppUpdater>,
        go: Option<Receiver<()>>,
    ) -> Engine {
        let options = Options {
            paths,
            sources,
            firefox: firefox::places(),
            limits: Limits::default(),
            updater: Some(updater),
            recycle: Box::new(files::recycle),
        };
        Engine::when(go, options)
    }

    pub fn with(options: Options) -> Engine {
        Engine::when(None, options)
    }

    fn when(go: Option<Receiver<()>>, options: Options) -> Engine {
        let (inbox, messages) = mpsc::channel();
        let (window, updates) = async_channel::unbounded();
        let own = inbox.clone();
        let run = move || {
            if go.is_none_or(|go| go.recv_blocking().is_ok()) {
                Core::open(options, own, window).run(&messages);
            }
        };
        thread::Builder::new()
            .name("engine".into())
            .spawn(run)
            .expect("Windows gives the app its first threads");
        Engine { inbox, updates }
    }
}

impl Backend for Engine {
    /// After `Shutdown` commands are ignored; the answer channel of a second one is closed.
    fn send(&self, command: Command) {
        let _ = self.inbox.send(Msg::Command(command));
    }

    fn updates(&self) -> Receiver<Update> {
        self.updates.clone()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let (answer, _) = async_channel::bounded(1);
        self.send(Command::Shutdown(answer));
    }
}

enum Msg {
    Command(Command),
    News(JobId, News),
    Tools(ToolEvent),
    App(AppUpdateState),
    /// The tools were looked at because of these jobs, and they can go on or not.
    Looked {
        jobs: Vec<JobId>,
        newer: bool,
        /// What a check has answered, if there was one.
        check: Option<CheckResult>,
    },
    Thumb(JobId, PathBuf),
    /// Before the link is read.
    Title(JobId, String),
    /// What became of the file of this entry of the history.
    Deleted(u64, Deleted),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RunKind {
    Probe,
    Download,
    Finish,
}

struct Run {
    kind: RunKind,
    stop: Arc<Stop>,
    sign_in: SignIn,
    /// It holds the one place for YouTube with an account.
    gentle: bool,
    tools: ToolSet,
    /// `Job::done` when it began.
    done: u64,
    /// It asks for a whole post, and not only for a file of it.
    reads_post: bool,
    /// Set when it was told to stop.
    after: Option<After>,
}

/// What becomes of a job whose run was stopped.
#[derive(Clone, Copy, PartialEq, Eq)]
enum After {
    Pause,
    /// It was resumed before the pause was complete.
    Go,
    /// The state was set when the run was stopped.
    Keep,
}

/// What was tried for a job since the user touched it last.
#[derive(Default)]
struct Attempt {
    /// With the sign-in of Firefox, since the site asked for one.
    firefox: bool,
    /// Why it did not go without the sign-in.
    guest: Option<Problem>,
    /// For a playlist: the account did not help with one of its videos where the site had not asked
    /// for one. It is not tried for the others then.
    vain: bool,
    /// Again, since the cookies were out of date.
    stale: bool,
    /// Again, since the site had refused the file. It does so now and then, without a reason.
    refused: bool,
    /// After a look for a newer yt-dlp.
    looked: bool,
    /// Waits for that look.
    held: bool,
    /// Goes ahead of the limit of downloads at the same time.
    urgent: bool,
    offline: usize,
    stuck: u32,
    /// How many bytes were there when the server last sent too few, and how often it were as many.
    short: (u64, u32),
    /// When the name of its site was not known last.
    no_host: Option<Instant>,
    /// The whole playlist is wanted. This and the next stay through a retry.
    whole: bool,
    /// Starts as soon as the link is read.
    start: bool,
}

struct Core {
    inbox: mpsc::Sender<Msg>,
    outbox: Outbox,
    jobs_dir: PathBuf,
    /// See `runner::start`.
    deno_dir: PathBuf,
    firefox_places: Vec<PathBuf>,
    firefox: FirefoxStatus,
    limits: Limits,
    settings: SettingsFile,
    queue: Queue,
    history: History,
    tools: Arc<Tools>,
    updater: Option<Arc<AppUpdater>>,
    thumbs: Option<Thumbs>,
    net: Arc<Net>,
    /// See `Sources`.
    youtube: String,
    pictures: String,
    files: mpsc::Sender<Task>,
    runs: HashMap<JobId, Run>,
    attempts: HashMap<JobId, Attempt>,
    /// Large, so only the last few are kept.
    readings: HashMap<JobId, Arc<Reading>>,
    /// Jobs that can still be put back, by the id they were removed with.
    removed: HashMap<JobId, Vec<(usize, Job)>>,
    /// Removed for good, but a run has not ended yet.
    forgotten: HashSet<JobId>,
    removed_history: HashMap<u64, HistoryEntry>,
    changed_groups: HashSet<JobId>,
    /// A state has changed, not only progress.
    unsaved: bool,
    saved_at: Option<Instant>,
    ticked: Instant,
    /// There was no lease to get.
    no_tools: Option<Instant>,
    /// No look for a newer yt-dlp because of a job before this.
    look_again: Option<Instant>,
    /// Such a look is under way, and these jobs have failed since it began.
    joined: Option<Vec<JobId>>,
    /// When a site that watches the account was asked for a post last.
    post_asked: Option<Instant>,
    /// When something came through the connection last.
    got_through: Option<Instant>,
    /// Saved, but their work folders stay until the queue on the disk says so too. Until then only
    /// the folder knows that the file is in its place.
    placed: Vec<JobId>,
    /// Their temporary files could not be deleted yet. A copy of all cookies can be among them.
    temps: HashSet<JobId>,
    /// Since when a state file cannot be written, and whether the user knows.
    unwritten: Option<(Instant, bool)>,
    /// `CheckTools` or `RepairTools` is at work.
    tools_busy: Arc<std::sync::atomic::AtomicBool>,
    /// Saved since the last `Note::AllDone`.
    saved: usize,
    closing: bool,
}

impl Core {
    fn open(options: Options, inbox: mpsc::Sender<Msg>, window: Sender<Update>) -> Core {
        let Options {
            paths,
            sources,
            firefox: firefox_places,
            limits,
            updater,
            recycle,
        } = options;
        let tools_dir = paths.tools();
        for name in ["jobs", "deno", "thumbs", "updates"] {
            clear_way(&paths.local.join(name));
        }
        clear_way(&tools_dir);
        for tool in Tool::ALL {
            clear_way(&tools_dir.join(tool.folder()));
        }

        // The window waits for all of it.
        let patience = Patience::new(HELD);
        let (settings, _) = SettingsFile::open_quickly(&paths.roaming, patience.left());
        let is_there = |name: &str| paths.roaming.join(name).exists();
        let had_queue = is_there("queue.json") || is_there("queue.json.bak");
        let (queue, opened) = Queue::open_quickly(&paths.roaming, patience.left());
        let history = History::open_quickly(&paths.roaming, patience.left());

        let net = Arc::new(Net::new());
        let (events, tool_events) = async_channel::unbounded();
        let (youtube, pictures) = (sources.youtube.clone(), sources.pictures.clone());
        let tools = Tools::open_quickly(tools_dir, net.clone(), sources, events, patience.left());
        let to = inbox.clone();
        let pass_on = move || {
            while let Ok(event) = tool_events.recv_blocking() {
                if to.send(Msg::Tools(event)).is_err() {
                    return;
                }
            }
        };
        // Without it the window does not see the tools arrive, but `ASK_AGAIN` still finds them.
        let _ = thread::Builder::new()
            .name("tool-events".into())
            .spawn(pass_on);

        let to = inbox.clone();
        let found = move |id, path| drop(to.send(Msg::Thumb(id, path)));
        let thumbs = Thumbs::open(paths.local.join("thumbs"), net.clone(), found).ok();
        let to = inbox.clone();
        let files = files::start(recycle, move |id, outcome| {
            drop(to.send(Msg::Deleted(id, outcome)))
        });
        // A sender without a receiver: nothing is deleted then.
        let files = files.unwrap_or_else(|_| mpsc::channel().0);

        let mut core = Core {
            inbox,
            outbox: Outbox::new(window),
            jobs_dir: paths.local.join("jobs"),
            deno_dir: paths.local.join("deno"),
            firefox: firefox::find_in(&firefox_places),
            firefox_places,
            limits,
            settings,
            queue,
            history,
            tools,
            updater,
            thumbs,
            net,
            youtube,
            pictures,
            files,
            runs: HashMap::new(),
            attempts: HashMap::new(),
            readings: HashMap::new(),
            removed: HashMap::new(),
            forgotten: HashSet::new(),
            removed_history: HashMap::new(),
            changed_groups: HashSet::new(),
            unsaved: false,
            saved_at: None,
            ticked: Instant::now(),
            no_tools: None,
            look_again: None,
            joined: None,
            post_asked: None,
            got_through: None,
            placed: Vec::new(),
            temps: HashSet::new(),
            unwritten: None,
            tools_busy: Arc::default(),
            saved: 0,
            closing: false,
        };
        core.begin(opened, had_queue);
        core
    }

    fn begin(&mut self, opened: Opened, had_queue: bool) {
        let settings = self.settings.get().clone();
        self.tools.set_channel(settings.channel);
        self.tools.set_automatic(settings.tool_updates);
        // If the thread cannot start, `CheckTools` still works.
        let _ = self.tools.keep_current();
        if let Some(updater) = &self.updater {
            let inbox = self.inbox.clone();
            let tell = move |state| drop(inbox.send(Msg::App(state)));
            // Without its thread the app stays as it is, and everything else works.
            let _ = updater.keep_current(settings.app_updates, tell);
        }

        let is_queue_lost = self.sweep(opened, had_queue);
        self.show_queue();
        self.fetch_missing_pictures();
        self.outbox.send(Update::Settings(settings));
        self.outbox.send(Update::Tools(self.tools.status()));
        self.outbox.send(Update::Firefox(self.firefox.clone()));
        self.outbox.history();
        let damaged = matches!(opened.recovered, Recovered::FromBackup | Recovered::Lost);
        if damaged || is_queue_lost || opened.put_aside > 0 || self.history.was_emptied() {
            self.outbox.note(Note::QueueRecovered);
        }
    }

    /// Deletes the temporary files of programs that ended together with the app. Also deletes the
    /// work folders of jobs that are gone or saved, but only if the whole list is known. Returns
    /// whether there are work folders but no list at all, so that somebody has deleted it.
    fn sweep(&mut self, opened: Opened, had_queue: bool) -> bool {
        let folders = fs::read_dir(&self.jobs_dir).into_iter().flatten().flatten();
        let id = |folder: fs::DirEntry| folder.file_name().to_str()?.parse().ok().map(JobId);
        let ids: Vec<JobId> = folders.filter_map(id).collect();
        self.temps.extend(&ids);
        self.drop_temps();
        let is_lost = !had_queue && !ids.is_empty();
        if is_lost || !opened.is_fine() || self.queue.has_unread() {
            // What lies in them belongs to other videos.
            self.queue.keep_clear_of(&ids);
            return is_lost;
        }
        for id in ids {
            let is_over = |id: &JobId| {
                let job = self.queue.get(*id);
                job.is_none_or(|job| matches!(job.state, State::Saved(_)))
            };
            if is_over(&id) {
                self.discard(id);
            }
        }
        false
    }

    /// Asks again for pictures that did not come the last time, if their address is known.
    fn fetch_missing_pictures(&mut self) {
        let is_missing = |job: &&Job| job.thumb.as_deref().is_none_or(|path| !is_picture(path));
        let jobs = self.queue.jobs().iter().filter(is_missing);
        for job in jobs.cloned().collect::<Vec<_>>() {
            if job.thumb.is_some() {
                self.change(job.id, |job| job.thumb = None);
            }
            self.fetch_picture(&job);
        }
    }

    /// Sends the whole list, at the start and when it was read again.
    fn show_queue(&mut self) {
        let unread_links: Vec<JobId> = (self.queue.jobs().iter())
            .filter(|job| job.state == State::Paused && job.media.is_none())
            .map(|job| job.id)
            .collect();
        for id in unread_links {
            // It was reading when the connection was lost, so there is nothing to pause.
            self.change(id, |job| job.state = State::Reading);
        }
        self.changed_groups = groups::headers(&self.queue);
        self.outbox.all_jobs(&self.queue);
    }

    fn run(mut self, messages: &mpsc::Receiver<Msg>) {
        loop {
            self.settle();
            let mut next = messages.recv_timeout(self.idle()).ok();
            // All that is there is taken before anything is written or sent.
            while let Some(message) = next {
                if let Msg::Command(Command::Shutdown(answer)) = message {
                    self.close(messages);
                    // Fails only when nobody waits for it.
                    let _ = answer.try_send(());
                    return;
                }
                self.take(message);
                next = messages.try_recv().ok();
            }
        }
    }

    fn take(&mut self, message: Msg) {
        match message {
            Msg::Command(command) => self.command(command),
            Msg::News(id, news) => self.news(id, news),
            Msg::Tools(ToolEvent::Status(status)) => self.outbox.send(Update::Tools(status)),
            Msg::App(state) => self.outbox.send(Update::App(state)),
            Msg::Tools(ToolEvent::NewSet) => self.no_tools = None,
            Msg::Looked { jobs, newer, check } => self.looked(jobs, newer, check),
            Msg::Thumb(id, path) => self.change(id, |job| job.thumb = Some(path)),
            Msg::Title(id, title) => self.change(id, |job| job.early_title = Some(title)),
            Msg::Deleted(id, outcome) => self.deleted(id, outcome),
        }
    }

    /// Everything that follows from the messages.
    fn settle(&mut self) {
        self.wake_offline();
        self.schedule();
        self.show_headers();
        self.tell_all_done();
        if self.ticked.elapsed() >= TICK {
            self.ticked = Instant::now();
            self.tick();
        }
        // Before the queue is written, since a slow disk can take its time.
        self.outbox.flush(&self.queue, &self.history);
        if self.unsaved && self.saved_at.is_none_or(|at| at.elapsed() >= SAVE) {
            self.unsaved = false;
            self.queue.save_edits();
            self.saved_at = Some(Instant::now());
        }
        self.discard_placed();
        self.outbox.flush(&self.queue, &self.history);
    }

    fn drop_temps(&mut self) {
        let mut temps = std::mem::take(&mut self.temps);
        temps.retain(|id| {
            // A run deletes what is there before it begins, and what it made at its end.
            !self.runs.contains_key(id) && work_dir::drop_temp(&self.work_dir(*id)).is_err()
        });
        self.temps = temps;
    }

    fn drop_old_readings(&mut self) {
        (self.readings).retain(|id, reading| reading.is_fresh() && self.queue.get(*id).is_some());
        while self.readings.len() > READINGS {
            let oldest = self
                .readings
                .iter()
                .max_by_key(|(_, reading)| reading.age());
            let Some(id) = oldest.map(|(id, _)| *id) else {
                return;
            };
            self.readings.remove(&id);
        }
    }

    fn discard_placed(&mut self) {
        if !self.unsaved && self.queue.is_written() {
            for id in std::mem::take(&mut self.placed) {
                self.discard(id);
            }
        }
    }

    /// Tells once if a state file cannot be written for long.
    fn watch_writing(&mut self) {
        let problems = [
            self.queue.problem(),
            self.history.problem(),
            self.settings.problem(),
        ];
        if problems.iter().all(Option::is_none) {
            self.unwritten = None;
            return;
        }
        let (since, told) = self.unwritten.get_or_insert((Instant::now(), false));
        if !*told && since.elapsed() >= self.limits.unwritten {
            *told = true;
            self.outbox.note(Note::NotWritten);
        }
    }

    /// Writes progress and what could not be written, and reads files that were held.
    fn tick(&mut self) {
        self.drop_temps();
        self.drop_old_readings();
        self.queue.save_if_due();
        self.history.save_if_due();
        self.settings.save_if_due();
        if self.queue.reread() {
            self.show_queue();
        }
        if self.history.reread() {
            self.outbox.history();
        }
        if self.settings.reread() {
            let settings = self.apply_settings();
            self.outbox.send(Update::SettingsRead(settings));
        }
        self.watch_writing();
    }

    /// How long nothing has to be done, if no message comes.
    fn idle(&self) -> Duration {
        let mut pause = TICK.saturating_sub(self.ticked.elapsed());
        if self.unsaved {
            let since = self.saved_at.map_or(SAVE, |at| at.elapsed());
            pause = pause.min(SAVE.saturating_sub(since));
        }
        let now = SystemTime::now();
        for job in self.queue.jobs() {
            if let State::Offline { again_at } = job.state {
                pause = pause.min(again_at.duration_since(now).unwrap_or_default());
            }
        }
        pause.min(self.outbox.next().unwrap_or(pause))
    }

    fn show_headers(&mut self) {
        let changed = std::mem::take(&mut self.changed_groups);
        if !changed.is_empty() {
            for (id, new_state) in groups::refresh(&mut self.queue, &changed) {
                if new_state {
                    self.outbox.job(id);
                } else {
                    self.outbox.progress(id);
                }
            }
        }
    }

    fn tell_all_done(&mut self) {
        if self.saved == 0 || self.closing {
            return;
        }
        let headers = groups::headers(&self.queue);
        let mut jobs = self.queue.jobs().iter();
        let goes_on = jobs.any(|job| is_under_way(&job.state) && !headers.contains(&job.id));
        if !goes_on {
            self.outbox.note(Note::AllDone(self.saved));
            self.saved = 0;
        }
    }

    /// Stops everything, writes it down and returns within about 1.5 s.
    fn close(&mut self, messages: &mpsc::Receiver<Msg>) {
        let started = Instant::now();
        self.closing = true;
        self.tools.close();
        if let Some(updater) = &self.updater {
            updater.close();
        }
        if let Some(thumbs) = &self.thumbs {
            thumbs.close();
        }
        self.stop_all();
        let mut forced = false;
        while !self.runs.is_empty() && started.elapsed() < LAST_ANSWER {
            if !forced && started.elapsed() >= ANSWER {
                forced = true;
                self.runs.values().for_each(|run| run.stop.force());
            }
            if let Ok(Msg::News(id, news)) = messages.recv_timeout(Duration::from_millis(50)) {
                self.news(id, news);
            }
        }
        // Those whose run has not answered in time.
        for id in self.queue.order() {
            if self
                .queue
                .get(id)
                .is_some_and(|job| job.state == State::Pausing)
            {
                self.change(id, |job| job.state = State::Paused);
            }
        }
        self.show_headers();
        // Files that another program holds may not keep the window waiting.
        let patience = Patience::new(LONGEST_CLOSE.saturating_sub(started.elapsed()));
        self.queue.save_within(patience.left());
        self.unsaved = false;
        // What is not deleted before the app ends is found at the next start.
        self.discard_placed();
        self.history.save_within(patience.left());
        self.settings.save_within(patience.left());
        self.outbox.flush(&self.queue, &self.history);
    }

    /// Changes a job on the list or one that was removed and can come back.
    fn change(&mut self, id: JobId, change: impl FnOnce(&mut Job)) {
        if self.queue.get(id).is_some() {
            self.queue.edit(id, |job| {
                change(job);
                job.settle();
            });
            self.touch(id);
        } else if let Some(job) = self.removed_job(id) {
            change(job);
            job.settle();
        }
    }

    /// Marks a job on the list as changed.
    fn touch(&mut self, id: JobId) {
        self.unsaved = true;
        self.outbox.job(id);
        self.changed_groups
            .extend(self.queue.get(id).and_then(|job| job.group));
    }

    fn job(&self, id: JobId) -> Option<&Job> {
        let mut removed = self.removed.values().flatten().map(|(_, job)| job);
        self.queue
            .get(id)
            .or_else(|| removed.find(|job| job.id == id))
    }

    fn removed_job(&mut self, id: JobId) -> Option<&mut Job> {
        let mut removed = self.removed.values_mut().flatten().map(|(_, job)| job);
        removed.find(|job| job.id == id)
    }
}

/// Something is being done for it, or will be without the user.
fn is_under_way(state: &State) -> bool {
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
