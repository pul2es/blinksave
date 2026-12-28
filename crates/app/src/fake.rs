//! A made-up engine, to see and try the window without the net. It is chosen
//! with `BLINKSAVE_SCENE` and is not in a release build.

mod files;
mod pictures;
mod scenes;

use std::{
    sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    thread,
    time::{Duration, SystemTime},
};

use async_channel::{Receiver as Updates, Sender as Tell};
use blinksave_engine::{
    api::{Backend, Command, FirefoxStatus, HistoryCommand, Note, Update},
    app_update::AppUpdateState,
    history::HistoryEntry,
    paths::Paths,
    queue::{Job, JobId, SavedFile, State, Step},
    settings::Settings,
    tools::{Busy, ToolStatus},
};

pub use scenes::SCENES;

/// Nothing changes more often than this.
const TICK: Duration = Duration::from_millis(100);

pub struct FakeBackend {
    commands: Sender<Command>,
    updates: Updates<Update>,
}

impl FakeBackend {
    /// An unknown scene is the one named "downloads".
    pub fn new(scene: &str, settings: Settings) -> Self {
        let (commands, heard) = channel();
        let (tell, updates) = async_channel::unbounded();
        let scene = scene.to_owned();
        thread::Builder::new()
            .name("fake engine".into())
            .spawn(move || {
                let pictures = pictures::draw(&Paths::from_env().local.join("thumbnails"));
                let mut world = World::new(tell, settings);
                scenes::set_up(&mut world, &scene, &pictures);
                world.run(&heard);
            })
            .expect("a thread for the fake engine");
        Self { commands, updates }
    }
}

impl Backend for FakeBackend {
    fn send(&self, command: Command) {
        // Without a window nobody listens any more.
        let _ = self.commands.send(command);
    }

    fn updates(&self) -> Updates<Update> {
        self.updates.clone()
    }
}

struct Row {
    job: Job,
    /// It stays as the scene has it until a command touches it.
    held: bool,
    /// Removed, but `Undo` may bring it back.
    hidden: bool,
    /// How many ticks its state has lasted.
    ticks: u32,
}

struct World {
    tell: Tell<Update>,
    rows: Vec<Row>,
    history: Vec<HistoryEntry>,
    /// Removed, but `Undo` may bring them back.
    dropped: Vec<HistoryEntry>,
    tools: Vec<ToolStatus>,
    /// They stay as the scene has them.
    tools_held: bool,
    firefox: FirefoxStatus,
    settings: Settings,
    next: u64,
}

impl World {
    fn new(tell: Tell<Update>, settings: Settings) -> Self {
        Self {
            tell,
            rows: Vec::new(),
            history: Vec::new(),
            dropped: Vec::new(),
            tools: scenes::tools_ready(),
            tools_held: false,
            firefox: scenes::firefox(1),
            settings,
            next: 1,
        }
    }

    fn tell(&self, update: Update) {
        let _ = self.tell.try_send(update);
    }

    fn new_id(&mut self) -> JobId {
        self.next += 1;
        JobId(self.next)
    }

    fn put(&mut self, job: Job, held: bool) {
        self.rows.push(Row {
            job,
            held,
            hidden: false,
            ticks: 0,
        });
    }

