//! What a run has told, and what follows from it.

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use super::{After, Attempt, Core, Msg, Run, RunKind, groups};
use crate::api::{Note, Update};
use crate::firefox;
use crate::history::HistoryEntry;
use crate::queue::{Job, JobId, SavedFile, State, Step};
use crate::runner::{End, News, work_dir};
use crate::settings::FirefoxMode;
use crate::tools::{Channel, CheckResult, Why};
use crate::ytdlp::{Barrier, Choice, Media, Problem, SignIn, ToolSet};

/// How often a job that got stuck is tried again.
const STUCK: u32 = 3;
/// One failed job after the other must not ask for a newer yt-dlp each time.
const LOOK_AGAIN: Duration = Duration::from_secs(10 * 60);
/// The same when no answer came.
const NO_ANSWER: Duration = Duration::from_secs(2 * 60);

impl Core {
    pub(super) fn news(&mut self, id: JobId, news: News) {
        let has_come = match &news {
            News::Formats { is_new, .. } => *is_new,
            News::Live | News::Post(_) | News::Ended(End::Read(_)) => true,
            News::Ended(End::Unreachable(barrier)) => {
                matches!(barrier, Barrier::Server | Barrier::Certificate)
            }
            News::Reading(reading) => reading.is_some(),
            News::Progress { done, .. } => self.queue.get(id).is_some_and(|job| job.done < *done),
            News::Step(_) | News::Prepared { .. } | News::Ended(_) => false,
        };
        if has_come {
            self.got_through = Some(Instant::now());
        }
        match news {
            News::Formats {
                title, format_id, ..
            } => {
                if let Some(sign_in) = self.runs.get(&id).map(|run| run.sign_in.clone()) {
                    self.sign_in_worked(id, &sign_in);
                }
                self.begun(id, &title, format_id);
            }
            News::Progress { done, total, speed } => {
                let runs = |state: &State| matches!(state, State::Running | State::Live);
                if self.queue.get(id).is_some_and(|job| runs(&job.state)) {
                    // Not `change`, since progress alone is written less often.
                    self.queue.edit(id, |job| {
                        (job.done, job.total, job.speed) = (done, total, speed);
                    });
                    self.outbox.progress(id);
                    let group = self.queue.get(id).and_then(|job| job.group);
                    self.changed_groups.extend(group);
                }
            }
            News::Step(step) => {
                if step == Step::Preparing
                    && let Some(run) = self.runs.get_mut(&id)
                {
                    // It asks the site for nothing more.
                    run.gentle = false;
                }
                self.change(id, |job| {
                    // What is whole already may only have to be prepared, also a recording.
                    let begins = step == Step::Preparing
                        && matches!(job.state, State::Starting | State::Live);
                    if begins || matches!(job.state, State::Running | State::Finishing(_)) {
                        job.state = State::Finishing(step);
                        job.speed = None;
                    }
                })
            }
            News::Prepared { share, left } => {
                let is_prepared = |job: &Job| job.state == State::Finishing(Step::Preparing);
                if self.queue.get(id).is_some_and(is_prepared) {
                    self.queue.edit(id, |job| {
                        (job.prepared, job.left) = (Some(share), left);
                    });
                    self.outbox.progress(id);
                }
            }
            News::Live => {
                if let Some(run) = self.runs.get_mut(&id) {
                    run.sign_in = SignIn::None;
                    run.gentle = false;
                }
                self.change(id, |job| {
                    job.media.get_or_insert_default().live = true;
                    job.format_id = None;
                    (job.done, job.total, job.speed) = (0, None, None);
                });
            }
            News::Reading(reading) => {
                match reading {
                    Some(reading) => self.readings.insert(id, reading),
                    None => self.readings.remove(&id),
                };
            }
            News::Post(post) => {
                if let Some(run) = self.runs.get_mut(&id) {
                    run.reads_post = false;
                    let sign_in = run.sign_in.clone();
                    self.sign_in_worked(id, &sign_in);
                }
                groups::take_addresses(&mut self.queue, id, &post);
            }
            News::Ended(end) => self.ended(id, end),
        }
    }

