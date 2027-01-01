//! One run of a program for one job, on a thread of its own. It tells the engine what happens and
//! decides nothing about the job.

mod check;
mod edit;
mod encoder;
mod pace;
mod post;
mod prepare;
mod stream;
mod weigh;
mod whole;
pub(crate) mod work_dir;

use std::ffi::OsString;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::net::Net;
use crate::place::{NOT_MEDIA, Naming, is_media_ending, place_unless};
use crate::process::{Child, Line, Priority};
use crate::queue::{Refused, SavedFile, Step};
use crate::store::{is_held, while_held};
use crate::tools::Lease;
use crate::ytdlp::quick::{self, Reading};
use crate::ytdlp::{
    Barrier, Choice, DownloadSpec, Event, Kind, Media, Problem, SignIn, SubChoice, barrier,
    classify, download_args, probe_args, read_line,
};
use check::{BREAKS_OFF, Facts, Promise, UNPLAYABLE, Verdict, judge};
use pace::Pace;
pub(crate) use post::FileSpec;
use post::{Asked, clearer};
use weigh::Weigher;
use whole::{Bad, Cuts, Fault, inspect, inspect_unjoined};
use work_dir::{Finished, KEPT, Placing};

/// How often a run looks whether it has to stop or has ended.
const TICK: Duration = Duration::from_millis(50);
/// How often the disk is looked at.
const LOOK: Duration = Duration::from_secs(1);
/// Between two messages about progress, so that the window gets at most ten a second.
const PROGRESS: Duration = Duration::from_millis(100);
/// Lines of the error pipe that are kept to find the cause of a failure.
const KEPT_LINES: usize = 400;
/// Before a page or a part that breaks off is fetched again. The first time it is not worth a wait.
const AGAIN: [Duration; 3] = [
    Duration::ZERO,
    Duration::from_secs(3),
    Duration::from_secs(10),
];
const PAGE: &str = "a web page came instead of the video, perhaps the sign-in page of this network";
/// How yt-dlp says it.
const NO_SOUND: &str = "unable to obtain file audio codec";
/// Of an encrypted piece that is not whole.
const UNLOCKED: &str = "must be padded to 16 byte boundary";
const KEY: &str = "Incorrect AES key length";
/// Of an answer without a byte.
const NOTHING: &str = "Did not get any data blocks";
/// How long ffprobe may be silent about a finished file.
const CHECKING: Duration = Duration::from_secs(60);
/// How long an antivirus may hold a temporary file. After that the engine tries again.
const HELD: Duration = Duration::from_millis(500);

/// How long things may take. Tests take short times.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    /// To read what a link holds.
    pub reading: Duration,
    /// The same for the quick way. After that the usual one is tried.
    pub quickly: Duration,
    /// Without any output or growth while downloading.
    pub silence: Duration,
    /// The same while joining or converting.
    pub finishing: Duration,
    /// Before a job tries again without a connection. The last one repeats.
    pub waits: Vec<Duration>,
    /// Free bytes below which nothing is downloaded.
    pub least_free: u64,
    /// Between two questions to a site that watches the account.
    pub between_posts: Duration,
    /// The state files cannot be written, until the user is told.
    pub unwritten: Duration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            reading: Duration::from_secs(180),
            quickly: Duration::from_secs(20),
            silence: Duration::from_secs(90),
            finishing: Duration::from_secs(600),
            waits: [10, 30, 60].map(Duration::from_secs).into(),
            least_free: 100 * 1024 * 1024,
            between_posts: Duration::from_secs(4),
            unwritten: Duration::from_secs(10),
        }
    }
}

pub(crate) enum Work {
    Probe {
        url: String,
        sign_in: SignIn,
        playlist: bool,
        /// There is an account to try if the site wants one.
        has_account: bool,
        work_dir: PathBuf,
    },
    /// One file of a post with pictures.
    File {
        spec: FileSpec,
        net: Arc<Net>,
        target: Target,
    },
    Download {
        spec: DownloadSpec,
        /// What the site told a guest when the link was read, if that still holds.
        reading: Option<Arc<Reading>>,
        target: Target,
        /// What an earlier run came to.
        done: u64,
        total: Option<u64>,
    },
    /// Makes a file of a recording that was cut off.
    Finish {
        work_dir: PathBuf,
        choice: Choice,
        target: Target,
    },
}

/// Where the file goes. Title and id count only if yt-dlp does not tell them.
pub(crate) struct Target {
    pub folder: PathBuf,
    pub title: String,
    pub id: String,
    /// The length that the site tells.
    pub seconds: Option<u64>,
    /// As in `Job`.
    pub refused: Option<Refused>,
    /// As in `DownloadSpec`. For what finishes in this run, see `Finished`.
    pub for_editing: bool,
}

pub(crate) enum News {
    /// The site has given everything, and the download begins.
    Formats {
        title: String,
        format_id: String,
        /// It was asked just now. Else this comes from what was read before.
        is_new: bool,
    },
    Progress {
        done: u64,
        total: Option<u64>,
        speed: Option<f64>,
    },
    Step(Step),
    /// How far the file for editing is, from 0 to 1, and how long the rest takes.
    Prepared {
        share: f64,
        left: Option<Duration>,
    },
    /// It turned out to be on air, so it is begun anew as a recording, without the sign-in.
    Live,
    /// To be kept for the next download of this video. None: what was kept is of no use.
    Reading(Option<Arc<Reading>>),
    /// The post was read again, and its files have new addresses.
    Post(Box<Media>),
    /// Always the last one.
    Ended(End),
}

