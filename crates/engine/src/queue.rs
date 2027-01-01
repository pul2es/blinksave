//! The jobs on the list, and the file that keeps them.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::store::{
    Recovered, Saving, Waits, held_by_another, move_unreadable, read_within, write_within,
};
use crate::ytdlp::{Choice, Media, Problem, SignIn};

/// More than the jobs that can be added between two writes.
const LOST_IDS: u64 = 1_000_000;
/// The same when no file is there to count from.
const LOST_ALL_IDS: u64 = 1_000_000_000;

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
    /// Making a file that programs for cutting video open. Written as `Joining`, since version 0.1.0
    /// could not read a queue with another word in it. After a start both mean the same.
    #[serde(rename(serialize = "Joining"))]
    Preparing,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedFile {
    pub path: PathBuf,
    pub bytes: u64,
    /// Chosen subtitles are missing, because the site refused them.
    #[serde(default)]
    pub without_subs: bool,
    /// Of the picture in it, by the usual name: 1080 also for a wide film of 1920x804. None: it is
    /// sound only, or not known.
    #[serde(default)]
    pub height: Option<u32>,
    /// It should have been made ready for editing, but it is as it was downloaded.
    #[serde(default)]
    pub unprepared: Option<Unprepared>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Unprepared {
    /// The user did not want to wait.
    Skipped,
    /// A short reason, such as "the disk is full".
    Failed(String),
}

/// One link: a video, or the header of a playlist, whose videos are jobs with its id as `group`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub id: JobId,
    pub url: String,
    /// Which video of the page, as in `Entry::item`.
    #[serde(default)]
    pub item: Option<u32>,
    /// The title, while `media` is not there yet.
    #[serde(skip)]
    pub early_title: Option<String>,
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
    /// The last whole download that was refused. If the next one comes out the same, the site is
    /// wrong and not the file.
    #[serde(default)]
    pub refused: Option<Refused>,
    /// In bytes, like `total`. In the header of a playlist both count thousandths of a video, so
    /// that each video has the same share of the bar.
    #[serde(default)]
    pub done: u64,
    #[serde(default)]
    pub total: Option<u64>,
    /// Bytes a second. It means nothing after a restart.
    #[serde(skip)]
    pub speed: Option<f64>,
    /// While it is prepared for editing: how much of that is done, from 0 to 1. `done` and `total`
    /// stay with the download.
    #[serde(skip)]
    pub prepared: Option<f64>,
    /// How long the rest of it takes, once that can be told.
    #[serde(skip)]
    pub left: Option<Duration>,
    /// Where the file goes in the end.
    pub folder: PathBuf,
    /// A local file the engine has fetched.
    #[serde(default)]
    pub thumb: Option<PathBuf>,
}

/// A whole download that did not come up to what the site had said.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refused {
    pub bytes: u64,
    /// The length in thousandths of a second, if the file tells it.
    #[serde(default)]
    pub millis: Option<u64>,
}

impl Job {
    /// A link that has not been read yet.
    pub fn new(id: JobId, url: String, choice: Choice, folder: PathBuf) -> Job {
        Job {
            id,
            url,
            item: None,
            early_title: None,
            media: None,
            choice,
            sign_in: SignIn::None,
            group: None,
            state: State::Reading,
            format_id: None,
            refused: None,
            done: 0,
            total: None,
            speed: None,
            prepared: None,
            left: None,
            folder,
            thumb: None,
        }
    }

    /// Nobody chooses for a saved job again, and saved jobs stay on the list for long.
    fn drop_unneeded(&mut self) {
        if let (State::Saved(_), Some(media)) = (&self.state, &mut self.media) {
            media.subs = Vec::new();
            media.heights = Vec::new();
            media.sizes_for_editing = Vec::new();
        }
    }

    /// Drops what holds only while it is prepared.
    pub(crate) fn settle(&mut self) {
        if self.state != State::Finishing(Step::Preparing) {
            (self.prepared, self.left) = (None, None);
        }
    }

    /// Whether it is a post with pictures, or one file of such a post.
    pub fn is_post(&self) -> bool {
        self.media.as_ref().is_some_and(Media::is_post)
    }

    /// Whether its link is asked about as a post with pictures first.
    pub fn may_be_post(&self) -> bool {
        crate::post::is_post(&self.url)
    }