    fn begun(&mut self, id: JobId, title: &str, format_id: String) {
        self.change(id, |job| {
            job.format_id = Some(format_id);
            if let Some(media) = &mut job.media
                && (media.title.is_empty() || media.title == media.page)
                && !title.is_empty()
            {
                media.title = title.into();
            }
            if job.state == State::Starting {
                job.state = if job.is_live() {
                    State::Live
                } else {
                    State::Running
                };
            }
        });
    }

    fn ended(&mut self, id: JobId, end: End) {
        let Some(run) = self.runs.remove(&id) else {
            return;
        };
        if work_dir::drop_temp(&self.work_dir(id)).is_err() {
            self.temps.insert(id);
        }
        let is_over = match end {
            End::Saved(_) | End::Failed(_) | End::Refused(..) => true,
            // The second time it may be a server that only this reading names.
            End::Unreachable(_) => self.attempts.get(&id).is_some_and(|a| a.offline > 0),
            End::Stopped | End::Read(_) | End::Cut => false,
        };
        if is_over {
            self.readings.remove(&id);
        }
        match end {
            End::Stopped => self.change(id, |job| match run.after {
                Some(After::Pause) => job.state = State::Paused,
                Some(After::Go) => job.state = State::Waiting,
                Some(After::Keep) | None => {}
            }),
            End::Saved(file) => self.saved(id, file),
            // What was told to a hidden job is told again when it comes back. The same goes for
            // one that failed in the moment it was stopped.
            _ if self.queue.get(id).is_none() || run.after.is_some() => {
                self.change(id, |job| {
                    if job.state == State::Pausing {
                        job.state = State::Paused;
                    }
                });
            }
            End::Read(media) => self.read(id, &run, *media),
            End::Cut => self.change(id, |job| {
                job.state = State::Finishing(Step::Joining);
                job.speed = None;
            }),
            End::Unreachable(barrier) => self.unreachable(id, &run, barrier),
            End::Failed(problem) => {
                // Later the site has given the video, so the account is not what is missing.
                let job = self.queue.get(id);
                let is_shut = job.is_some_and(|job| {
                    !job.is_live() && (run.kind == RunKind::Probe || job.format_id.is_none())
                });
                self.failed(id, &run, problem, is_shut);
                if run.reads_post {
                    self.fail_with(id);
                }
            }
            End::Refused(problem, seen) => {
                let earlier = self.queue.get(id).and_then(|job| job.refused);
                // Once it is fetched afresh by itself, to see whether the same comes again.
                let again = seen.is_some() && earlier.is_none();
                // Without its format the next run empties the work folder.
                self.change(id, |job| {
                    job.format_id = None;
                    (job.done, job.total) = (0, None);
                    job.refused = seen.or(job.refused);
                    if again {
                        job.speed = None;
                        job.state = State::Waiting;
                    }
                });
                if !again {
                    self.failed(id, &run, problem, false);
                }
            }
        }
        self.drop_forgotten();
    }

    /// The post could not be read for one of its files. The others would ask the same again, and
    /// get the same answer.
    fn fail_with(&mut self, id: JobId) {
        let Some(job) = self.queue.get(id) else {
            return;
        };
        let (State::Failed(problem), Some(header)) = (&job.state, job.group) else {
            return;
        };
        let problem = problem.clone();
        for other in groups::videos(&self.queue, header) {
            let waits = self.queue.get(other).is_some_and(|job| {
                let media = job.media.as_ref();
                job.state == State::Waiting
                    && media.is_some_and(|media| media.address_of(None).is_none())
            });
            if waits {
                self.change(other, |job| job.state = State::Failed(problem.clone()));
            }
        }
    }