    fn run(&mut self, commands: &Receiver<Command>) {
        self.tell(Update::Tools(self.tools.clone()));
        self.tell(Update::Firefox(self.firefox.clone()));
        self.tell(Update::History(self.history.clone()));
        if let Some(state) = scenes::app_update() {
            self.tell(Update::App(state));
        }
        for row in &self.rows {
            self.tell(Update::Job(row.job.clone()));
        }
        self.tell_order();
        loop {
            // At rest it only waits, so that the window can rest too.
            let command = if self.moves() {
                commands.recv_timeout(TICK)
            } else {
                commands.recv().map_err(RecvTimeoutError::from)
            };
            match command {
                Ok(Command::Shutdown(done)) => {
                    let _ = done.try_send(());
                    return;
                }
                Ok(command) => self.obey(command),
                Err(RecvTimeoutError::Timeout) => self.tick(),
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    // ---- What moves by itself ----

    fn moves(&self) -> bool {
        self.tools_arrive()
            || self
                .rows
                .iter()
                .any(|row| !row.held && !row.hidden && goes_on(&row.job.state))
    }

    fn tools_arrive(&self) -> bool {
        !self.tools_held && self.tools.iter().any(|tool| tool.busy.is_some())
    }

    fn tick(&mut self) {
        if self.tools_arrive() {
            self.tick_tools();
        }
        let ready = self.tools.iter().all(|tool| tool.version.is_some());
        let busy = |row: &&Row| !is_header(&row.job, &self.rows) && at_work(&row.job.state);
        let mut free =
            (self.settings.at_once as usize).saturating_sub(self.rows.iter().filter(busy).count());
        for ix in 0..self.rows.len() {
            let row = &self.rows[ix];
            if row.held || row.hidden || is_header(&row.job, &self.rows) {
                continue;
            }
            if row.job.state == State::Waiting {
                if ready && free > 0 {
                    free -= 1;
                    self.turn(ix, State::Starting);
                }
                continue;
            }
            self.tick_row(ix);
        }
        self.sum_up();
    }

    fn tick_row(&mut self, ix: usize) {
        let row = &mut self.rows[ix];
        row.ticks += 1;
        let (ticks, job) = (row.ticks, &mut row.job);
        let next = match &job.state {
            State::Reading if ticks > 12 => {
                let (media, thumb) = scenes::read_link(&job.url, job.id.0 as usize);
                job.total = media.heights.first().and_then(|(_, size)| *size);
                (job.media, job.thumb) = (Some(media), thumb);
                match self.settings.start_at_once {
                    true => State::Waiting,
                    false => State::Ready,
                }
            }
            State::Starting if ticks > 8 => match job.is_live() {
                true => State::Live,
                false => State::Running,
            },
            State::Running | State::Live => {
                // It wavers a little, as a real one does.
                let speed = 8.4e6 * (1. + 0.12 * (ticks as f64 / 7.).sin());
                job.speed = Some(speed);
                job.done += (speed * TICK.as_secs_f64()) as u64;
                let full = job.total.filter(|total| job.done >= *total);
                if let (Some(total), State::Running) = (full, &job.state) {
                    job.done = total;
                    State::Finishing(Step::Joining)
                } else {
                    let job = job.clone();
                    return self.tell(Update::Job(job));
                }
            }
            State::Pausing if ticks > 5 => State::Paused,
            State::Finishing(Step::Joining) if ticks > 12 => match job.choice.subs.is_empty() {
                true => State::Saved(saved(job)),
                false => State::Finishing(Step::Subtitles),
            },
            State::Finishing(_) if ticks > 12 => State::Saved(saved(job)),
            State::Offline { again_at } if SystemTime::now() >= *again_at => State::Running,
            _ => return,
        };
        self.turn(ix, next);
    }

    fn turn(&mut self, ix: usize, state: State) {
        let row = &mut self.rows[ix];
        row.ticks = 0;
        row.held = false;
        row.job.speed = None;
        row.job.state = state;
        let job = row.job.clone();
        if let State::Saved(file) = &job.state {
            let media = job.media.clone().unwrap_or_default();
            let id = self.new_id().0;
            self.history.push(HistoryEntry {
                id,
                page: job.url.clone(),
                item: job.item,
                title: media.title,
                site: media.site,
                choice: job.choice.clone(),
                file: file.clone(),
                when: SystemTime::now(),
                thumbnail: job.thumb.clone(),
            });
            self.tell(Update::History(self.history.clone()));
        }
        self.tell(Update::Job(job));
    }

    /// The header of a playlist shows what its videos do together.
    fn sum_up(&mut self) {
        for ix in 0..self.rows.len() {
            let header = &self.rows[ix];
            if header.held || header.hidden || !goes_on(&header.job.state) {
                continue;
            }
            let id = header.job.id;
            let videos: Vec<_> = self
                .rows
                .iter()
                .filter(|row| row.job.group == Some(id))
                .collect();
            if videos.is_empty() {
                continue;
            }
            let done = videos.iter().map(|row| row.job.done).sum();
            let speed: f64 = videos.iter().filter_map(|row| row.job.speed).sum();
            let ended = |row: &&Row| matches!(row.job.state, State::Saved(_) | State::Failed(_));
            let over = videos.iter().all(ended);
            let header = &mut self.rows[ix];
            if over {
                let file = saved(&header.job);
                header.job.done = done;
                // Its videos are in the history already.
                header.job.state = State::Saved(file);
                header.job.speed = None;
            } else if header.job.done == done {
                continue;
            } else {
                header.job.done = done;
                header.job.speed = (speed > 0.).then_some(speed);
            }
            let job = header.job.clone();
            self.tell(Update::Job(job));
        }
    }

    fn tick_tools(&mut self) {
        for tool in &mut self.tools {
            match &mut tool.busy {
                Some(Busy::Fetching { done, total }) => {
                    *done += 600_000;
                    if total.is_some_and(|total| *done >= total) {
                        tool.busy = Some(Busy::Installing);
                    }
                }
                Some(Busy::Installing) => {
                    tool.busy = None;
                    tool.version = Some(scenes::version(tool.tool).into());
                    tool.checked = Some(SystemTime::now());
                }
                None => {}
            }
        }
        self.tell(Update::Tools(self.tools.clone()));
    }

    // ---- What the window wants ----

    fn obey(&mut self, command: Command) {
        match command {
            Command::Add(links) => links.into_iter().for_each(|link| self.add(link)),
            Command::TakeWholePlaylist(id) => self.take_playlist(id),
            Command::Choose(id, choice) => {
                let sizes = |job: &Job| {
                    let heights = &job.media.as_ref()?.heights;
                    let wanted = job.choice.height;
                    let same = |(height, _): &&(u32, _)| wanted.is_none_or(|h| *height <= h);
                    heights.iter().find(same)?.1
                };
                self.change(id, |job| {
                    job.choice = choice;
                    job.total = sizes(job).or(job.total);
                });
            }
            Command::Pick(id, picked) => {
                let gone = |row: &Row| row.job.group == Some(id) && !picked.contains(&row.job.id);
                self.drop_rows(gone);
                self.each_with(id, |_| Some(State::Waiting));
            }
            Command::Start(id) | Command::Retry(id) | Command::TryNightly(id) => {
                self.each_with(id, |state| match state {
                    State::Saved(_) => None,
                    _ => Some(State::Waiting),
                });
            }
            Command::Pause(id) => self.each_with(id, pause),
            Command::PauseAll => {
                let ids: Vec<_> = self.rows.iter().map(|row| row.job.id).collect();
                ids.into_iter().for_each(|id| self.each_with(id, pause));
            }
            Command::StopAndKeep(id) => {
                self.each_with(id, |_| Some(State::Finishing(Step::Joining)));
            }
            Command::Resume(id) => self.each_with(id, |state| match state {
                State::Paused | State::Pausing | State::Offline { .. } => Some(State::Waiting),
                _ => None,
            }),
            Command::Remove(id) => self.hide(id, true),
            Command::UndoRemove(id) => self.hide(id, false),
            Command::Forget(id) => {
                self.drop_rows(|row| row.job.id == id || row.job.group == Some(id));
            }
            Command::ClearSaved => {
                let saved =
                    |row: &Row| row.job.group.is_none() && matches!(row.job.state, State::Saved(_));
                let headers = self.rows.iter().filter(|row| saved(row));
                let gone: Vec<_> = headers.map(|row| row.job.id).collect();
                self.drop_rows(|row| {
                    gone.contains(&row.job.id)
                        || row.job.group.is_some_and(|group| gone.contains(&group))
                });
            }
            Command::Move(id, place) => {
                if let Some(from) = self.rows.iter().position(|row| row.job.id == id) {
                    let row = self.rows.remove(from);
                    self.rows.insert(place.min(self.rows.len()), row);
                    self.tell_order();
                }
            }
            Command::Set(settings) => self.settings = settings,
            Command::CheckTools => {
                for tool in &mut self.tools {
                    tool.checked = Some(SystemTime::now());
                }
                self.tell(Update::Tools(self.tools.clone()));
            }
            Command::RepairTools => {
                self.tools = scenes::tools_arriving(0);
                self.tools_held = false;
                self.tell(Update::Tools(self.tools.clone()));
            }
            Command::CheckApp => self.tell(Update::App(AppUpdateState::Same)),
            Command::Shutdown(_) => {}
            Command::History(command) => self.obey_history(command),
        }
    }

    fn add(&mut self, link: String) {
        if !link.starts_with("http://") && !link.starts_with("https://") {
            return self.tell(Update::Note(Note::NotALink));
        }
        let same = |row: &&Row| !row.hidden && row.job.url == link;
        if let Some(row) = self.rows.iter().find(same) {
            return self.tell(Update::Note(Note::AlreadyThere(row.job.id)));
        }
        let id = self.new_id();
        let choice = scenes::usual_choice(&self.settings);
        let job = Job::new(id, link, choice, self.settings.folder.clone());
        self.tell(Update::Job(job.clone()));
        self.rows.insert(
            0,
            Row {
                job,
                held: false,
                hidden: false,
                ticks: 0,
            },
        );
        self.tell_order();
    }

    fn take_playlist(&mut self, id: JobId) {
        let Some(at) = self.rows.iter().position(|row| row.job.id == id) else {
            return;
        };
        let videos = scenes::videos(self, &self.rows[at].job.clone(), 12);
        let entries = videos.iter().map(scenes::entry_of).collect();
        self.change(id, |job| {
            job.total = Some(videos.iter().filter_map(|video| video.total).sum());
            if let Some(media) = &mut job.media {
                media.entries = entries;
                media.in_playlist = false;
            }
        });
        for (n, job) in videos.into_iter().enumerate() {
            self.tell(Update::Job(job.clone()));
            let row = Row {
                job,
                held: false,
                hidden: false,
                ticks: 0,
            };
            self.rows.insert(at + 1 + n, row);
        }
        self.tell_order();
    }

    fn change(&mut self, id: JobId, change: impl FnOnce(&mut Job)) {
        if let Some(row) = self.rows.iter_mut().find(|row| row.job.id == id) {
            change(&mut row.job);
            let job = row.job.clone();
            self.tell(Update::Job(job));
        }
    }

    /// Gives a job and, if it is a playlist, its videos another state.
    fn each_with(&mut self, id: JobId, next: impl Fn(&State) -> Option<State>) {
        for ix in 0..self.rows.len() {
            let row = &self.rows[ix];
            if row.job.id != id && row.job.group != Some(id) {
                continue;
            }
            // A header does not wait in line itself.
            let state = match next(&row.job.state) {
                Some(State::Waiting) if is_header(&row.job, &self.rows) => Some(State::Running),
                Some(State::Pausing) if is_header(&row.job, &self.rows) => Some(State::Paused),
                state => state,
            };
            if let Some(state) = state {
                self.turn(ix, state);
            }
        }
    }

    fn hide(&mut self, id: JobId, hidden: bool) {
        for row in &mut self.rows {
            if row.job.id == id || row.job.group == Some(id) {
                row.hidden = hidden;
                let update = match hidden {
                    true => Update::Gone(row.job.id),
                    false => Update::Job(row.job.clone()),
                };
                let _ = self.tell.try_send(update);
            }
        }
        self.tell_order();
    }

    fn drop_rows(&mut self, gone: impl Fn(&Row) -> bool) {
        let (out, kept) = std::mem::take(&mut self.rows).into_iter().partition(gone);
        self.rows = kept;
        let out: Vec<Row> = out;
        for row in out.iter().filter(|row| !row.hidden) {
            self.tell(Update::Gone(row.job.id));
        }
        self.tell_order();
    }

    fn tell_order(&self) {
        let seen = self.rows.iter().filter(|row| !row.hidden);
        self.tell(Update::Order(seen.map(|row| row.job.id).collect()));
    }

    fn obey_history(&mut self, command: HistoryCommand) {
        match command {
            HistoryCommand::Remove(id) => {
                let all = std::mem::take(&mut self.history).into_iter();
                let (gone, kept): (Vec<_>, _) = all.partition(|entry| entry.id == id);
                self.history = kept;
                self.dropped.extend(gone);
            }
            HistoryCommand::UndoRemove(id) => {
                if let Some(ix) = self.dropped.iter().position(|entry| entry.id == id) {
                    self.history.push(self.dropped.remove(ix));
                    self.history.sort_by_key(|entry| entry.when);
                }
            }
            // As with the engine, the entry stays, and the answer comes later.
            HistoryCommand::DeleteFile(id) => {
                if let Some(entry) = self.history.iter().find(|entry| entry.id == id) {
                    files::delete(id, entry.file.path.clone(), self.tell.clone());
                }
                return;
            }
            HistoryCommand::Again(id) => {
                let entry = self.history.iter().find(|entry| entry.id == id);
                if let Some(page) = entry.map(|entry| entry.page.clone()) {
                    self.add(page);
                }
            }
        }
        self.tell(Update::History(self.history.clone()));
    }
}

fn pause(state: &State) -> Option<State> {
    match state {
        State::Running => Some(State::Pausing),
        State::Starting | State::Waiting | State::Offline { .. } => Some(State::Paused),
        _ => None,
    }
}

/// Takes a place among the downloads at the same time.
fn at_work(state: &State) -> bool {
    matches!(
        state,
        State::Starting | State::Running | State::Pausing | State::Live | State::Finishing(_)
    )
}

fn goes_on(state: &State) -> bool {
    at_work(state)
        || matches!(
            state,
            State::Reading | State::Waiting | State::Offline { .. }
        )
}

fn is_header(job: &Job, rows: &[Row]) -> bool {
    rows.iter().any(|row| row.job.group == Some(job.id))
}

fn saved(job: &Job) -> SavedFile {
    let title = job.media.as_ref().map_or("Video", |media| &media.title);
    SavedFile {
        path: job.folder.join(format!("{title}.mp4")),
        bytes: job.done,
        without_subs: false,
    }
}
