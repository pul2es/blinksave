//! yt-dlp, ffmpeg and Deno: they are fetched, checked, updated and lent to the jobs.
//!
//! Each version has a folder of its own, `<tool>\<version>\`, and nothing is written over it.
//! `active.json` names the ones in use.

mod active;
mod install;
mod rhythm;
mod source;

use std::io;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use async_channel::Sender;
use serde::{Deserialize, Serialize};

use crate::net::{Net, NetError};
use crate::ytdlp::ToolSet;
use active::Active;
use install::Place;
use rhythm::{Bell, Failures, Look, NetworkWatch};
use source::Release;

pub use source::Sources;

/// Between two messages about the bytes of a download.
const PROGRESS: Duration = Duration::from_millis(100);
/// A new network needs a moment before names are found in it.
const SETTLE: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    YtDlp,
    Ffmpeg,
    Deno,
}

impl Tool {
    pub const ALL: [Tool; 3] = [Tool::YtDlp, Tool::Deno, Tool::Ffmpeg];

    pub fn name(self) -> &'static str {
        match self {
            Tool::YtDlp => "yt-dlp",
            Tool::Ffmpeg => "ffmpeg",
            Tool::Deno => "Deno",
        }
    }

    fn folder(self) -> &'static str {
        match self {
            Tool::YtDlp => "yt-dlp",
            Tool::Ffmpeg => "ffmpeg",
            Tool::Deno => "deno",
        }
    }

    fn programs(self) -> &'static [&'static str] {
        match self {
            Tool::YtDlp => &["yt-dlp.exe"],
            Tool::Ffmpeg => &["ffmpeg.exe", "ffprobe.exe"],
            Tool::Deno => &["deno.exe"],
        }
    }

    fn is_whole(self, folder: &Path) -> bool {
        self.programs()
            .iter()
            .all(|program| folder.join(program).is_file())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Channel {
    #[default]
    Stable,
    Nightly,
}

/// Why the tools are looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Start,
    Timer,
    /// The user wants it, also when automatic updates are off.
    Asked,
    /// A job failed in a way that an old yt-dlp explains.
    JobFailed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckResult {
    Same,
    /// The next lease is another one than before the call.
    Updated,
    /// A whole sentence for the user.
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolEvent {
    /// Something in it changed.
    Status(Vec<ToolStatus>),
    /// All three are there, and the next lease gives a new set.
    NewSet,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolStatus {
    pub tool: Tool,
    /// None: it is missing.
    pub version: Option<String>,
    /// The last check that worked.
    pub checked: Option<SystemTime>,
    pub busy: Option<Busy>,
    /// A whole sentence for the user.
    pub problem: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Busy {
    Fetching {
        done: u64,
        total: Option<u64>,
    },
    /// Unpacked and started for the first time.
    Installing,
}

/// The programs for one job, the same from its start to its end. They stay on the disk until it is
/// dropped, whatever is installed in the meantime.
pub struct Lease(Arc<Lent>);

struct Lent {
    set: ToolSet,
    folders: [(Tool, String); 3],
}

impl Deref for Lease {
    type Target = ToolSet;

    fn deref(&self) -> &ToolSet {
        &self.0.set
    }
}

/// Why a tool was not installed. The texts are reasons, to be put behind "Couldn't ...: ".
enum Trouble {
    /// The archive is not the one the publisher's checksum is for.
    Mismatch,
    /// Says nothing about the version, so it is tried again.
    Later(String),
    /// The version is no good and is not tried again.
    Bad(String),
}

pub struct Tools {
    dir: PathBuf,
    net: Arc<Net>,
    sources: Sources,
    events: Sender<ToolEvent>,
    /// Held during a check, so that there is one at a time.
    checking: Mutex<()>,
    state: Mutex<State>,
    bell: Arc<Bell>,
    stop: AtomicBool,
}

struct State {
    active: Active,
    channel: Channel,
    automatic: bool,
    lent: Vec<Weak<Lent>>,
    now: Vec<Now>,
    failures: Failures,
}

/// What is true of a tool until the app closes.
struct Now {
    tool: Tool,
    busy: Option<Busy>,
    problem: Option<String>,
    /// The last check failed, or another channel was chosen since.
    again: bool,
}

impl State {
    fn now(&mut self, tool: Tool) -> Option<&mut Now> {
        self.now.iter_mut().find(|now| now.tool == tool)
    }

    fn looks(&self, dir: &Path) -> Vec<(Tool, Look)> {
        let look = |now: &Now| {
            let version = self.active.of(now.tool);
            let folder = version.folder(now.tool, dir);
            let look = Look {
                missing: folder.is_none(),
                again: now.again,
                checked: version.checked().unwrap_or(SystemTime::UNIX_EPOCH),
                made: folder
                    .and_then(|folder| install::made(&folder))
                    .unwrap_or(SystemTime::UNIX_EPOCH),
            };
            (now.tool, look)
        };
        self.now.iter().map(look).collect()
    }

    fn folders(&self) -> [Option<String>; 3] {
        Tool::ALL.map(|tool| self.active.of(tool).active.clone())
    }
}

impl Tools {
    /// `dir` is the folder of the tools. Nothing is fetched before `check` or `keep_current`.
    /// The sender must belong to an unbounded channel, or events get lost.
    pub fn open(
        dir: PathBuf,
        net: Arc<Net>,
        sources: Sources,
        events: Sender<ToolEvent>,
    ) -> Arc<Tools> {
        let idle = |tool| Now {
            tool,
            busy: None,
            problem: None,
            again: false,
        };
        let state = State {
            active: Active::load(&dir),
            channel: Channel::default(),
            automatic: true,
            lent: Vec::new(),
            now: Tool::ALL.map(idle).into(),
            failures: Failures::default(),
        };
        Arc::new(Tools {
            dir,
            net,
            sources,
            events,
            checking: Mutex::default(),
            state: Mutex::new(state),
            bell: Arc::default(),
            stop: AtomicBool::new(false),
        })
    }

    /// Starts the thread that checks now and then again and again. To be called once, after
    /// `set_channel` and `set_automatic`.
    pub fn keep_current(self: &Arc<Self>) -> io::Result<()> {
        let tools = Arc::downgrade(self);
        let bell = self.bell.clone();
        thread::Builder::new()
            .name("tools".into())
            .spawn(move || run(&tools, &bell))?;
        Ok(())
    }

    /// Ends the thread and what it does. From here on nothing is installed and `active.json` is
    /// not written.
    pub fn close(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.bell.close();
        // A write that has begun is waited for.
        drop(self.state());
    }

    /// The programs for a job, or None until all three are there.
    pub fn lease(&self) -> Option<Lease> {
        let lease = self.lend();
        if lease.is_none() {
            // A tool can vanish between two checks, for example into an antivirus.
            self.bell.settings();
        }
        lease
    }

    fn lend(&self) -> Option<Lease> {
        let mut state = self.state();
        let mut folder = |tool: Tool| {
            let version = state.active.of_mut(tool);
            version.mend(tool, &self.dir);
            Some((version.folder(tool, &self.dir)?, version.active.clone()?))
        };
        let (ytdlp, ytdlp_name) = folder(Tool::YtDlp)?;
        let (ffmpeg, ffmpeg_name) = folder(Tool::Ffmpeg)?;
        let (deno, deno_name) = folder(Tool::Deno)?;
        let lent = Arc::new(Lent {
            set: ToolSet {
                ytdlp: ytdlp.join("yt-dlp.exe"),
                ffmpeg_dir: ffmpeg,
                deno: deno.join("deno.exe"),
            },
            folders: [
                (Tool::YtDlp, ytdlp_name),
                (Tool::Ffmpeg, ffmpeg_name),
                (Tool::Deno, deno_name),
            ],
        });
        state.lent.retain(|lent| lent.strong_count() > 0);
        state.lent.push(Arc::downgrade(&lent));
        Some(Lease(lent))
    }

    /// Looks for newer versions and installs them. It blocks, also while another check runs.
    pub fn check(&self, why: Why) -> CheckResult {
        // Taken before the wait: what another check installs meanwhile is new to this caller.
        let before = self.state().folders();
        let _one = lock(&self.checking);
        let mut failed = None;
        for tool in Tool::ALL {
            // Asked again for each tool, because the ones before it can take minutes.
            let wanted = {
                let state = self.state();
                let mut looks = state.looks(&self.dir).into_iter();
                let look = looks.find(|(other, _)| *other == tool);
                look.is_some_and(|(_, look)| {
                    look.is_wanted(tool, why, state.automatic, SystemTime::now())
                })
            };
            if wanted && let Err(problem) = self.renew(tool, false) {
                failed.get_or_insert(problem);
            }
        }
        self.finish(why);
        let state = self.state();
        let usable = !is_any_missing(&state.looks(&self.dir));
        // If the jobs can go on, an update counts more than a tool that failed. `status` tells
        // about that one.
        if usable && state.folders() != before {
            CheckResult::Updated
        } else {
            failed.map_or(CheckResult::Same, CheckResult::Failed)
        }
    }

    /// Fetches all three anew, also versions that did not start before. The present ones stay in
    /// use until their successors work.
    pub fn repair(&self) -> CheckResult {
        let _one = lock(&self.checking);
        let mut failed = None;
        for tool in Tool::ALL {
            self.state().active.of_mut(tool).bad.clear();
            if let Err(problem) = self.renew(tool, true) {
                failed.get_or_insert(problem);
            }
        }
        self.finish(Why::Asked);
        failed.map_or(CheckResult::Updated, CheckResult::Failed)
    }

    /// Where yt-dlp comes from. The next check brings the newest one from there, even if it is
    /// older than the present one.
    pub fn set_channel(&self, channel: Channel) {
        let mut state = self.state();
        if state.channel != channel {
            state.channel = channel;
            if let Some(now) = state.now(Tool::YtDlp) {
                now.again = true;
            }
            self.bell.settings();
        }
    }

    /// Off: only a missing tool is fetched, unless the user asks.
    pub fn set_automatic(&self, on: bool) {
        self.state().automatic = on;
        self.bell.settings();
    }

    pub fn status(&self) -> Vec<ToolStatus> {
        self.status_of(&self.state())
    }

    fn status_of(&self, state: &State) -> Vec<ToolStatus> {
        let status = |now: &Now| {
            let version = state.active.of(now.tool);
            let there = version.folder(now.tool, &self.dir).is_some();
            let name = version.active.as_deref().filter(|_| there);
            ToolStatus {
                tool: now.tool,
                version: name.map(|name| install::version_of(name).into()),
                checked: version.checked(),
                busy: now.busy,
                problem: now.problem.clone(),
            }
        };
        state.now.iter().map(status).collect()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    fn is_closed(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Changes what is shown of a tool, and tells it.
    fn show(&self, tool: Tool, change: impl FnOnce(&mut Now)) {
        let mut state = self.state();
        if let Some(now) = state.now(tool) {
            change(now);
        }
        let status = self.status_of(&state);
        // Fails only when nobody listens any more.
        let _ = self.events.try_send(ToolEvent::Status(status));
    }

    fn save(&self, state: &State) -> io::Result<()> {
        if self.is_closed() {
            return Err(io::Error::other("the app is closing"));
        }
        state.active.save(&self.dir)
    }

    /// Brings one tool to the newest version. The error is a whole sentence.
    fn renew(&self, tool: Tool, anew: bool) -> Result<(), String> {
        let missing = {
            let state = self.state();
            state.active.of(tool).folder(tool, &self.dir).is_none()
        };
        // The same name can hold another archive a moment later, when ffmpeg is built, and a
        // download that went on from an old part can be damaged. Both are cured by a new try.
        let done = match self.try_renew(tool, anew) {
            Err(Trouble::Mismatch) => self.try_renew(tool, anew),
            done => done,
        };
        let (problem, again) = match done {
            Ok(()) => (None, false),
            Err(Trouble::Bad(reason)) => (Some(reason), false),
            Err(Trouble::Later(reason)) => (Some(reason), true),
            Err(Trouble::Mismatch) => {
                let reason = "the download does not match its checksum";
                (Some(reason.to_owned()), true)
            }
        };
        let verb = if missing { "get" } else { "update" };
        let problem = problem.map(|reason| format!("Couldn't {verb} {}: {reason}", tool.name()));
        if !again {
            let mut state = self.state();
            state.active.of_mut(tool).set_checked(SystemTime::now());
            // Without the time on disk the next start only checks once more.
            let _ = self.save(&state);
        }
        self.show(tool, |now| {
            now.busy = None;
            now.again = again;
            now.problem.clone_from(&problem);
        });
        problem.map_or(Ok(()), Err)
    }

    fn try_renew(&self, tool: Tool, anew: bool) -> Result<(), Trouble> {
        if self.is_closed() {
            return Err(NetError::Stopped.into());
        }
        let channel = self.state().channel;
        let mut release = Release::latest(&self.net, &self.sources, tool, channel)?;
        let folder = self.dir.join(tool.folder());
        if !anew {
            let version = self.state().active.of(tool).clone();
            let present = version.folder(tool, &self.dir).and(version.active);
            if present.is_some_and(|name| install::version_of(&name) == release.version) {
                return Ok(());
            }
            if version.bad.contains(&release.version) {
                let version = &release.version;
                return Err(Trouble::Bad(format!(
                    "version {version} does not start on this computer"
                )));
            }
            // Left from before, as when the user goes back to the stable channel.
            if tool.is_whole(&folder.join(&release.version)) {
                return self.switch(tool, release.version, None);
            }
        }

        let sha256 = release.checksum(&self.net, tool)?;
        let place = Place {
            net: &self.net,
            tool,
            folder: &folder,
            stop: &self.stop,
        };
        let mut told: Option<Instant> = None;
        let seen = |done, total: Option<u64>| {
            let all = total == Some(done);
            if all || told.is_none_or(|told| told.elapsed() >= PROGRESS) {
                told = Some(Instant::now());
                let busy = if all {
                    Busy::Installing
                } else {
                    Busy::Fetching { done, total }
                };
                self.show(tool, |now| now.busy = Some(busy));
            }
        };
        match place.install(&release, &sha256, seen) {
            Ok(name) => self.switch(tool, name, anew.then_some(&place)),
            Err(trouble) => {
                if let Trouble::Bad(_) = trouble {
                    // Written to disk by `renew`, together with the time.
                    let mut state = self.state();
                    state.active.of_mut(tool).add_bad(&release.version);
                }
                Err(trouble)
            }
        }
    }

    /// Makes a version the active one. `doubt` is given when the present one may be broken: then
    /// it becomes the last good one only if it still starts.
    fn switch(&self, tool: Tool, name: String, doubt: Option<&Place>) -> Result<(), Trouble> {
        let version = self.state().active.of(tool).clone();
        let present = version.folder(tool, &self.dir);
        let works =
            present.is_some_and(|folder| doubt.is_none_or(|place| place.starts(&folder).is_ok()));

        let mut state = self.state();
        let before = state.active.clone();
        let version = state.active.of_mut(tool);
        let old = version.active.replace(name);
        if works {
            version.good = old;
        }
        if let Err(error) = self.save(&state) {
            state.active = before;
            return Err(error.into());
        }
        if !is_any_missing(&state.looks(&self.dir)) {
            let _ = self.events.try_send(ToolEvent::NewSet);
        }
        Ok(())
    }

    /// The end of every check: old versions go, and the next check is planned.
    fn finish(&self, why: Why) {
        if self.is_closed() {
            return;
        }
        let mut state = self.state();
        state.lent.retain(|lent| lent.strong_count() > 0);
        let lent: Vec<_> = state.lent.iter().filter_map(Weak::upgrade).collect();
        for tool in Tool::ALL {
            let version = state.active.of(tool);
            let lent = lent.iter().flat_map(|lent| &lent.folders);
            let used: Vec<&str> = lent
                .filter(|(other, _)| *other == tool)
                .map(|(_, name)| name)
                .chain(&version.active)
                .chain(&version.good)
                .map(String::as_str)
                .collect();
            install::set_aside(&self.dir.join(tool.folder()), &used);
        }
        let automatic = state.automatic;
        let looks = state.looks(&self.dir);
        let failed = |(_, look): &(Tool, Look)| look.missing || (look.again && automatic);
        if looks.iter().any(failed) {
            state.failures.add(why, SystemTime::now());
        } else {
            state.failures.clear();
        }
        drop(state);
        self.bell.settings();
        // Without the lock, because removing takes time and a job may want its lease.
        for tool in Tool::ALL {
            install::sweep(&self.dir.join(tool.folder()));
        }
    }

    /// Whether to check at once, now that there is a network again.
    fn network_is_back(&self) -> bool {
        let mut state = self.state();
        let failed = state.failures.any();
        state.failures.clear();
        failed
    }

    fn next_check(&self) -> Option<Duration> {
        let state = self.state();
        let looks = state.looks(&self.dir);
        state
            .failures
            .next(&looks, state.automatic, SystemTime::now())
    }
}

impl Drop for Tools {
    fn drop(&mut self) {
        self.bell.close();
    }
}

/// The thread of `keep_current`. Between two checks it does not keep the tools alive.
fn run(tools: &Weak<Tools>, bell: &Arc<Bell>) {
    let _watch = NetworkWatch::start(bell.clone());
    let mut why = Why::Start;
    loop {
        match tools.upgrade() {
            Some(tools) => tools.check(why),
            None => return,
        };
        why = Why::Timer;
        loop {
            let Some(next) = tools.upgrade().map(|tools| tools.next_check()) else {
                return;
            };
            if next == Some(Duration::ZERO) {
                break;
            }
            let rung = bell.wait(next);
            if rung.closed {
                return;
            }
            if rung.network && tools.upgrade().is_some_and(|tools| tools.network_is_back()) {
                thread::sleep(SETTLE);
                break;
            }
        }
    }
}

fn is_any_missing(looks: &[(Tool, Look)]) -> bool {
    looks.iter().any(|(_, look)| look.missing)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
