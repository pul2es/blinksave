//! What the window is told, and how often.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use async_channel::Sender;

use crate::api::{Note, Update};
use crate::history::History;
use crate::queue::{JobId, Queue};

/// Between two updates of one job that tell only its progress.
const JOB: Duration = Duration::from_millis(100);
/// The history is sent whole, so it is not sent for each video of a playlist.
const HISTORY: Duration = Duration::from_millis(500);

pub(super) struct Outbox {
    window: Sender<Update>,
    changed: HashSet<JobId>,
    /// Those of `changed` that do not wait.
    at_once: HashSet<JobId>,
    /// The jobs the window knows, and when it was told of them last.
    told: HashMap<JobId, Instant>,
    order: bool,
    history: bool,
    history_told: Option<Instant>,
    notes: Vec<Note>,
}

impl Outbox {
    pub fn new(window: Sender<Update>) -> Outbox {
        Outbox {
            window,
            changed: HashSet::new(),
            at_once: HashSet::new(),
            told: HashMap::new(),
            order: false,
            history: false,
            history_told: None,
            notes: Vec::new(),
        }
    }

    pub fn send(&self, update: Update) {
        // Fails only when the window is gone.
        let _ = self.window.try_send(update);
    }

    /// The job has got further.
    pub fn progress(&mut self, id: JobId) {
        self.changed.insert(id);
    }

    /// Something else about the job has changed, such as its state. The user may have asked for it,
    /// so it goes out with the next `flush`.
    pub fn job(&mut self, id: JobId) {
        self.changed.insert(id);
        self.at_once.insert(id);
    }

    pub fn gone(&mut self, id: JobId) {
        self.changed.remove(&id);
        self.at_once.remove(&id);
        if self.told.remove(&id).is_some() {
            self.send(Update::Gone(id));
        }
    }

    pub fn order(&mut self) {
        self.order = true;
    }

    pub fn history(&mut self) {
        self.history = true;
    }

    pub fn note(&mut self, note: Note) {
        self.notes.push(note);
    }

    /// Everything on the list, after it was read anew.
    pub fn all_jobs(&mut self, queue: &Queue) {
        let there: HashSet<JobId> = queue.order().into_iter().collect();
        let known: Vec<JobId> = self.told.keys().copied().collect();
        for id in known.into_iter().filter(|id| !there.contains(id)) {
            self.gone(id);
        }
        self.changed = there;
        self.order = true;
    }

    /// Sends what is due. Each job goes out before the order or a note that names it.
    pub fn flush(&mut self, queue: &Queue, history: &History) {
        if !self.changed.is_empty() {
            for job in queue.jobs() {
                if self.changed.contains(&job.id) && self.is_due(job.id) {
                    self.changed.remove(&job.id);
                    self.at_once.remove(&job.id);
                    self.told.insert(job.id, Instant::now());
                    self.send(Update::Job(job.clone()));
                }
            }
            // One that is not on the list would be waited for without end.
            self.changed.retain(|id| queue.get(*id).is_some());
            self.at_once.retain(|id| self.changed.contains(id));
        }
        if std::mem::take(&mut self.order) {
            self.send(Update::Order(queue.order()));
        }
        if self.history && self.left(self.history_told, HISTORY).is_zero() {
            self.history = false;
            self.history_told = Some(Instant::now());
            self.send(Update::History(history.entries().to_vec()));
        }
        for note in std::mem::take(&mut self.notes) {
            self.send(Update::Note(note));
        }
    }

    /// How long until `flush` has something to send. None: nothing waits.
    pub fn next(&self) -> Option<Duration> {
        let jobs = self.changed.iter().map(|id| self.wait(*id));
        let history = self.history.then(|| self.left(self.history_told, HISTORY));
        jobs.chain(history).min()
    }

    fn is_due(&self, id: JobId) -> bool {
        self.wait(id).is_zero()
    }

    fn wait(&self, id: JobId) -> Duration {
        if self.at_once.contains(&id) {
            return Duration::ZERO;
        }
        self.left(self.told.get(&id).copied(), JOB)
    }

    fn left(&self, told: Option<Instant>, pause: Duration) -> Duration {
        told.map_or(Duration::ZERO, |told| pause.saturating_sub(told.elapsed()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::Job;

    #[test]
    fn only_progress_waits() {
        let dir = std::env::temp_dir().join(format!("blinksave-outbox-{}", std::process::id()));
        let (mut queue, history) = (Queue::open(&dir).0, History::open(&dir));
        let id = queue.new_id();
        queue.add([Job::new(id, String::new(), Default::default(), dir.clone())]);
        let (window, updates) = async_channel::unbounded();
        let mut outbox = Outbox::new(window);
        let mut sent = |tell: fn(&mut Outbox, JobId)| {
            tell(&mut outbox, id);
            outbox.flush(&queue, &history);
            let left = outbox.next();
            (std::iter::from_fn(|| updates.try_recv().ok()).count(), left)
        };
        assert_eq!(sent(Outbox::progress), (1, None));
        assert!(matches!(sent(Outbox::progress), (0, Some(left)) if left <= JOB));
        // The state takes the waiting progress along.
        assert_eq!(sent(Outbox::job), (1, None));
        assert_eq!(sent(Outbox::job), (1, None));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
