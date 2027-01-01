//! Playlists: the header, its videos, and what the header says about them.

use std::collections::{HashMap, HashSet};

use crate::queue::{Job, JobId, Queue, SavedFile, State};
use crate::ytdlp::{Media, SignIn};

/// What one video counts in the bar of its playlist, and what its download counts of that. The
/// rest is for the last steps, so the bar is full only when every file is saved.
const SHARE: u64 = 1000;
const DOWNLOAD: u64 = 900;

/// The videos of a header, or none for an ordinary job.
pub(super) fn videos(queue: &Queue, header: JobId) -> Vec<JobId> {
    let jobs = queue.jobs().iter();
    jobs.filter(|job| job.group == Some(header))
        .map(|job| job.id)
        .collect()
}

pub(super) fn headers(queue: &Queue) -> HashSet<JobId> {
    queue.jobs().iter().filter_map(|job| job.group).collect()
}

/// The videos of a playlist that was just read, all `Ready`.
pub(super) fn make_videos(queue: &mut Queue, header: &Job, list: &Media) -> Vec<Job> {
    let video = |entry: &crate::ytdlp::Entry| {
        let choice = header.choice.clone();
        let mut job = Job::new(
            queue.new_id(),
            entry.page.clone(),
            choice,
            header.folder.clone(),
        );
        job.item = entry.item;
        job.group = Some(header.id);
        job.sign_in = header.sign_in.clone();
        job.state = State::Ready;
        job.media = Some(Media {
            title: entry.title.clone(),
            site: list.site.clone(),
            page: entry.page.clone(),
            seconds: entry.seconds,
            thumbnail: entry.thumbnail.clone(),
            file: entry.file.clone(),
            // In the names of the files.
            id: if entry.file.is_some() {
                list.id.clone()
            } else {
                String::new()
            },
            ..Media::default()
        });
        job
    };
    list.entries.iter().map(video).collect()
}

/// A post was read again: its files that are not saved yet get their new addresses.
pub(super) fn take_addresses(queue: &mut Queue, id: JobId, post: &Media) {
    let group = queue.get(id).and_then(|job| job.group);
    let files: Vec<JobId> = match group {
        Some(header) => videos(queue, header),
        None => vec![id],
    };
    for id in files {
        queue.edit(id, |job| {
            let address = post.address_of(job.item).map(str::to_owned);
            if let Some(file) = job.media.as_mut().and_then(|media| media.file.as_mut()) {
                file.address = address.or(file.address.take());
            }
        });
    }
}

/// Puts every video behind its header, in the order they have now.
pub(super) fn tidy_order(queue: &mut Queue) {
    let mut videos: HashMap<JobId, Vec<JobId>> = HashMap::new();
    for job in queue.jobs() {
        if let Some(header) = job.group {
            videos.entry(header).or_default().push(job.id);
        }
    }
    let mut order = Vec::new();
    for job in queue.jobs().iter().filter(|job| job.group.is_none()) {
        order.push(job.id);
        order.extend(videos.remove(&job.id).unwrap_or_default());
    }
    queue.set_order(&order);
}

/// Moves a job to this place among those of its level: a video among the videos of its playlist,
/// anything else among the rows without the videos.
pub(super) fn move_to(queue: &mut Queue, id: JobId, place: usize) {
    let Some(group) = queue.get(id).map(|job| job.group) else {
        return;
    };
    let others = queue.jobs().iter();
    let others: Vec<JobId> = others
        .filter(|job| job.group == group && job.id != id)
        .map(|job| job.id)
        .collect();
    let next = others.get(place).copied();
    let mut order = queue.order();
    order.retain(|other| *other != id);
    let at = next.and_then(|next| order.iter().position(|other| *other == next));
    order.insert(at.unwrap_or(order.len()), id);
    queue.set_order(&order);
    tidy_order(queue);
}