    /// Whether it is from a site whose posts are fetched one after the other.
    pub fn goes_alone(&self) -> bool {
        self.may_be_post() && crate::post::is_watchful(&self.url)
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
    /// Videos whose header is in `unread`. They stand alone in the list, or nobody would see them,
    /// but in the file they keep their group.
    groups: HashMap<JobId, JobId>,
    /// Headers whose last video was removed.
    emptied: HashSet<JobId>,
    next: u64,
    /// The jobs as they were read, while another program holds the true file.
    held: Option<HashMap<JobId, Job>>,
    reread: bool,
    saving: Saving,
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

#[derive(Default, Deserialize)]
struct Stored {
    // Required, so that a file with other content counts as damaged and not as empty.
    jobs: Vec<Value>,
    #[serde(default)]
    unread: Vec<Value>,
    #[serde(default)]
    emptied: HashSet<JobId>,
    #[serde(default)]
    next: u64,
}

#[derive(Serialize)]
struct ToStore<'a> {
    jobs: Vec<Cow<'a, Job>>,
    unread: &'a [Value],
    emptied: &'a HashSet<JobId>,
    next: u64,
}

impl Queue {
    pub fn open(dir: &Path) -> (Queue, Opened) {
        Queue::open_with(dir, Waits::default())
    }

    /// The start opens several files, and waits for all of them together no longer than for one.
    pub(crate) fn open_quickly(dir: &Path, held: Duration) -> (Queue, Opened) {
        let waits = Waits::default();
        let (mut file, found) = Queue::open_with(dir, Waits { held, ..waits });
        file.saving.waits = waits;
        (file, found)
    }

    /// `save` for the end of the app, which has little time left. Does nothing if all is in the file.
    pub(crate) fn save_within(&mut self, held: Duration) {
        if self.saving.unsaved {
            self.saving.waits.held = held;
            self.save();
        }
    }

    pub fn open_with(dir: &Path, waits: Waits) -> (Queue, Opened) {
        let path = dir.join("queue.json");
        let (stored, recovered) = read_within::<Stored>(&path, waits.held);
        let is_held = recovered == Recovered::Unreadable;
        // An older file, or none, does not know the last numbers, and their work folders may still
        // be there. So the count starts from the time, and leaves a gap after a damaged file.
        let gap = match (recovered, &stored) {
            (Recovered::No, _) => 0,
            (_, Some(_)) => LOST_IDS,
            (_, None) => LOST_ALL_IDS,
        };
        let mut queue = Queue {
            path,
            jobs: Vec::new(),
            unread: Vec::new(),
            groups: HashMap::new(),
            emptied: HashSet::new(),
            next: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(1, |time| time.as_secs()),
            held: None,
            reread: false,
            saving: Saving::new(waits, is_held.then(held_by_another)),
        };
        let put_aside = queue.take(stored.unwrap_or_default(), &HashMap::new());
        queue.next = queue.next.saturating_add(gap);
        if is_held {
            let jobs = queue.jobs.iter().map(|job| (job.id, job.clone()));
            queue.held = Some(jobs.collect());
        }
        let opened = Opened {
            recovered,
            put_aside,
        };
        (queue, opened)
    }

    /// Puts what the file holds under what is here. `before` is how the jobs here were read: one
    /// that is still the same gives way to the file, one that has changed or is gone does not.
    /// Gives the number of jobs that had to be put aside.
    fn take(&mut self, stored: Stored, before: &HashMap<JobId, Job>) -> usize {
        self.unread.clear();
        let mut ids = HashSet::new();
        let mut read = |values: Vec<Value>| {
            let mut jobs = Vec::new();
            for value in values {
                match Job::deserialize(&value) {
                    Ok(job) if ids.insert(job.id) => jobs.push(after_restart(job)),
                    _ => self.unread.push(value),
                }
            }
            (jobs, self.unread.len())
        };
        let (mut jobs, put_aside) = read(stored.jobs);
        // Those have been reported before.
        jobs.extend(read(stored.unread).0);

        let ours: HashSet<JobId> = self.jobs.iter().map(|job| job.id).collect();
        let mut changed = std::mem::take(&mut self.jobs);
        changed.retain(|job| before.get(&job.id) != Some(job));
        for job in jobs {
            if before.contains_key(&job.id) && !ours.contains(&job.id) {
                continue; // Removed since.
            }
            let own = changed.iter().position(|own| own.id == job.id);
            self.jobs.push(own.map_or(job, |at| changed.remove(at)));
        }
        self.jobs.append(&mut changed);

        let above = ids.iter().map(|id| id.0.saturating_add(1)).max();
        self.next = self.next.max(stored.next).max(above.unwrap_or(0));
        self.emptied.extend(stored.emptied);
        self.settle_groups();
        let ids: HashSet<JobId> = self.jobs.iter().map(|job| job.id).collect();
        self.emptied.retain(|id| ids.contains(id));
        put_aside
    }