pub(crate) enum End {
    /// It was told to stop, and all its programs are gone.
    Stopped,
    Read(Box<Media>),
    /// The file is in its place.
    Saved(SavedFile),
    /// A recording has ended without a finished file, but there is something to make one of.
    Cut,
    /// `Problem::Network`, and what is known about it.
    Unreachable(Barrier),
    Failed(Problem),
    /// The download went through, but this is not the video, or not what the site had said. Then it
    /// is told what came. The next run has to begin anew.
    Refused(Problem, Option<Refused>),
}

/// Ends a run from outside.
#[derive(Default)]
pub(crate) struct Stop {
    wanted: AtomicBool,
    skip: AtomicBool,
    child: Mutex<Option<Arc<Child>>>,
}

impl Stop {
    /// Returns at once. The run answers with `End::Stopped`, or with what it had already done.
    pub fn ask(&self) {
        self.wanted.store(true, Ordering::Relaxed);
    }

    /// Ends only the preparing for editing. The run goes on and saves the download.
    pub fn skip(&self) {
        self.skip.store(true, Ordering::Relaxed);
    }

    /// Ends the programs from this thread, for a run that does not answer.
    pub fn force(&self) {
        let child = self.child().clone();
        if let Some(child) = child {
            child.stop();
        }
    }

    fn is_wanted(&self) -> bool {
        self.wanted.load(Ordering::Relaxed)
    }

    fn is_skipped(&self) -> bool {
        self.skip.load(Ordering::Relaxed)
    }

    fn child(&self) -> std::sync::MutexGuard<'_, Option<Arc<Child>>> {
        self.child.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Starts the thread. The lease is given back when the run has ended.
pub(crate) fn start(
    work: Work,
    lease: Lease,
    limits: Limits,
    deno_dir: PathBuf,
    stop: Arc<Stop>,
    tell: impl Fn(News) + Send + 'static,
) -> io::Result<()> {
    let run = move || {
        let run = Run {
            lease,
            limits,
            deno_dir,
            stop,
            tell: &tell,
        };
        let done = catch_unwind(AssertUnwindSafe(|| match work {
            Work::Probe {
                url,
                sign_in,
                playlist,
                has_account,
                work_dir,
            } => run.probe(&url, &sign_in, playlist, has_account, &work_dir),
            Work::File { spec, net, target } => run.take_file(spec, &net, &target),
            Work::Download {
                spec,
                reading,
                target,
                done,
                total,
            } => run.download(spec, reading, target, Weigher::new(done, total)),
            Work::Finish {
                work_dir,
                choice,
                target,
            } => run.finish(&work_dir, choice, target),
        }));
        // Without an answer the job would hang for ever.
        let end = match done {
            Ok(Ok(end)) => end,
            Ok(Err(problem)) => End::Failed(problem),
            Err(_) => End::Failed(Problem::Other("an error in Blinksave itself".into())),
        };
        let end = match end {
            End::Failed(_) | End::Refused(..) | End::Unreachable(_) | End::Cut
                if run.stop.is_wanted() =>
            {
                End::Stopped
            }
            end => end,
        };
        drop(run);
        tell(News::Ended(end));
    };
    thread::Builder::new().name("run".into()).spawn(run)?;
    Ok(())
}

struct Run<'a> {
    lease: Lease,
    limits: Limits,
    /// What Deno keeps between two runs. Otherwise it would lie in a folder of the user.
    deno_dir: PathBuf,
    stop: Arc<Stop>,
    tell: &'a dyn Fn(News),
}

/// How a program came to its end.
enum Exit {
    Code(i32),
    Stopped,
    Skipped,
    Silent,
    DiskFull,
    /// It is on air, and yt-dlp was not told to record it.
    Live,
    /// Something of what came has to be fetched again.
    Bad,
}

/// What came of the quick way to read a video.
enum Quick {
    Read(Box<Media>, Arc<Reading>),
    Ended(End),
    /// It has to be read the usual way.
    No,
}

/// What came of a look at a finished file.
enum Checked {
    /// With the height of its picture.
    Good(Option<u32>),
    Bad(&'static str, Option<Refused>),
    Stopped,
}

/// What yt-dlp told during a download.
struct Heard {
    weigher: Weigher,
    pace: Pace,
    title: String,
    id: String,
    formats: bool,
    format_id: Option<String>,
    progress: bool,
    step: Option<Step>,
    told: Option<Instant>,
    file: Option<PathBuf>,
    errors: Vec<String>,
    /// See `Event::Formats`.
    exact: Option<u64>,
    in_pieces: bool,
    bad: Option<Bad>,
    /// See `inspect`.
    cuts: Cuts,
    /// More bytes are needed than the disk has.
    too_large: bool,
    /// On air, which nobody knew.
    live: bool,
    /// The user's folder, if it is on another drive than the work folder.
    elsewhere: Option<PathBuf>,
}

impl Run<'_> {
    fn probe(
        &self,
        url: &str,
        sign_in: &SignIn,
        playlist: bool,
        has_account: bool,
        dir: &Path,
    ) -> Result<End, Problem> {
        if playlist || !crate::post::is_post(url) {
            return self.probe_video(url, sign_in, playlist, dir);
        }
        match self.ask_post(url, sign_in, dir)? {
            Asked::Post(media) => Ok(End::Read(media)),
            Asked::NoPictures => self.probe_video(url, sign_in, false, dir),
            Asked::Ended(end) => Ok(end),
            // A guest gets less than is there, so the account comes first if there is one.
            Asked::Failed(Problem::NeedsSignIn) if has_account || *sign_in != SignIn::None => {
                Err(Problem::NeedsSignIn)
            }
            Asked::Failed(told) => {
                let video = self.probe_video(url, sign_in, false, dir);
                video.map_err(|problem| clearer(told, problem))
            }
        }
    }