    fn saved(&mut self, id: JobId, file: SavedFile) {
        let Some(job) = self.job(id) else {
            return;
        };
        let job = job.clone();
        let post = job.group.filter(|_| job.is_post());
        if post.is_some_and(|post| self.history.grow(post, &file)) {
            self.outbox.history();
            return self.put_saved(id, file, false);
        }
        let header = post.and_then(|post| self.job(post)).cloned();
        let media = job.media.clone().unwrap_or_default();
        let page = if media.page.is_empty() {
            job.url.clone()
        } else {
            media.page
        };
        // A post has one picture there, that of its row.
        let shown = header.as_ref().unwrap_or(&job);
        let picture = shown
            .media
            .as_ref()
            .and_then(|media| media.thumbnail.as_ref());
        let picture = picture.and(self.thumbs.as_ref());
        let mut choice = job.choice.clone();
        if let Some(most) = choice.height {
            // A video that has less than was asked for is remembered as what it is.
            let mut offered = media.heights.iter().map(|(height, _)| *height);
            choice.height = offered.find(|height| *height <= most).or(choice.height);
        }
        let entry = HistoryEntry {
            id: 0,
            page,
            item: job.item.filter(|_| post.is_none()),
            title: (header.as_ref().and_then(|header| header.media.as_ref()))
                .map_or(media.title, |media| media.title.clone()),
            site: media.site,
            choice,
            file: file.clone(),
            when: SystemTime::now(),
            // The picture may still be on its way to this place.
            files: post.iter().map(|_| file.clone()).collect(),
            post,
            thumbnail: (shown.thumb.clone())
                .or_else(|| picture.map(|thumbs| thumbs.path(&shown.url, shown.item))),
        };
        // First, so that no file is saved that nobody can find again.
        let path = entry.file.path.clone();
        let new = self.history.add(entry);
        // An older entry of this very file is out of date, or was made right before the app ended.
        let old = self.history.entries().iter();
        let old = old.filter(|entry| entry.id != new && entry.file.path == path);
        for id in old.map(|entry| entry.id).collect::<Vec<_>>() {
            self.history.remove(id);
        }
        self.outbox.history();
        self.put_saved(id, file, true);
    }

    /// `counts`: it is a download of its own, and not one more file of a post.
    fn put_saved(&mut self, id: JobId, file: SavedFile, counts: bool) {
        self.change(id, |job| {
            job.done = file.bytes;
            job.total = Some(file.bytes);
            job.speed = None;
            job.refused = None;
            job.state = State::Saved(file);
        });
        self.attempts.remove(&id);
        self.saved += usize::from(counts);
        self.placed.push(id);
    }

    fn read(&mut self, id: JobId, run: &Run, media: Media) {
        if run.kind != RunKind::Probe {
            return;
        }
        self.sign_in_worked(id, &run.sign_in);
        let attempt = self.attempts.remove(&id).unwrap_or_default();
        let starts = attempt.start || self.settings.get().start_at_once;
        let state = if starts { State::Waiting } else { State::Ready };
        self.change(id, |job| {
            // The last choice may name languages this video does not have.
            if media.entries.is_empty() {
                job.choice.subs.retain(|sub| media.subs.contains(sub));
            }
            if media.is_post() {
                // Its files are taken as they are, whatever was chosen for the last video.
                job.choice = Choice::default();
            }
            job.media = Some(media.clone());
            job.state = state.clone();
        });
        let Some(header) = self.queue.get(id).cloned() else {
            return;
        };
        self.fetch_picture(&header);
        if media.entries.is_empty() {
            return;
        }
        let mut videos = groups::make_videos(&mut self.queue, &header, &media);
        for video in &mut videos {
            video.state = state.clone();
            self.fetch_picture(video);
        }
        let ids: Vec<JobId> = videos.iter().map(|job| job.id).collect();
        self.queue.insert_after(id, videos);
        for id in ids {
            self.touch(id);
        }
        self.outbox.order();
    }