    /// Without its header a video would be on no list, so it stands alone then.
    fn settle_groups(&mut self) {
        let ids: HashSet<JobId> = self.jobs.iter().map(|job| job.id).collect();
        let unread: HashSet<JobId> = (self.unread.iter())
            .filter_map(|value| value.get("id")?.as_u64().map(JobId))
            .collect();
        for job in &mut self.jobs {
            if let Some(header) = job.group.take_if(|header| !ids.contains(header))
                && unread.contains(&header)
            {
                self.groups.insert(job.id, header);
            }
        }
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
        // Only a damaged file can bring the count to its end.
        while self.get(JobId(self.next)).is_some() {
            self.next = self.next.wrapping_add(1);
        }
        let id = JobId(self.next);
        self.next = self.next.wrapping_add(1);
        id
    }

    /// No new job gets one of these numbers, because there is a work folder with it.
    pub(crate) fn keep_clear_of(&mut self, ids: &[JobId]) {
        let above = ids.iter().map(|id| id.0.saturating_add(1)).max();
        self.next = self.next.max(above.unwrap_or(0));
    }

    /// Once true after a file that another program held at the start could be read: any job may have
    /// changed, come or gone, so the window needs all of them and the order again.
    pub fn reread(&mut self) -> bool {
        std::mem::take(&mut self.reread)
    }

    /// Adds jobs at the end, with ids from `new_id`.
    pub fn add(&mut self, jobs: impl IntoIterator<Item = Job>) {
        self.jobs.extend(jobs);
        self.changed();
    }

    /// Adds a row above all others.
    pub fn add_first(&mut self, job: Job) {
        self.jobs.insert(0, job);
        self.changed();
    }

    /// Adds jobs right behind another one.
    pub fn insert_after(&mut self, id: JobId, jobs: impl IntoIterator<Item = Job>) {
        let at = self.jobs.iter().position(|job| job.id == id);
        let at = at.map_or(self.jobs.len(), |at| at + 1);
        self.jobs.splice(at..at, jobs);
        self.changed();
    }

    /// Like `change`, but the caller writes with `save_edits`, once for many of them.
    pub fn edit(&mut self, id: JobId, change: impl FnOnce(&mut Job)) -> bool {
        let job = self.jobs.iter_mut().find(|job| job.id == id);
        self.saving.unsaved |= job.is_some();
        job.map(change).is_some()
    }

    /// Writes what `edit` has changed, unless a write failed just before.
    pub fn save_edits(&mut self) {
        if self.saving.unsaved {
            self.changed();
        }
    }

    /// Whether everything is on the disk.
    pub fn is_written(&self) -> bool {
        !self.saving.unsaved && self.saving.problem.is_none()
    }

    /// Whether the file holds jobs this version cannot read. Their work folders must stay.
    pub fn has_unread(&self) -> bool {
        !self.unread.is_empty()
    }

    /// Gives the changed job, or None if it is not there.
    pub fn change(&mut self, id: JobId, change: impl FnOnce(&mut Job)) -> Option<&Job> {
        change(self.jobs.iter_mut().find(|job| job.id == id)?);
        self.changed();
        self.get(id)
    }

    /// Brings the jobs into this order. Those it does not name come last.
    pub fn set_order(&mut self, order: &[JobId]) {
        let places: HashMap<JobId, usize> = order.iter().copied().zip(0..).collect();
        let place = |job: &Job| places.get(&job.id).copied().unwrap_or(usize::MAX);
        if !self.jobs.is_sorted_by_key(place) {
            self.jobs.sort_by_key(place);
            self.changed();
        }
    }