/// Brings the headers of these jobs up to date. Gives those that changed, and whether that was
/// more than progress.
pub(super) fn refresh(queue: &mut Queue, changed: &HashSet<JobId>) -> Vec<(JobId, bool)> {
    let mut told = Vec::new();
    for id in changed {
        let videos: Vec<&Job> = (queue.jobs().iter())
            .filter(|job| job.group == Some(*id))
            .collect();
        let Some(header) = queue.get(*id).filter(|_| !videos.is_empty()) else {
            continue;
        };
        let done = videos.iter().map(|job| share(job)).sum();
        let total = Some(videos.len() as u64 * SHARE);
        let speeds = || videos.iter().filter_map(|job| job.speed);
        let speed = speeds().next().is_some().then(|| speeds().sum());
        let state = state(header, &videos, done);
        let new_state = header.state != state;
        let same = !new_state && (header.done, header.total, header.speed) == (done, total, speed);
        if !same {
            queue.edit(*id, |header| {
                (header.done, header.total, header.speed) = (done, total, speed);
                header.state = state;
            });
            told.push((*id, new_state));
        }
    }
    told
}

fn share(job: &Job) -> u64 {
    match (&job.state, job.total) {
        (State::Saved(_), _) => SHARE,
        (_, Some(total)) if total > 0 => {
            (job.done.min(total) as u128 * u128::from(DOWNLOAD) / u128::from(total)) as u64
        }
        _ => 0,
    }
}

/// The first of these that is true of any video.
fn state(header: &Job, videos: &[&Job], done: u64) -> State {
    let any = |is: fn(&State) -> bool| videos.iter().any(|job| is(&job.state));
    let first = |is: fn(&State) -> bool| {
        let found = videos.iter().find(|job| is(&job.state));
        found.map(|job| job.state.clone())
    };
    if any(|state| matches!(state, State::Running | State::Live | State::Finishing(_))) {
        return State::Running;
    }
    if any(|state| *state == State::Starting) {
        // Between two videos the list goes on.
        return if done > 0 {
            State::Running
        } else {
            State::Starting
        };
    }
    if any(|state| *state == State::Pausing) {
        return State::Pausing;
    }
    if any(|state| *state == State::Waiting) {
        return State::Waiting;
    }
    let offline = videos.iter().filter_map(|job| match job.state {
        State::Offline { again_at } => Some(again_at),
        _ => None,
    });
    if let Some(again_at) = offline.min() {
        return State::Offline { again_at };
    }
    if any(|state| *state == State::Paused) {
        return State::Paused;
    }
    if let Some(failed) = first(|state| matches!(state, State::Failed(_))) {
        return failed;
    }
    if any(|state| !matches!(state, State::Saved(_))) {
        return State::Ready;
    }
    let mut all = SavedFile {
        path: header.folder.clone(),
        bytes: 0,
        without_subs: false,
        height: None,
        unprepared: None,
    };
    for job in videos {
        if let State::Saved(file) = &job.state {
            all.bytes = all.bytes.saturating_add(file.bytes);
            all.without_subs |= file.without_subs;
            all.unprepared = all.unprepared.or_else(|| file.unprepared.clone());
        }
    }
    State::Saved(all)
}

/// The sign-in that worked for one video is used for the others that have not begun.
pub(super) fn share_sign_in(queue: &mut Queue, header: JobId, sign_in: &SignIn) -> Vec<JobId> {
    let waiting: Vec<JobId> = (queue.jobs().iter())
        .filter(|job| job.group == Some(header) && job.sign_in == SignIn::None)
        .filter(|job| matches!(job.state, State::Ready | State::Waiting | State::Paused))
        .filter(|job| job.format_id.is_none())
        .map(|job| job.id)
        .collect();
    for id in &waiting {
        queue.edit(*id, |job| job.sign_in = sign_in.clone());
    }
    waiting
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::Step;
    use crate::ytdlp::{Choice, Container, Kind};

    #[test]
    fn a_video_is_whole_only_when_it_is_saved() {
        let choice = Choice {
            kind: Kind::Video,
            height: None,
            container: Container::Mp4,
            subs: Vec::new(),
        };
        let mut job = Job::new(JobId(1), "https://a.example/1".into(), choice, "C:/".into());
        (job.done, job.total, job.state) = (70, Some(70), State::Running);
        let whole = share(&job);
        assert!(whole < SHARE);
        // It must not fall while it is prepared, nor when that is paused.
        job.state = State::Finishing(Step::Preparing);
        job.prepared = Some(0.5);
        assert_eq!(share(&job), whole);
        (job.state, job.prepared) = (State::Paused, None);
        assert_eq!(share(&job), whole);
        job.state = State::Saved(SavedFile {
            path: "C:/a.mp4".into(),
            bytes: 70,
            without_subs: false,
            height: None,
            unprepared: None,
        });
        assert_eq!(share(&job), SHARE);
    }
}