    fn probe_video(
        &self,
        url: &str,
        sign_in: &SignIn,
        playlist: bool,
        dir: &Path,
    ) -> Result<End, Problem> {
        let is_known = *sign_in == SignIn::None && !playlist && quick::video_id(url).is_some();
        if is_known {
            match self.read_quickly(url, dir)? {
                Quick::Read(media, reading) => {
                    (self.tell)(News::Reading(Some(reading)));
                    return Ok(End::Read(media));
                }
                Quick::Ended(end) => return Ok(end),
                Quick::No => {}
            }
        }
        let args = probe_args(&self.lease, url, sign_in, playlist, false);
        let mut answer = String::new();
        let mut errors = Vec::new();
        let started = Instant::now();
        let exit = self.watch(&self.lease.ytdlp, &args, dir, |line| {
            match line {
                Some(Line::Out(text)) => answer.push_str(&text),
                Some(Line::Err(text)) => keep(&mut errors, text),
                None => {}
            }
            (started.elapsed() > self.limits.reading).then_some(Exit::Silent)
        })?;
        match exit {
            Exit::Code(0) => {
                let reading = is_known.then(|| Arc::new(Reading::new(&answer)));
                let media = Media::open(answer)?;
                if quick::is_enough(&media) {
                    (self.tell)(News::Reading(reading));
                }
                Ok(End::Read(Box::new(media)))
            }
            Exit::Code(_) => verdict(&errors),
            Exit::Stopped => Ok(End::Stopped),
            Exit::Silent | Exit::Skipped | Exit::Live | Exit::Bad => Err(Problem::Stuck),
            Exit::DiskFull => Err(Problem::DiskFull),
        }
    }

    /// Reads a video of YouTube the quick way, as a guest. What it gives is less than usual now and
    /// then, and it may stop working any day. So in all doubt the answer is `No`, and the usual way
    /// decides.
    fn read_quickly(&self, url: &str, dir: &Path) -> Result<Quick, Problem> {
        let args = probe_args(&self.lease, url, &SignIn::None, false, true);
        let mut answer = String::new();
        let mut errors = Vec::new();
        let started = Instant::now();
        let exit = self.watch(&self.lease.ytdlp, &args, dir, |line| {
            match line {
                Some(Line::Out(text)) => answer.push_str(&text),
                // It is not worth to wait for the rest.
                Some(Line::Err(text)) if quick::is_doubt(&text) => return Some(Exit::Bad),
                Some(Line::Err(text)) => keep(&mut errors, text),
                None => {}
            }
            (started.elapsed() > self.limits.quickly).then_some(Exit::Silent)
        })?;
        Ok(match exit {
            Exit::Stopped => Quick::Ended(End::Stopped),
            Exit::Code(0) => {
                let reading = Reading::new(&answer);
                match Media::open(answer) {
                    Ok(media) if quick::is_enough(&media) => {
                        Quick::Read(Box::new(media), Arc::new(reading))
                    }
                    _ => Quick::No,
                }
            }
            // Without a connection the usual way would not get through either.
            Exit::Code(_) => match verdict(&errors) {
                Ok(End::Unreachable(barrier @ (Barrier::Line | Barrier::Host))) => {
                    Quick::Ended(End::Unreachable(barrier))
                }
                _ => Quick::No,
            },
            _ => Quick::No,
        })
    }