    pub(super) fn fetch_picture(&self, job: &Job) {
        let url = job.media.as_ref().and_then(|media| media.thumbnail.clone());
        if let (Some(url), Some(thumbs)) = (url, &self.thumbs) {
            thumbs.fetch(job.id, url, thumbs.path(&job.url, job.item));
        }
    }

    /// The site has given what was asked, so the way it was asked is kept.
    fn sign_in_worked(&mut self, id: JobId, sign_in: &SignIn) {
        if *sign_in == SignIn::None || self.job(id).is_none_or(|job| job.sign_in == *sign_in) {
            return;
        }
        self.change(id, |job| job.sign_in = sign_in.clone());
        if let Some(header) = self.queue.get(id).and_then(|job| job.group) {
            for id in groups::share_sign_in(&mut self.queue, header, sign_in) {
                self.touch(id);
            }
        }
        if !self.settings.get().firefox_told {
            let mut settings = self.settings.get().clone();
            settings.firefox_told = true;
            self.settings.set(settings.clone());
            self.outbox.send(Update::Settings(settings));
            self.outbox.note(Note::UsedFirefox(id));
        }
    }

    /// What was tried for a job that has failed now. A run that got further counts as a new start.
    fn attempt_after(&mut self, id: JobId, run: &Run) -> &mut Attempt {
        let advanced = self.queue.get(id).is_some_and(|job| job.done > run.done);
        let attempt = self.attempts.entry(id).or_default();
        attempt.urgent = false;
        if advanced {
            attempt.offline = 0;
            attempt.stuck = 0;
            attempt.no_host = None;
        }
        attempt
    }

    /// Without a connection it waits as long as it takes. If the fault is with the site, it is
    /// given up after a few tries.
    fn unreachable(&mut self, id: JobId, run: &Run, barrier: Barrier) {
        let got_through = self.got_through;
        let waits = self.limits.waits.clone();
        let bytes = work_dir::bytes(&self.work_dir(id));
        let attempt = self.attempt_after(id, run);
        let is_the_site = match barrier {
            Barrier::Line => false,
            Barrier::Short => {
                // A line that breaks lets a little more through each time.
                let (before, times) = attempt.short;
                let times = if before == bytes { times + 1 } else { 1 };
                attempt.short = (bytes, times);
                if times > STUCK {
                    let why = "the server sends less than it announces";
                    return self.change(id, |job| {
                        job.speed = None;
                        job.state = State::Failed(Problem::Other(why.into()));
                    });
                }
                false
            }
            Barrier::Server | Barrier::Certificate => true,
            Barrier::Host => {
                // Only what came since the last failure counts. The connection may have been back
                // for a moment in between.
                let since = attempt.no_host.replace(Instant::now());
                since.zip(got_through).is_some_and(|(since, at)| at > since)
            }
        };
        let wait = if !is_the_site {
            attempt.offline += 1;
            waits.get(attempt.offline - 1).or(waits.last())
        } else if attempt.stuck < STUCK {
            attempt.stuck += 1;
            waits.first()
        } else {
            let problem = match barrier {
                Barrier::Certificate => {
                    Problem::Other("no secure connection to the site was possible".into())
                }
                Barrier::Line | Barrier::Short | Barrier::Host | Barrier::Server => {
                    Problem::Network
                }
            };
            return self.change(id, |job| {
                job.speed = None;
                job.state = State::Failed(problem);
            });
        };
        self.wait_offline(id, wait.copied().unwrap_or_default());
    }

