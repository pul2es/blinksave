//! Which job runs next, and with which sign-in.

use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use super::groups;
use super::{Core, Msg, Run, RunKind};
use crate::queue::{Job, JobId, State};
use crate::runner::{self, Stop, Target, Work};
use crate::settings::FirefoxMode;
use crate::ytdlp::quick::{self, Reading, is_youtube};
use crate::ytdlp::{DownloadSpec, Kind, Problem, SignIn};

/// Links that are read at the same time.
const READING: usize = 3;
/// The tools tell when they are there. Should one vanish without a word, it is seen after this.
const ASK_AGAIN: Duration = Duration::from_secs(5);

impl Core {
    /// Starts what may start now.
    pub(super) fn schedule(&mut self) {
        if (self.no_tools).is_some_and(|since| since.elapsed() < ASK_AGAIN) {
            return;
        }
        for (id, kind, sign_in, gentle) in self.next_runs() {
            let Some(lease) = self.tools.lease() else {
                self.no_tools = Some(Instant::now());
                return;
            };
            self.no_tools = None;
            let Some(job) = self.queue.get(id) else {
                continue;
            };
            let set = (*lease).clone();
            let done = job.done;
            let work = self.work(job, kind, &sign_in, gentle);
            let stop = Arc::new(Stop::default());
            let inbox = self.inbox.clone();
            // Fails only when the engine has ended.
            let tell = move |news| drop(inbox.send(Msg::News(id, news)));
            let limits = self.limits.clone();
            let deno_dir = self.deno_dir.clone();
            if let Err(error) = runner::start(work, lease, limits, deno_dir, stop.clone(), tell) {
                let problem = Problem::Other(error.to_string());
                self.change(id, |job| job.state = State::Failed(problem));
                continue;
            }
            let run = Run {
                kind,
                stop,
                sign_in,
                gentle,
                tools: set,
                done,
                after: None,
            };
            self.runs.insert(id, run);
            match kind {
                RunKind::Probe => self.fetch_preview(id),
                RunKind::Download => self.change(id, |job| job.state = State::Starting),
                RunKind::Finish => {}
            }
        }
    }

    fn next_runs(&self) -> Vec<(JobId, RunKind, SignIn, bool)> {
        let running = |kind| self.runs.values().filter(|run| run.kind == kind).count();
        let mut reading = running(RunKind::Probe);
        let mut downloading = running(RunKind::Download);
        // Each may have a film to encode, and one of those takes the whole computer.
        let one_finishes = self.settings.get().prepare_for_editing;
        let mut finishing = running(RunKind::Finish) > 0;
        // Jobs that show one account to YouTube go one after the other.
        let mut account_busy = self.runs.values().any(|run| run.gentle);
        let at_once = self.settings.get().at_once as usize;
        let headers = groups::headers(&self.queue);
        let mut next = Vec::new();
        for job in self.queue.jobs() {
            let attempt = self.attempts.get(&job.id);
            // A stopped run that has not answered yet still uses the work folder.
            let busy = self.runs.contains_key(&job.id) || attempt.is_some_and(|a| a.held);
            if busy || headers.contains(&job.id) {
                continue;
            }
            let urgent = attempt.is_some_and(|attempt| attempt.urgent);
            let kind = match job.state {
                State::Finishing(_) if one_finishes && finishing => continue,
                State::Finishing(_) => RunKind::Finish,
                State::Reading if reading < READING => RunKind::Probe,
                State::Waiting if downloading < at_once || urgent => RunKind::Download,
                _ => continue,
            };
            let sign_in = match kind {
                RunKind::Finish => SignIn::None,
                // A recording gives ffmpeg the cookies on its command line, where every program can
                // read them. So they are used only if the site has asked just now.
                RunKind::Download if job.is_live() && !attempt.is_some_and(|a| a.firefox) => {
                    SignIn::None
                }
                RunKind::Probe | RunKind::Download => self.sign_in_for(job),
            };
            let gentle = sign_in != SignIn::None && is_youtube(&job.url);
            if gentle && account_busy {
                continue;
            }
            account_busy |= gentle;
            match kind {
                RunKind::Probe => reading += 1,
                RunKind::Download => downloading += 1,
                RunKind::Finish => finishing = true,
            }
            next.push((job.id, kind, sign_in, gentle));
        }
        next
    }