    fn download(
        &self,
        mut spec: DownloadSpec,
        mut reading: Option<Arc<Reading>>,
        target: Target,
        weigher: Weigher,
    ) -> Result<End, Problem> {
        let dir = spec.work_dir.clone();
        if let Some(file) = Finished::placed(&dir, &spec.choice) {
            return Ok(End::Saved(file));
        }
        if let Some(finished) = Finished::read(&dir, &spec.choice) {
            return self.save(&dir, finished, &spec.choice.subs, &target);
        }
        // Without a format nothing of worth was fetched yet, or something else was chosen since.
        let fresh = spec.format_id.is_none() && !spec.live;
        work_dir::prepare(&dir, fresh).map_err(problem)?;
        if spec.live && work_dir::recording(&dir).is_some() {
            return Ok(End::Cut);
        }
        // Better now than after the whole download.
        std::fs::create_dir_all(&target.folder).map_err(|_| Problem::NoAccess)?;
        let job = dir.file_name().unwrap_or_default().to_string_lossy();
        work_dir::try_folder(&target.folder, &job).map_err(problem)?;
        let elsewhere = work_dir::is_elsewhere(&dir, &target.folder);
        let elsewhere = elsewhere.then(|| target.folder.clone());
        if self.is_full(&dir, 0) || self.is_full(&target.folder, 0) {
            return Err(Problem::DiskFull);
        }

        let mut heard = Heard {
            weigher,
            pace: Pace::default(),
            title: target.title.clone(),
            id: target.id.clone(),
            formats: false,
            format_id: None,
            progress: false,
            step: None,
            told: None,
            file: None,
            errors: Vec::new(),
            exact: None,
            in_pieces: false,
            bad: None,
            cuts: Cuts::default(),
            too_large: false,
            live: false,
            elsewhere,
        };
        let choice = spec.choice.clone();
        let mut began_anew = false;
        // Each with the file it was in.
        let mut faults: Vec<(String, Fault)> = Vec::new();
        let is_known = spec.sign_in == SignIn::None && spec.item.is_none() && !spec.live;
        if fresh && reading.is_none() && is_known && quick::video_id(&spec.url).is_some() {
            // A video of a playlist, or one that was read long ago.
            match self.read_quickly(&spec.url, &dir)? {
                Quick::Read(_, found) => {
                    (self.tell)(News::Reading(Some(found.clone())));
                    reading = Some(found);
                }
                Quick::Ended(end) => return Ok(end),
                Quick::No => {}
            }
        }
        loop {
            if choice.kind == Kind::Audio && !spec.live {
                work_dir::drop_half_converted(&dir, choice.container).map_err(problem)?;
            }
            work_dir::drop_joined(&dir, &mut heard.cuts).map_err(problem)?;
            heard.file = None;
            heard.errors.clear();
            spec.is_read = reading.is_some();
            let mut exit = self.fetch(&spec, reading.as_ref(), &mut heard)?;
            let is_vain = match exit {
                Exit::Code(0) | Exit::Stopped | Exit::Skipped | Exit::DiskFull => false,
                // Without a connection, or without the subtitles, it is as good as before.
                Exit::Code(_) => {
                    heard.step.is_none()
                        && !are_subs_refused(&spec, &heard.errors)
                        && !matches!(
                            verdict(&heard.errors),
                            Ok(End::Unreachable(
                                Barrier::Line | Barrier::Host | Barrier::Short
                            ))
                        )
                }
                Exit::Silent => heard.step.is_none(),
                Exit::Live | Exit::Bad => true,
            };
            if is_vain && reading.take().is_some() {
                // The site may not stand by it any more. What it says now decides.
                (self.tell)(News::Reading(None));
                if work_dir::bytes(&dir) > 0 {
                    // It may have more to offer now, but what is here is of this format.
                    spec.format_id = heard.format_id.take().or(spec.format_id);
                }
                if matches!(exit, Exit::Code(_) | Exit::Silent) {
                    continue;
                }
            }
            let says = |errors: &[String], what: &str| {
                let mut errors = errors.iter().filter(|line| line.starts_with("ERROR:"));
                errors.any(|line| line.contains(what))
            };
            if matches!(exit, Exit::Code(code) if code != 0) && !spec.live {
                if says(&heard.errors, UNLOCKED) {
                    heard.bad = inspect_unjoined(&dir);
                } else if says(&heard.errors, NOTHING) {
                    heard.bad = Some(Bad {
                        fault: Fault::Empty,
                        media: String::new(),
                        files: Vec::new(),
                        all: false,
                    });
                }
                if heard.bad.is_some() {
                    exit = Exit::Bad;
                }
            }
            let cut = spec.live && work_dir::recording(&dir).is_some();
            let failed = match exit {
                Exit::Stopped => return Ok(End::Stopped),
                Exit::Live => {
                    (self.tell)(News::Live);
                    spec.live = true;
                    spec.sign_in = SignIn::None;
                    spec.gentle = false;
                    // What is there was not made to be cut off.
                    work_dir::prepare(&dir, true).map_err(problem)?;
                    heard.weigher = Weigher::new(0, None);
                    continue;
                }
                Exit::Bad => {
                    let Some(bad) = heard.bad.take() else {
                        return Err(Problem::Stuck);
                    };
                    work_dir::drop_bad(&bad).map_err(problem)?;
                    // What is whole stays, also for a later `Retry`.
                    let reason = match bad.fault {
                        Fault::Page => PAGE,
                        Fault::Cut | Fault::Rest => BREAKS_OFF,
                        Fault::Empty => "the server answers with nothing",
                    };
                    let is_same = |(media, _): &&(String, Fault)| *media == bad.media;
                    let before: Vec<Fault> =
                        faults.iter().filter(is_same).map(|(_, f)| *f).collect();
                    let is_vain = bad.all && before.contains(&bad.fault);
                    let Some(wait) = AGAIN.get(before.len()).filter(|_| !is_vain) else {
                        return Err(Problem::Other(reason.into()));
                    };
                    faults.push((bad.media, bad.fault));
                    heard.step = None;
                    if self.is_stopped_within(*wait) {
                        return Ok(End::Stopped);
                    }
                    continue;
                }
                Exit::Code(0) => {
                    let Some(name) = heard.file.as_deref().and_then(|file| whole(file, &dir))
                    else {
                        let nothing = "yt-dlp ended without a file".into();
                        return if cut {
                            Ok(End::Cut)
                        } else {
                            Err(Problem::Other(nothing))
                        };
                    };
                    let name = if is_media_ending(Path::new(&name)) {
                        name
                    } else {
                        match self.name_by_content(&dir, &name)? {
                            Some(name) => name,
                            None if self.stop.wanted.load(Ordering::Relaxed) => {
                                return Ok(End::Stopped);
                            }
                            None => return Err(Problem::Other(NOT_MEDIA.into())),
                        }
                    };
                    if spec.live && choice.kind == Kind::Audio {
                        // A recording is one stream, so the picture is still in it.
                        return Ok(End::Cut);
                    }
                    let promise = Promise {
                        bytes: heard.exact,
                        seconds: target.seconds.filter(|_| !spec.live),
                        whole: choice.kind == Kind::Video,
                        converted: heard.step == Some(Step::Converting),
                        in_pieces: heard.in_pieces,
                        broken: heard.cuts.are_broken(),
                        own_gaps: heard.cuts.are_gaps(),
                    };
                    let height =
                        match self.check(&dir, &name, &promise, spec.live, target.refused)? {
                            Checked::Good(height) => height,
                            Checked::Stopped => return Ok(End::Stopped),
                            Checked::Bad(reason, seen) => {
                                return Ok(End::Refused(Problem::Other(reason.into()), seen));
                            }
                        };
                    let finished = Finished {
                        file: name,
                        title: heard.title,
                        id: heard.id,
                        choice,
                        placing: None,
                        height,
                        for_editing: target.for_editing,
                        prepared: None,
                        prepared_height: None,
                        unprepared: None,
                    };
                    finished.write(&dir).map_err(problem)?;
                    let subs = finished.choice.subs.clone();
                    return self.save(&dir, finished, &subs, &target);
                }
                Exit::Code(_) => {
                    if are_subs_refused(&spec, &heard.errors) {
                        spec.choice.subs.clear();
                        continue;
                    }
                    // What is here is longer than the file, so it is not a part of it.
                    let too_long = |line: &String| line.contains("HTTP Error 416");
                    if !began_anew && !spec.live && heard.errors.iter().any(too_long) {
                        began_anew = true;
                        work_dir::prepare(&dir, true).map_err(problem)?;
                        heard.weigher = Weigher::new(0, None);
                        continue;
                    }
                    let failed = verdict(&heard.errors);
                    let is_page = match &failed {
                        // The site was read before, so this is not its page.
                        Err(Problem::Unsupported) => true,
                        Err(Problem::SiteChanged) => faults.iter().any(|(_, f)| *f == Fault::Page),
                        // To a sign-in page that leads to itself, or a page for a key.
                        Err(Problem::Other(why)) => {
                            why.contains("redirect loop detected") || why.contains(KEY)
                        }
                        _ => false,
                    };
                    // Now also the first address gives it, and perhaps not for long.
                    if is_page && let Some(wait) = AGAIN.get(faults.len()) {
                        faults.push((String::new(), Fault::Page));
                        heard.step = None;
                        if self.is_stopped_within(*wait) {
                            return Ok(End::Stopped);
                        }
                        continue;
                    }
                    let last = heard.errors.iter().rev().find(|l| l.starts_with("ERROR:"));
                    let after = last.filter(|line| {
                        line.starts_with("ERROR: Postprocessing:") || line.contains(UNLOCKED)
                    });
                    match (failed, after) {
                        _ if is_page => Err(Problem::Other(PAGE.into())),
                        (Err(Problem::Other(_)), Some(line))
                            if choice.kind == Kind::Audio && line.contains(NO_SOUND) =>
                        {
                            Err(Problem::Other("this video has no sound".into()))
                        }
                        // Joining the same files again would fail again.
                        (Err(Problem::Other(why)), Some(_)) if !cut => {
                            return Ok(End::Refused(Problem::Other(why), None));
                        }
                        (failed, _) => failed,
                    }
                }
                Exit::Silent | Exit::Skipped => Err(Problem::Stuck),
                Exit::DiskFull => Err(Problem::DiskFull),
            };
            return if cut { Ok(End::Cut) } else { failed };
        }
    }

