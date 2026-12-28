//! The jobs on the list, and the file that keeps them.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::store::{Recovered, read_or_backup, write_atomic};
use crate::ytdlp::{Choice, Media, Problem, SignIn};

/// How long progress, or a queue that could not be written, may wait.
const SAVE_EVERY: Duration = Duration::from_secs(5);

/// More than the jobs that can be added between two writes.
const LOST_IDS: u64 = 1_000_000;

/// Never given to another job, also after a restart: the job's work folder has this name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct JobId(pub u64);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum State {
    /// The link is being looked up.
    Reading,
    /// It is known what the link holds; the user chooses.
    Ready,
    /// For its turn, or for the tools.
    Waiting,
    Starting,
    Running,
    Pausing,
    Paused,
    /// Recording what is on air.
    Live,
    Finishing(Step),
    /// No connection.
    Offline {
        again_at: SystemTime,
    },
    Saved(SavedFile),
    Failed(Problem),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    Joining,
    Converting,
    Subtitles,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedFile {
    pub path: PathBuf,
    pub bytes: u64,
    /// Chosen subtitles are missing, because the site refused them.
    #[serde(default)]
    pub without_subs: bool,
}

/// One link: a video, or the header of a playlist, whose videos are jobs with its id as `group`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub id: JobId,
    pub url: String,
    /// Which video of the page, as in `Entry::item`.
    #[serde(default)]
    pub item: Option<u32>,
    /// None until the link is read.
    #[serde(default)]
    pub media: Option<Media>,
    #[serde(default)]
    pub choice: Choice,
    #[serde(default)]
    pub sign_in: SignIn,
    #[serde(default)]
    pub group: Option<JobId>,
    pub state: State,
    /// The format the first run began with, so that its part files are used again.
    #[serde(default)]
    pub format_id: Option<String>,
    /// In bytes, like `total`.
    #[serde(default)]
    pub done: u64,
    #[serde(default)]
    pub total: Option<u64>,
    /// Bytes a second. It means nothing after a restart.
    #[serde(skip)]
    pub speed: Option<f64>,
    /// Where the file goes in the end.
    pub folder: PathBuf,
    /// A local file the engine has fetched.
    #[serde(default)]
    pub thumb: Option<PathBuf>,
}

impl Job {
    /// A link that has not been read yet.
    pub fn new(id: JobId, url: String, choice: Choice, folder: PathBuf) -> Job {
        Job {
            id,
            url,
            item: None,
            media: None,
            choice,
            sign_in: SignIn::None,
            group: None,
            state: State::Reading,
            format_id: None,
            done: 0,
            total: None,
            speed: None,
            folder,
            thumb: None,
        }
    }

    pub fn is_live(&self) -> bool {
        self.media.as_ref().is_some_and(|media| media.live)
    }
}

/// The list in its order. Each change is written at once, except for progress.
///
/// A change holds even if it cannot be written, such as on a full disk. `problem` tells it, and
/// `save_if_due` tries again.
pub struct Queue {
    path: PathBuf,
    jobs: Vec<Job>,
    /// Entries this version cannot read, perhaps from a newer one. They are written back as they
    /// are, so that a version that knows them finds them again.
    unread: Vec<Value>,
    next: u64,
    unsaved: bool,
    tried: Instant,
    problem: Option<io::Error>,
}

/// How the file was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opened {
    pub recovered: Recovered,
    /// Jobs that could not be read this time and were put aside.
    pub put_aside: usize,
}

impl Opened {
    pub fn is_fine(self) -> bool {
        self.recovered == Recovered::No && self.put_aside == 0
    }
}

#[derive(Deserialize)]
struct Stored {
    // Required, so that a file with other content counts as damaged and not as empty.
    jobs: Vec<Value>,
    #[serde(default)]
    unread: Vec<Value>,
    #[serde(default)]
    next: u64,
}

#[derive(Serialize)]
struct ToStore<'a> {
    jobs: &'a [Job],
    unread: &'a [Value],
    next: u64,
}

impl Queue {
    pub fn open(dir: &Path) -> (Queue, Opened) {
        let path = dir.join("queue.json");
        let (stored, recovered) = read_or_backup::<Stored>(&path);
        let stored = stored.unwrap_or(Stored {
            jobs: Vec::new(),
            unread: Vec::new(),
            next: 0,
        });

        let mut ids = HashSet::new();
        let mut jobs = Vec::new();
        let mut unread = Vec::new();
        let mut take = |values: Vec<Value>| {
            let before = unread.len();
            for value in values {
                match Job::deserialize(&value) {
                    Ok(job) if ids.insert(job.id) => jobs.push(after_restart(job)),
                    _ => unread.push(value),
                }
            }
            unread.len() - before
        };
        let put_aside = take(stored.jobs);
        // Those have been reported before.
        take(stored.unread);

        // Without its header a video would be on no list.
        for job in &mut jobs {
            job.group = job.group.filter(|header| ids.contains(header));
        }
        // An older file, or none, does not know the last numbers, and their work folders may still
        // be there. So the count starts from the time, and leaves a gap after a damaged file.
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(1, |time| time.as_secs());
        let above = ids.iter().map(|id| id.0.saturating_add(1)).max();
        let mut next = seconds.max(stored.next).max(above.unwrap_or(0));
        if recovered != Recovered::No {
            next = next.saturating_add(LOST_IDS);
        }

        let queue = Queue {
            path,
            jobs,
            unread,
            next,
            unsaved: false,
            tried: Instant::now(),
            problem: None,
        };
        let opened = Opened {
            recovered,
            put_aside,
        };
        (queue, opened)
    }