    /// `is_shut`: the site has not given the video at all yet.
    fn failed(&mut self, id: JobId, run: &Run, problem: Problem, is_shut: bool) {
        let group = self.queue.get(id).and_then(|job| job.group);
        let group_in_vain = group
            .and_then(|header| self.attempts.get(&header))
            .is_some_and(|attempt| attempt.vain);
        let attempt = self.attempt_after(id, run);
        let with_firefox = run.sign_in != SignIn::None;
        let mut again = false;
        let mut verdict = problem.clone();
        let guest = attempt.guest.clone().filter(|_| with_firefox && is_shut);
        match problem {
            // The recording is there, and trying again changes nothing.
            _ if run.kind == RunKind::Finish => {}
            // It was only a guess that the account may help, so nothing more is tried with it.
            problem if matches!(guest, Some(Problem::Private | Problem::Other(_))) => {
                verdict = clearer(guest.unwrap_or(problem.clone()), problem);
                if let Some(header) = group {
                    self.attempts.entry(header).or_default().vain = true;
                }
            }
            Problem::Other(_) if guest == Some(Problem::Restricted) => {
                verdict = Problem::Restricted;
            }
            Problem::Private | Problem::Other(_) if !with_firefox && is_shut && !group_in_vain => {
                // Sites word it in many ways that a guest may not see something.
                again = self.settings.get().firefox == FirefoxMode::WhenNeeded
                    && self.has_firefox_cookies();
                let attempt = self.attempts.entry(id).or_default();
                attempt.firefox = again;
                attempt.guest = Some(problem);
            }
            Problem::NeedsSignIn | Problem::Restricted if !with_firefox => {
                if self.settings.get().firefox != FirefoxMode::Never {
                    again = self.has_firefox_cookies();
                    let attempt = self.attempts.entry(id).or_default();
                    attempt.firefox = again;
                    attempt.guest = Some(problem);
                    if !again {
                        verdict = Problem::FirefoxMissing;
                    }
                }
            }
            Problem::CookiesStale => {
                again = with_firefox && !attempt.stale;
                attempt.stale = true;
                verdict = Problem::NeedsSignIn;
            }
            Problem::Stuck if attempt.stuck < STUCK => {
                attempt.stuck += 1;
                let wait = self.limits.waits.first().copied();
                return self.wait_offline(id, wait.unwrap_or_default());
            }
            Problem::SiteChanged if run.kind == RunKind::Download && !attempt.refused => {
                attempt.refused = true;
                again = true;
            }
            Problem::SiteChanged if !attempt.looked => {
                attempt.looked = true;
                attempt.held = true;
                let used = run.tools.clone();
                self.change(id, |job| job.state = goes_on(job));
                if let Some(joined) = &mut self.joined {
                    // One look answers for all.
                    joined.push(id);
                    return;
                }
                let rests = self.look_again.is_some_and(|at| Instant::now() < at);
                let why = (!rests).then_some(Why::JobFailed);
                return self.look_for_newer(vec![id], used, why);
            }
            _ => {}
        }
        self.change(id, |job| {
            job.speed = None;
            job.state = if again {
                goes_on(job)
            } else {
                State::Failed(verdict)
            };
        });
    }

    fn wait_offline(&mut self, id: JobId, wait: Duration) {
        let again_at = SystemTime::now() + wait;
        self.change(id, |job| {
            job.speed = None;
            job.state = State::Offline { again_at };
        });
    }

    /// Jobs whose wait for the connection is over go back into the line.
    pub(super) fn wake_offline(&mut self) {
        let now = SystemTime::now();
        let longest = self.limits.waits.iter().max().copied().unwrap_or_default();
        let is_over = |job: &&Job| match job.state {
            // A clock that was set back must not make the wait longer.
            State::Offline { again_at } => again_at
                .duration_since(now)
                .map_or(true, |left| left.is_zero() || left > longest),
            _ => false,
        };
        let headers = groups::headers(&self.queue);
        let jobs = self.queue.jobs().iter().filter(is_over);
        let over: Vec<JobId> = jobs
            .map(|job| job.id)
            .filter(|id| !headers.contains(id))
            .collect();
        for id in over {
            self.change(id, |job| job.state = goes_on(job));
        }
    }

    /// Looks for Firefox anew.
    fn has_firefox_cookies(&mut self) -> bool {
        self.look_for_firefox();
        let profile = self.settings.get().firefox_profile.as_deref();
        self.firefox.has_cookies(profile)
    }