    /// Waits, and tells whether it was told to stop meanwhile.
    fn is_stopped_within(&self, wait: Duration) -> bool {
        let since = Instant::now();
        while since.elapsed() < wait {
            if self.stop.wanted.load(Ordering::Relaxed) {
                return true;
            }
            thread::sleep(Duration::from_millis(50));
        }
        false
    }

    /// One start of yt-dlp that saves a file into the work folder.
    /// `reading`: it is given this, if the spec says so.
    fn fetch(
        &self,
        spec: &DownloadSpec,
        reading: Option<&Arc<Reading>>,
        heard: &mut Heard,
    ) -> Result<Exit, Problem> {
        let dir = &spec.work_dir;
        let args = download_args(&self.lease, spec);
        let input = reading.map(|reading| reading.json.clone());
        let mut last_sign = Instant::now();
        let mut looked = Instant::now();
        let mut bytes = work_dir::bytes(dir);
        let ytdlp = &self.lease.ytdlp;
        self.watch_at(Priority::Normal, ytdlp, &args, dir, input, |line| {
            if let Some(line) = line {
                last_sign = Instant::now();
                self.hear(line, spec, heard);
                if heard.live {
                    heard.live = false;
                    return Some(Exit::Live);
                }
                if heard.too_large {
                    return Some(Exit::DiskFull);
                }
                if heard.bad.is_some() {
                    return Some(Exit::Bad);
                }
            }
            if looked.elapsed() >= LOOK.min(self.limits.silence / 2) {
                looked = Instant::now();
                let now = work_dir::bytes(dir);
                if now != bytes {
                    bytes = now;
                    last_sign = Instant::now();
                }
                if spec.live && heard.formats {
                    // ffmpeg records, and it says nothing about its progress.
                    (self.tell)(News::Progress {
                        done: bytes,
                        total: None,
                        speed: None,
                    });
                }
                let other = heard.elsewhere.as_deref();
                if self.is_full(dir, 0) || other.is_some_and(|other| self.is_full(other, 0)) {
                    return Some(Exit::DiskFull);
                }
            }
            let limit = match heard.step {
                Some(_) => self.limits.finishing,
                None => self.limits.silence,
            };
            (last_sign.elapsed() > limit).then_some(Exit::Silent)
        })
    }