    fn work(&self, job: &Job, kind: RunKind, sign_in: &SignIn, gentle: bool) -> Work {
        let media = job.media.as_ref();
        let for_editing = self.settings.get().prepare_for_editing;
        let target = Target {
            folder: job.folder.clone(),
            title: media.map(|media| media.title.clone()).unwrap_or_default(),
            id: media.map(|media| media.id.clone()).unwrap_or_default(),
            seconds: media.and_then(|media| media.seconds),
            refused: job.refused,
            for_editing,
        };
        let work_dir = self.work_dir(job.id);
        let mut choice = job.choice.clone();
        if choice.kind == Kind::Audio {
            // They may be left from when it was a video, and the window does not show them.
            choice.subs.clear();
        }
        match kind {
            RunKind::Probe => Work::Probe {
                url: job.url.clone(),
                sign_in: sign_in.clone(),
                playlist: self.attempts.get(&job.id).is_some_and(|a| a.whole),
                work_dir,
            },
            RunKind::Download => Work::Download {
                spec: DownloadSpec {
                    url: job.url.clone(),
                    item: job.item,
                    choice,
                    sign_in: sign_in.clone(),
                    work_dir,
                    format_id: job.format_id.clone(),
                    live: job.is_live(),
                    fits_mp4: media.is_some_and(|media| media.fits_mp4(job.choice.height)),
                    gentle,
                    for_editing,
                    is_read: false,
                },
                reading: self.reading_for(job, sign_in),
                target,
                done: job.done,
                total: job.total,
            },
            RunKind::Finish => Work::Finish {
                work_dir,
                choice,
                target,
            },
        }
    }

    /// What the site has told about it, if it can be used for a download.
    fn reading_for(&self, job: &Job, sign_in: &SignIn) -> Option<Arc<Reading>> {
        let is_usable = *sign_in == SignIn::None && !job.is_live();
        let reading = self.readings.get(&job.id).filter(|_| is_usable)?;
        reading.is_fresh().then(|| reading.clone())
    }

    /// The title and the picture of a video of YouTube, which are there long before the rest. If
    /// they do not come, nothing is lost.
    fn fetch_preview(&self, id: JobId) {
        let is_whole = self.attempts.get(&id).is_some_and(|a| a.whole);
        let fits = |job: &&Job| job.early_title.is_none() && !is_whole;
        let Some(job) = self.queue.get(id).filter(fits) else {
            return;
        };
        let Some(video) = quick::video_id(&job.url) else {
            return;
        };
        if let Some(thumbs) = self.thumbs.as_ref().filter(|_| job.thumb.is_none()) {
            let url = quick::picture_address(&self.pictures, video);
            thumbs.fetch(id, url, thumbs.path(&job.url, job.item));
        }
        let url = quick::title_address(&self.youtube, video);
        let (net, inbox) = (self.net.clone(), self.inbox.clone());
        let ask = move || {
            let title = net.text(&url).ok().and_then(|text| quick::title(&text));
            if let Some(title) = title {
                let _ = inbox.send(Msg::Title(id, title));
            }
        };
        let _ = thread::Builder::new().name("title".into()).spawn(ask);
    }

    pub(super) fn work_dir(&self, id: JobId) -> PathBuf {
        self.jobs_dir.join(id.0.to_string())
    }

    fn sign_in_for(&self, job: &Job) -> SignIn {
        let settings = self.settings.get();
        let profile = &settings.firefox_profile;
        let wanted = match settings.firefox {
            FirefoxMode::Never => return SignIn::None,
            FirefoxMode::Always => self.firefox.has_cookies(profile.as_deref()),
            FirefoxMode::WhenNeeded => false,
        };
        let asked = self.attempts.get(&job.id).is_some_and(|a| a.firefox);
        match &job.sign_in {
            // That it needs Firefox is kept, but the profile is the one chosen now.
            SignIn::None if !wanted && !asked => SignIn::None,
            SignIn::None | SignIn::Firefox { .. } => SignIn::Firefox {
                profile: profile.clone(),
            },
        }
    }
}