    pub fn jobs(&self) -> &[Job] {
        &self.jobs
    }

    pub fn get(&self, id: JobId) -> Option<&Job> {
        self.jobs.iter().find(|job| job.id == id)
    }

    pub fn order(&self) -> Vec<JobId> {
        self.jobs.iter().map(|job| job.id).collect()
    }

    pub fn new_id(&mut self) -> JobId {
        let id = JobId(self.next);
        self.next += 1;
        id
    }

    /// Adds jobs at the end, with ids from `new_id`.
    pub fn add(&mut self, jobs: impl IntoIterator<Item = Job>) {
        self.jobs.extend(jobs);
        self.save();
    }

    /// Gives the changed job, or None if it is not there.
    pub fn change(&mut self, id: JobId, change: impl FnOnce(&mut Job)) -> Option<&Job> {
        let at = self.jobs.iter().position(|job| job.id == id)?;
        change(&mut self.jobs[at]);
        self.save();
        self.jobs.get(at)
    }

    /// Goes through all jobs and writes once.
    pub fn change_all(&mut self, change: impl FnMut(&mut Job)) {
        self.jobs.iter_mut().for_each(change);
        self.save();
    }

    pub fn progress(&mut self, id: JobId, done: u64, total: Option<u64>, speed: Option<f64>) {
        if let Some(job) = self.jobs.iter_mut().find(|job| job.id == id) {
            job.done = done;
            job.total = total;
            job.speed = speed;
            self.unsaved = true;
            self.save_if_due();
        }
    }

    /// Moves a job to this place in the list, or to the end if the list is shorter.
    pub fn move_to(&mut self, id: JobId, place: usize) {
        if let Some(at) = self.jobs.iter().position(|job| job.id == id) {
            let job = self.jobs.remove(at);
            self.jobs.insert(place.min(self.jobs.len()), job);
            self.save();
        }
    }

    /// Takes jobs out and gives them with their places, for `put_back`.
    pub fn remove(&mut self, ids: &[JobId]) -> Vec<(usize, Job)> {
        let (gone, kept) = std::mem::take(&mut self.jobs)
            .into_iter()
            .enumerate()
            .partition::<Vec<_>, _>(|(_, job)| ids.contains(&job.id));
        self.jobs = kept.into_iter().map(|(_, job)| job).collect();
        if !gone.is_empty() {
            self.save();
        }
        gone
    }

    /// Takes out all saved jobs without a group and all wholly saved playlists, and gives them as
    /// `remove` does. A playlist with one unsaved video stays whole.
    pub fn clear_saved(&mut self) -> Vec<(usize, Job)> {
        let headers: HashSet<JobId> = self.jobs.iter().filter_map(|job| job.group).collect();
        let head = |job: &Job| job.group.unwrap_or(job.id);
        // Only the videos count, whatever state their header is in.
        let unsaved: HashSet<JobId> = (self.jobs.iter())
            .filter(|job| !headers.contains(&job.id) && !matches!(job.state, State::Saved(_)))
            .map(head)
            .collect();
        let gone: Vec<JobId> = (self.jobs.iter())
            .filter(|job| !unsaved.contains(&head(job)))
            .map(|job| job.id)
            .collect();
        self.remove(&gone)
    }

    pub fn put_back(&mut self, removed: Vec<(usize, Job)>) {
        for (place, job) in removed {
            self.jobs.insert(place.min(self.jobs.len()), job);
        }
        self.save();
    }

    /// To be called every few seconds: writes progress, or what could not be written before.
    pub fn save_if_due(&mut self) {
        if self.unsaved && self.tried.elapsed() >= SAVE_EVERY {
            self.save();
        }
    }

    /// Writes now, whatever has changed. For the end of the app.
    pub fn save(&mut self) {
        let stored = ToStore {
            jobs: &self.jobs,
            unread: &self.unread,
            next: self.next,
        };
        self.problem = serde_json::to_vec(&stored)
            .map_err(io::Error::from)
            .and_then(|bytes| write_atomic(&self.path, &bytes))
            .err();
        self.unsaved = self.problem.is_some();
        self.tried = Instant::now();
    }

    /// Why the last write failed.
    pub fn problem(&self) -> Option<&io::Error> {
        self.problem.as_ref()
    }
}

/// Nothing runs any more when the queue is read.
fn after_restart(mut job: Job) -> Job {
    job.state = match job.state {
        // A recording cannot go on. What is there is made into a file.
        State::Live => State::Finishing(Step::Joining),
        State::Finishing(_) if job.is_live() => State::Finishing(Step::Joining),
        State::Running
        | State::Starting
        | State::Pausing
        | State::Offline { .. }
        | State::Finishing(_) => State::Paused,
        // `Reading` stays: the link is read again. `Saved` stays until the user clears it.
        same => same,
    };
    job
}