    fn hear(&self, line: Line, spec: &DownloadSpec, heard: &mut Heard) {
        let event = read_line(&line);
        if let Line::Err(text) = line {
            keep(&mut heard.errors, text);
        }
        match event {
            Some(Event::Live(true)) if !spec.live => heard.live = true,
            Some(Event::Formats {
                id,
                title,
                format_id,
                parts,
                in_pieces,
                exact,
            }) => {
                heard.exact = exact;
                heard.in_pieces = in_pieces;
                let joins = parts.len() > 1;
                heard.weigher.expect(parts);
                let present = work_dir::bytes(&spec.work_dir);
                if let Some(size) = heard.weigher.expected().filter(|_| !spec.live) {
                    // Joining makes a second copy, of formats as of pieces.
                    let copy = if joins || in_pieces { size } else { 0 };
                    let missing = size.saturating_sub(present).saturating_add(copy);
                    let other = heard.elsewhere.as_deref();
                    heard.too_large = self.is_full(&spec.work_dir, missing)
                        || other.is_some_and(|other| self.is_full(other, size));
                }
                if !title.is_empty() {
                    heard.title.clone_from(&title);
                }
                if !id.is_empty() {
                    heard.id = id;
                }
                heard.formats = true;
                heard.format_id = Some(format_id.clone());
                (self.tell)(News::Formats {
                    title,
                    format_id,
                    is_new: !spec.is_read,
                });
            }
            // Before the formats these are subtitles, which are too small to count.
            Some(Event::Progress(progress)) if heard.formats && heard.step.is_none() => {
                heard.progress = true;
                let (done, total) = heard.weigher.take(&progress);
                let speed = (heard.pace).take(&progress.part, progress.speed, Instant::now());
                if progress.finished && !spec.live {
                    heard.bad = inspect(&spec.work_dir, &progress.part, &mut heard.cuts);
                    if heard.bad.is_some() {
                        return;
                    }
                    work_dir::drop_pieces(&spec.work_dir);
                }
                let is_due = heard.told.is_none_or(|told| told.elapsed() >= PROGRESS);
                if !spec.live && (is_due || progress.finished) {
                    heard.told = Some(Instant::now());
                    (self.tell)(News::Progress { done, total, speed });
                }
            }
            Some(Event::Post {
                name,
                started: true,
            }) if heard.formats => {
                let step = match name.as_str() {
                    "Merger" => Some(Step::Joining),
                    "ExtractAudio" => Some(Step::Converting),
                    "SubtitlesConvertor" if heard.progress => Some(Step::Subtitles),
                    name if name.starts_with("Fixup") => Some(match spec.choice.kind {
                        Kind::Video => Step::Joining,
                        Kind::Audio => Step::Converting,
                    }),
                    _ => None,
                };
                if step.is_some() && step != heard.step {
                    heard.step = step;
                    step.map(News::Step).into_iter().for_each(self.tell);
                }
            }
            Some(Event::Done(file)) => heard.file = Some(file),
            _ => {}
        }
    }

    /// Gives a file whose ending says nothing the one that fits what is in it. None if that is not
    /// media, or if it was told to stop.
    fn name_by_content(&self, dir: &Path, name: &str) -> Result<Option<String>, Problem> {
        let question = [&check::KINDS[..], &check::QUESTION].concat();
        let (exit, answer, _) = self.ask(&question, &dir.join(name), dir, CHECKING);
        if !matches!(exit, Ok(Exit::Code(0))) {
            return Ok(None);
        }
        let Some(ending) = Facts::read(&answer).and_then(|facts| facts.ending()) else {
            return Ok(None);
        };
        let new = Path::new(name).with_extension(ending);
        let new = new.to_string_lossy().into_owned();
        while_held(HELD, || std::fs::rename(dir.join(name), dir.join(&new))).map_err(problem)?;
        Ok(Some(new))
    }

    /// Looks at a file with ffprobe. If that cannot be done, the file counts as good. `earlier` is
    /// what came of the last download, if it was refused.
    fn check(
        &self,
        dir: &Path,
        name: &str,
        promise: &Promise,
        is_recording: bool,
        earlier: Option<Refused>,
    ) -> Result<Checked, Problem> {
        let file = dir.join(name);
        let (exit, answer, _) = self.ask(&check::QUESTION, &file, dir, CHECKING);
        let facts = Facts::read(&answer);
        let verdict = match (exit, facts) {
            (Ok(Exit::Stopped), _) => return Ok(Checked::Stopped),
            (Ok(Exit::Code(0)), Some(facts)) => {
                let mut reach = None;
                let mut from = facts.read_from(promise).filter(|_| !is_recording);
                while let Some(start) = from.take() {
                    let near = format!("{start}%");
                    let mut question = check::PACKETS.to_vec();
                    if start > 0.0 {
                        question.extend(["-read_intervals", &near]);
                    }
                    let limit = self.limits.finishing;
                    let (exit, packets, _) = self.ask(&question, &file, dir, limit);
                    match exit {
                        Ok(Exit::Stopped) => return Ok(Checked::Stopped),
                        Ok(Exit::Code(0)) => reach = facts.reach(&packets, start == 0.0),
                        _ => {}
                    }
                    // One of the streams ends before. Where, only the whole file tells.
                    from = (reach.is_none() && start > 0.0).then_some(0.0);
                }
                judge(&facts, reach, work_dir::size(&file).unwrap_or(0), promise)
            }
            // With 1 it says that it cannot read the file. Any other code is its own fault.
            (Ok(Exit::Code(1)), _) => Verdict::Bad(UNPLAYABLE),
            _ => Verdict::Good(None),
        };
        let doubt = match verdict {
            Verdict::Good(height) => return Ok(Checked::Good(height)),
            Verdict::Bad(reason) => return Ok(Checked::Bad(reason, None)),
            Verdict::Doubtful(doubt) => doubt,
        };
        if earlier.is_some_and(|earlier| doubt.is_as(earlier)) {
            // The same twice, so the site is wrong, unless the file breaks off.
            let limit = self.limits.finishing;
            let (exit, _, is_silent) = self.ask(&check::TO_THE_END, &file, dir, limit);
            match exit {
                Ok(Exit::Stopped) => return Ok(Checked::Stopped),
                Ok(Exit::Code(0)) if is_silent => return Ok(Checked::Good(doubt.height)),
                _ => {}
            }
        }
        Ok(Checked::Bad(doubt.reason, Some(doubt.seen)))
    }

    /// Runs ffprobe. Gives its answer, and whether it had no fault to tell.
    fn ask(
        &self,
        question: &[&str],
        file: &Path,
        dir: &Path,
        limit: Duration,
    ) -> (Result<Exit, Problem>, String, bool) {
        let mut answer = String::new();
        let (exit, is_silent) = self.ask_lines(question, file, dir, limit, |line| {
            answer.push_str(line);
            answer.push('\n');
        });
        (exit, answer, is_silent)
    }