    pub(super) fn look_for_firefox(&mut self) {
        let found = firefox::find_in(&self.firefox_places);
        if found != self.firefox {
            self.firefox = found.clone();
            self.outbox.send(Update::Firefox(found));
        }
    }

    /// Asks for a newer yt-dlp on a thread of its own, since that can take minutes. Without a
    /// `why` it only compares with what is there by now.
    pub(super) fn look_for_newer(&mut self, jobs: Vec<JobId>, used: ToolSet, why: Option<Why>) {
        let tools = Arc::clone(&self.tools);
        let inbox = self.inbox.clone();
        let waiting = jobs.clone();
        if why.is_some() {
            self.joined.get_or_insert_default();
        }
        let look = move || {
            let check = why.map(|why| tools.check(why));
            // An update may have come while the job ran.
            let newer = check == Some(CheckResult::Updated)
                || tools.lease().is_some_and(|lease| *lease != used);
            let _ = inbox.send(Msg::Looked { jobs, newer, check });
        };
        let started = thread::Builder::new().name("tools-job".into()).spawn(look);
        if started.is_err() {
            self.joined = None;
            self.looked(waiting, false, None);
        }
    }

    pub(super) fn looked(&mut self, mut jobs: Vec<JobId>, newer: bool, check: Option<CheckResult>) {
        if let Some(check) = check {
            jobs.extend(self.joined.take().unwrap_or_default());
            let pause = match check {
                CheckResult::Updated => None,
                CheckResult::Same => Some(LOOK_AGAIN),
                CheckResult::Failed(_) => Some(NO_ANSWER),
            };
            self.look_again = pause.map(|pause| Instant::now() + pause);
        }
        let waits = |job: &Job| matches!(job.state, State::Waiting | State::Reading);
        for id in &jobs {
            let attempt = self.attempts.get_mut(id);
            let was_held = attempt.is_some_and(|attempt| std::mem::take(&mut attempt.held));
            if was_held && !newer && self.queue.get(*id).is_some_and(waits) {
                self.change(*id, |job| job.state = State::Failed(Problem::SiteChanged));
            }
        }
    }

    /// The user wants the nightly yt-dlp for a job that failed. It is tried again if there is one.
    pub(super) fn try_nightly(&mut self, id: JobId) {
        let failed = |job: &Job| matches!(job.state, State::Failed(_));
        if self.queue.get(id).is_none_or(|job| !failed(job)) {
            return;
        }
        let mut settings = self.settings.get().clone();
        let used = self.tools.lease().map(|lease| (*lease).clone());
        if settings.channel != Channel::Nightly {
            settings.channel = Channel::Nightly;
            self.settings.set(settings);
            self.settings_changed();
        }
        let videos = groups::videos(&self.queue, id);
        let ids = if videos.is_empty() { vec![id] } else { videos };
        let mut held = Vec::new();
        for id in ids {
            if !self.queue.get(id).is_some_and(failed) {
                continue;
            }
            let attempt = self.attempts.entry(id).or_default();
            attempt.renew();
            attempt.looked = true;
            attempt.held = used.is_some();
            held.push(id);
            self.change(id, |job| job.state = goes_on(job));
        }
        if let Some(used) = used {
            self.look_for_newer(held, used, Some(Why::Asked));
        }
    }
}

/// Which of the two to tell, after a try without the sign-in and one with it that nobody had asked
/// for.
fn clearer(guest: Problem, account: Problem) -> Problem {
    match account {
        Problem::Other(_)
        | Problem::SiteChanged
        | Problem::Stuck
        | Problem::FirefoxMissing
        | Problem::FirefoxBlocked => guest,
        Problem::NeedsSignIn | Problem::CookiesStale if guest == Problem::Private => guest,
        account => account,
    }
}

/// The state in which a job is taken up again: its link is read, or it waits for its turn.
pub(super) fn goes_on(job: &Job) -> State {
    if job.media.is_none() {
        State::Reading
    } else {
        State::Waiting
    }
}