    /// Takes jobs out and gives them with their places, for `put_back`. The header of a playlist
    /// stays when its last video goes, so that each video can be put back. Then the next
    /// `clear_saved` takes the header, or `remove` does with its id.
    pub fn remove(&mut self, ids: &[JobId]) -> Vec<(usize, Job)> {
        let count = self.jobs.len();
        // Counted from the end, as new jobs come at the top in the meantime.
        let (gone, kept) = std::mem::take(&mut self.jobs)
            .into_iter()
            .enumerate()
            .map(|(ix, job)| (count - 1 - ix, job))
            .partition::<Vec<_>, _>(|(_, job)| ids.contains(&job.id));
        self.jobs = kept.into_iter().map(|(_, job)| job).collect();
        if !gone.is_empty() {
            let filled: HashSet<JobId> = self.jobs.iter().filter_map(|job| job.group).collect();
            let left = gone.iter().filter_map(|(_, job)| job.group);
            self.emptied
                .extend(left.filter(|header| !filled.contains(header)));
            self.changed();
        }
        gone
    }

    /// Takes out all saved jobs without a group, all wholly saved playlists, and the headers whose
    /// videos were all removed. It gives them as `remove` does. A playlist with one unsaved video
    /// stays whole.
    pub fn clear_saved(&mut self) -> Vec<(usize, Job)> {
        let headers: HashSet<JobId> = self.jobs.iter().filter_map(|job| job.group).collect();
        let head = |job: &Job| job.group.unwrap_or(job.id);
        // Only the videos count, whatever state their header is in.
        let is_header = |id| headers.contains(id) || self.emptied.contains(id);
        let unsaved: HashSet<JobId> = (self.jobs.iter())
            .filter(|job| !is_header(&job.id) && !matches!(job.state, State::Saved(_)))
            .map(head)
            .collect();
        let gone: Vec<JobId> = (self.jobs.iter())
            .filter(|job| !unsaved.contains(&head(job)))
            .map(|job| job.id)
            .collect();
        self.remove(&gone)
    }

    /// A video whose header is gone by now comes back alone.
    pub fn put_back(&mut self, removed: Vec<(usize, Job)>) {
        for (place, job) in removed.into_iter().rev() {
            let at = self.jobs.len().saturating_sub(place);
            self.jobs.insert(at, job);
        }
        self.settle_groups();
        self.changed();
    }

    /// To be called every few seconds: writes progress, or what could not be written before, and
    /// reads the file again if it was held at the start.
    pub fn save_if_due(&mut self) {
        if !self.saving.is_due() {
            return;
        }
        if self.saving.unsaved {
            self.save();
        } else if self.held.is_some() {
            let still_held = !self.read_again(Duration::ZERO);
            self.saving.note_reading(still_held.then(held_by_another));
        }
    }

    /// Writes now, whatever has changed and even if a write failed just before. For the end of the
    /// app.
    pub fn save(&mut self) {
        self.drop_unneeded();
        let written = self.write();
        self.saving.note(written);
    }

    /// Why the last write failed, or that the file is held.
    pub fn problem(&self) -> Option<&io::Error> {
        self.saving.problem.as_ref()
    }

    fn changed(&mut self) {
        if self.saving.must_rest() {
            self.drop_unneeded();
            self.saving.unsaved = true;
        } else {
            self.save();
        }
    }

    fn drop_unneeded(&mut self) {
        self.jobs.iter_mut().for_each(Job::drop_unneeded);
    }

    /// Gives false if another program still holds the file.
    fn read_again(&mut self, limit: Duration) -> bool {
        if self.held.is_none() {
            return true;
        }
        let (stored, recovered) = read_within::<Stored>(&self.path, limit);
        if recovered == Recovered::Unreadable {
            return false;
        }
        let before = self.held.take().unwrap_or_default();
        if let Some(stored) = stored {
            self.take(stored, &before);
            self.reread = true;
        }
        true
    }

    fn write(&mut self) -> io::Result<()> {
        if !self.read_again(self.saving.reading()) {
            move_unreadable(&self.path)?;
            // It may have been let go of just now, and then it was not moved.
            if !self.read_again(Duration::ZERO) {
                return Err(held_by_another());
            }
        }
        let jobs = self.jobs.iter().map(|job| match self.groups.get(&job.id) {
            Some(header) if job.group.is_none() => {
                let mut job = job.clone();
                job.group = Some(*header);
                Cow::Owned(job)
            }
            _ => Cow::Borrowed(job),
        });
        let stored = ToStore {
            jobs: jobs.collect(),
            unread: &self.unread,
            emptied: &self.emptied,
            next: self.next,
        };
        write_within(
            &self.path,
            &serde_json::to_vec(&stored)?,
            self.saving.patience(),
        )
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
    job.drop_unneeded();
    job
}