    /// The same for a long answer: `take` gets each line of it.
    fn ask_lines(
        &self,
        question: &[&str],
        file: &Path,
        dir: &Path,
        limit: Duration,
        mut take: impl FnMut(&str),
    ) -> (Result<Exit, Problem>, bool) {
        let mut args: Vec<OsString> = question.iter().map(Into::into).collect();
        args.push(file.into());
        let ffprobe = self.lease.ffmpeg_dir.join("ffprobe.exe");
        let mut is_silent = true;
        let mut last_sign = Instant::now();
        let exit = self.watch(&ffprobe, &args, dir, |line| {
            if line.is_some() {
                last_sign = Instant::now();
            }
            match line {
                Some(Line::Out(text)) => take(&text),
                Some(Line::Err(text)) => is_silent &= text.trim().is_empty(),
                None => {}
            }
            if self.stop.is_skipped() {
                // Only a file for editing is looked into after this.
                return Some(Exit::Skipped);
            }
            (last_sign.elapsed() > limit).then_some(Exit::Silent)
        });
        (exit, is_silent)
    }

    fn finish(&self, dir: &Path, choice: Choice, target: Target) -> Result<End, Problem> {
        if let Some(file) = Finished::placed(dir, &choice) {
            return Ok(End::Saved(file));
        }
        // A recording has no subtitles, so none are missing.
        if let Some(finished) = Finished::read(dir, &choice) {
            return self.save(dir, finished, &[], &target);
        }
        let Some(recording) = work_dir::recording(dir) else {
            return Err(Problem::Other("nothing was recorded".into()));
        };
        let kept = dir.join(KEPT);
        let mut args: Vec<OsString> = ["-nostdin", "-y", "-i"].map(Into::into).into();
        args.push(recording.into());
        args.extend(["-c", "copy"].map(Into::into));
        if choice.kind == Kind::Audio {
            args.push("-vn".into());
        }
        args.push(kept.clone().into());

        let mut errors = Vec::new();
        let mut last_sign = Instant::now();
        let mut looked = Instant::now();
        let mut bytes = 0;
        let ffmpeg = self.lease.ffmpeg_dir.join("ffmpeg.exe");
        let exit = self.watch(&ffmpeg, &args, dir, |line| {
            if let Some(Line::Err(text)) = line {
                keep(&mut errors, text);
            }
            if looked.elapsed() >= LOOK {
                looked = Instant::now();
                let now = work_dir::size(&kept).unwrap_or(0);
                if now != bytes {
                    bytes = now;
                    last_sign = Instant::now();
                }
            }
            (last_sign.elapsed() > self.limits.finishing).then_some(Exit::Silent)
        })?;
        match exit {
            Exit::Code(0) if work_dir::size(&kept).is_some_and(|size| size > 0) => {
                let promise = Promise {
                    bytes: None,
                    seconds: None,
                    whole: true,
                    converted: true,
                    in_pieces: false,
                    broken: false,
                    own_gaps: false,
                };
                // What was recorded cannot be fetched again, so it is kept as it is.
                let height = match self.check(dir, KEPT, &promise, true, None)? {
                    Checked::Good(height) => height,
                    Checked::Bad(..) => None,
                    Checked::Stopped => return Ok(End::Stopped),
                };
                let finished = Finished {
                    height,
                    file: KEPT.into(),
                    title: target.title.clone(),
                    id: target.id.clone(),
                    choice,
                    placing: None,
                    for_editing: target.for_editing,
                    prepared: None,
                    prepared_height: None,
                    unprepared: None,
                };
                finished.write(dir).map_err(problem)?;
                self.save(dir, finished, &[], &target)
            }
            Exit::Stopped => Ok(End::Stopped),
            Exit::Code(_) => Err(match classify(&errors) {
                Problem::DiskFull => Problem::DiskFull,
                _ => Problem::Other("ffmpeg could not close the recording".into()),
            }),
            Exit::Silent | Exit::Skipped | Exit::Live | Exit::Bad => Err(Problem::Stuck),
            Exit::DiskFull => Err(Problem::DiskFull),
        }
    }

    /// Prepares a whole download for editing if it has to be, and puts it in its place.
    fn save(
        &self,
        dir: &Path,
        mut finished: Finished,
        chosen: &[SubChoice],
        target: &Target,
    ) -> Result<End, Problem> {
        if !self.prepare(dir, &mut finished, target) {
            return Ok(End::Stopped);
        }
        let choice = finished.choice.clone();
        let ended = self.put(dir, finished, chosen, &target.folder);
        // Read again, since the subtitles may be in their place already.
        let full = matches!(ended, Err(Problem::DiskFull)).then(|| Finished::read(dir, &choice));
        let Some(finished) = full.flatten() else {
            return ended;
        };
        let Some(plain) = finished.plain(dir) else {
            return ended;
        };
        let ended = self.put(dir, plain, chosen, &target.folder);
        if !matches!(ended, Ok(End::Saved(_))) {
            // There may be room for it the next time.
            let _ = finished.write(dir);
        }
        ended
    }

