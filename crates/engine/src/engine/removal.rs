//! Taking jobs off the list, and putting them back.

use super::{After, Core, RunKind, groups};
use crate::files::Task;
use crate::queue::{Job, JobId, State, Step};

impl Core {
    /// Hides the job and keeps its work folder. A header takes its videos along, and the last
    /// video its header.
    pub(super) fn remove(&mut self, id: JobId) {
        let Some(job) = self.queue.get(id) else {
            return;
        };
        let group = job.group;
        let mut ids = groups::videos(&self.queue, id);
        ids.push(id);
        ids.extend(group.filter(|header| groups::videos(&self.queue, *header) == [id]));
        let mut gone = self.queue.remove(&ids);
        for (_, job) in &mut gone {
            let mut goes_on = false;
            if let Some(run) = self.runs.get_mut(&job.id) {
                goes_on = matches!(run.after, None | Some(After::Go));
                run.after = Some(After::Keep);
                run.stop.ask();
            }
            job.state = hidden(job, goes_on);
            job.speed = None;
            job.settle();
            self.outbox.gone(job.id);
        }
        self.changed_groups.extend(group);
        self.removed.insert(id, gone);
    }

    pub(super) fn undo_remove(&mut self, id: JobId) {
        // Its folder is about to be deleted.
        if self.forgotten.contains(&id) {
            return;
        }
        let Some(jobs) = self.removed.remove(&id) else {
            return;
        };
        let ids: Vec<JobId> = jobs.iter().map(|(_, job)| job.id).collect();
        self.queue.put_back(jobs);
        groups::tidy_order(&mut self.queue);
        for id in ids {
            self.touch(id);
        }
        self.outbox.order();
    }

    pub(super) fn forget(&mut self, id: JobId) {
        if self.removed.contains_key(&id) {
            self.forgotten.insert(id);
            self.drop_forgotten();
            return;
        }
        // Not removed first. That is allowed for what is saved.
        let mut ids = groups::videos(&self.queue, id);
        if ids.is_empty() {
            ids.push(id);
        }
        let is_saved = |id: &JobId| {
            let job = self.queue.get(*id);
            job.is_some_and(|job| matches!(job.state, State::Saved(_)))
        };
        if ids.iter().all(is_saved) {
            self.remove(id);
            self.forget(id);
        }
    }

    pub(super) fn clear_saved(&mut self) {
        for (_, job) in self.queue.clear_saved() {
            self.attempts.remove(&job.id);
            self.outbox.gone(job.id);
        }
    }

    /// Drops forgotten jobs as soon as none of their programs runs any more.
    pub(super) fn drop_forgotten(&mut self) {
        let is_over = |id: &JobId| {
            let jobs = self.removed.get(id).into_iter().flatten();
            jobs.map(|(_, job)| job.id)
                .all(|id| !self.runs.contains_key(&id))
        };
        let over: Vec<JobId> = self.forgotten.iter().copied().filter(is_over).collect();
        for id in over {
            self.forgotten.remove(&id);
            for (_, job) in self.removed.remove(&id).unwrap_or_default() {
                self.attempts.remove(&job.id);
                self.discard(job.id);
            }
        }
    }

    /// Deletes the work folder, and nothing else.
    pub(super) fn discard(&self, id: JobId) {
        // Without the thread the folder is found at the next start.
        let _ = self.files.send(Task::Discard(self.work_dir(id)));
    }

    /// Tells the runs of everything to stop. Gives what they are.
    pub(super) fn stop_all(&mut self) {
        let ids: Vec<JobId> = self.runs.keys().copied().collect();
        for id in ids {
            // A recording that is being prepared goes on by itself after the next start too.
            let live = self.job(id).is_some_and(|job| match job.state {
                State::Live => true,
                State::Finishing(_) => job.is_live(),
                _ => false,
            });
            let Some(run) = self.runs.get_mut(&id) else {
                continue;
            };
            run.stop.ask();
            if run.after == Some(After::Keep) || run.kind != RunKind::Download {
                run.after = Some(After::Keep);
                continue;
            }
            run.after = Some(if live { After::Keep } else { After::Pause });
            self.change(id, |job| {
                job.speed = None;
                job.state = if live {
                    State::Finishing(Step::Joining)
                } else {
                    State::Pausing
                };
            });
        }
    }
}

/// The state to come back with, when nothing of it runs any more. `goes_on`: it was not about to
/// pause.
fn hidden(job: &Job, goes_on: bool) -> State {
    match &job.state {
        State::Live => State::Finishing(Step::Joining),
        State::Finishing(_) if job.is_live() => State::Finishing(Step::Joining),
        State::Starting | State::Running | State::Finishing(_) => State::Waiting,
        State::Pausing if goes_on => State::Waiting,
        State::Pausing => State::Paused,
        State::Offline { .. } if job.media.is_none() => State::Reading,
        State::Offline { .. } => State::Waiting,
        same => same.clone(),
    }
}