    /// Gives a whole file its final name. Only this makes a job `Saved`.
    fn put(
        &self,
        dir: &Path,
        mut finished: Finished,
        chosen: &[SubChoice],
        folder: &Path,
    ) -> Result<End, Problem> {
        let file = dir.join(finished.best());
        let subs = work_dir::subtitles(dir);
        let is_missing = |lang: &String| !subs.iter().any(|(there, _)| there == lang);
        let mut chosen = chosen.iter().map(|sub| &sub.lang);
        let without_subs = match &finished.placing {
            // An earlier try may have moved the subtitles already.
            Some(placing) => placing.without_subs,
            None => chosen.any(|lang| lang != "live_chat" && is_missing(lang)),
        };
        let (title, id) = (finished.title.clone(), finished.id.clone());
        let naming = if finished.for_editing {
            Naming::Simple { title: &title }
        } else {
            Naming::Full {
                title: &title,
                id: &id,
            }
        };
        let (height, unprepared) = (finished.best_height(), finished.unprepared.clone());
        let mut before = |from: &Path, to: &Path| {
            finished.placing = Some(Placing {
                from: from.into(),
                to: to.into(),
                bytes: work_dir::size(from).unwrap_or(0),
                without_subs,
            });
            finished.write(dir)
        };
        let path = place_unless(&self.stop.wanted, &file, &subs, folder, naming, &mut before);
        let path = match path {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => return Ok(End::Stopped),
            path => path.map_err(problem)?,
        };
        let bytes = work_dir::size(&path).filter(|bytes| *bytes > 0);
        let bytes = bytes.ok_or_else(|| Problem::Other("the saved file is gone".into()))?;
        Ok(End::Saved(SavedFile {
            path,
            bytes,
            without_subs,
            height,
            unprepared,
        }))
    }

    /// Runs a program to its end. `step` gets each line, and a None now and then; what it returns
    /// ends the program. Its temporary files lie in the work folder and are deleted in the end.
    fn watch(
        &self,
        exe: &Path,
        args: &[OsString],
        dir: &Path,
        step: impl FnMut(Option<Line>) -> Option<Exit>,
    ) -> Result<Exit, Problem> {
        self.watch_at(Priority::Normal, exe, args, dir, None, step)
    }

    fn watch_at(
        &self,
        priority: Priority,
        exe: &Path,
        args: &[OsString],
        dir: &Path,
        input: Option<Arc<str>>,
        mut step: impl FnMut(Option<Line>) -> Option<Exit>,
    ) -> Result<Exit, Problem> {
        let (send, lines) = mpsc::channel();
        let temp = work_dir::make_temp(dir).map_err(problem)?;
        let _temp = Temp(dir);
        // Python looks at `TMPDIR` first.
        let mut env = ["TMPDIR", "TEMP", "TMP"]
            .map(|name| (name, temp.as_os_str()))
            .to_vec();
        env.push(("DENO_DIR", self.deno_dir.as_os_str()));
        let child = Child::start_at(priority, exe, args, &env, input, move |line| {
            // Fails only when the run is over.
            let _ = send.send(line);
        });
        let child = Arc::new(child.map_err(|error| {
            let name = exe.file_name().unwrap_or_default().to_string_lossy();
            Problem::Other(format!("{name} does not start ({error})"))
        })?);
        *self.stop.child() = Some(child.clone());
        let exit = loop {
            let line = match lines.recv_timeout(TICK) {
                Ok(line) => Some(line),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => {
                    // Both pipes are closed, so only the end of the process is left.
                    child.wait(TICK);
                    None
                }
            };
            let is_idle = line.is_none();
            let early = if self.stop.is_wanted() {
                Some(Exit::Stopped)
            } else {
                step(line)
            };
            if let Some(exit) = early {
                child.stop();
                break exit;
            }
            // After this every line is in the channel.
            if is_idle && let Some(code) = child.wait(Duration::ZERO) {
                let early = lines.try_iter().find_map(|line| step(Some(line)));
                break early.unwrap_or(Exit::Code(code));
            }
        };
        // What it left running would hold the temporary files.
        child.stop();
        *self.stop.child() = None;
        Ok(exit)
    }

    /// Whether so many bytes and the reserve do not fit on the disk.
    fn is_full(&self, dir: &Path, bytes: u64) -> bool {
        let needed = bytes.saturating_add(self.limits.least_free);
        work_dir::free_space(dir).is_some_and(|free| free < needed)
    }
}

/// Deletes the temporary files of a program at the end of its run, however that ends.
struct Temp<'a>(&'a Path);

impl Drop for Temp<'_> {
    fn drop(&mut self) {
        let started = Instant::now();
        while work_dir::drop_temp(self.0).is_err() && started.elapsed() < HELD {
            thread::sleep(TICK);
        }
    }
}

/// The site gives the video, but not the subtitles that were asked for.
fn are_subs_refused(spec: &DownloadSpec, errors: &[String]) -> bool {
    let refused = |line: &String| {
        line.starts_with("ERROR:") && line.contains("Unable to download video subtitles")
    };
    !spec.choice.subs.is_empty() && errors.iter().any(refused)
}

/// What the error pipe says about a run that has failed.
fn verdict(errors: &[String]) -> Result<End, Problem> {
    match classify(errors) {
        Problem::Network => Ok(End::Unreachable(barrier(errors))),
        problem => Err(problem),
    }
}

/// The name of the finished file, if it lies in the work folder and holds something.
fn whole(file: &Path, dir: &Path) -> Option<String> {
    let inside = file.parent()?.canonicalize().ok()? == dir.canonicalize().ok()?;
    let holds = work_dir::size(file).is_some_and(|size| size > 0);
    let name = file.file_name()?.to_str()?;
    (inside && holds).then(|| name.to_owned())
}

fn keep(lines: &mut Vec<String>, line: String) {
    if lines.len() >= KEPT_LINES {
        // The first ones hold the warnings, the last ones the error.
        lines.remove(KEPT_LINES / 2);
    }
    lines.push(line);
}

fn problem(error: io::Error) -> Problem {
    match error.kind() {
        io::ErrorKind::StorageFull => Problem::DiskFull,
        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound => Problem::NoAccess,
        _ if is_held(&error) => Problem::NoAccess,
        _ => Problem::Other(error.to_string()),
    }
}
