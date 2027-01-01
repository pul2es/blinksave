//! yt-dlp, ffmpeg, Deno and gallery-dl: they are fetched, checked, updated and lent to the jobs.
//!
//! Each version has a folder of its own, `<tool>\<version>\`, and nothing is written over it.
//! `active.json` names the ones in use.

mod active;
mod install;
mod rhythm;
mod source;

use std::collections::BTreeMap;
use std::io;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError, Weak};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use async_channel::Sender;
use serde::{Deserialize, Serialize};

use crate::net::{Net, NetError};
use crate::store::Recovered;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tool {
    YtDlp,
    Ffmpeg,
    Deno,
    /// Reads posts with pictures. Everything else works without it.
    GalleryDl,
}

impl Tool {
    pub const ALL: [Tool; 4] = [Tool::YtDlp, Tool::Deno, Tool::Ffmpeg, Tool::GalleryDl];

    /// Whether nothing can be downloaded without it.
    pub fn is_needed(self) -> bool {
        self != Tool::GalleryDl
    }

    pub fn name(self) -> &'static str {
        match self {
            Tool::YtDlp => "yt-dlp",
            Tool::Ffmpeg => "ffmpeg",
            Tool::Deno => "Deno",
            Tool::GalleryDl => "gallery-dl",
        }
    }

    pub(crate) fn folder(self) -> &'static str {
        match self {
            Tool::YtDlp => "yt-dlp",
            Tool::Ffmpeg => "ffmpeg",
            Tool::Deno => "deno",
            Tool::GalleryDl => "gallery-dl",
        }
    }

    fn programs(self) -> &'static [&'static str] {
        match self {
            Tool::YtDlp => &["yt-dlp.exe"],
            Tool::Ffmpeg => &["ffmpeg.exe", "ffprobe.exe"],
            Tool::Deno => &["deno.exe"],
            Tool::GalleryDl => &["gallery-dl.exe"],
        }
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
    /// All that are needed are there, and the next lease gives a new set.
    NewSet,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolStatus {
    pub tool: Tool,
    /// None: it is missing. For ffmpeg, which is built each day, it is a day such as "2026-12-27".
    pub version: Option<String>,
    /// What is to be downloaded for it. When some are missing, the sizes of all of those are told
    /// before the first download, and stay until the check ends. None: nothing, not known yet, or
    /// the server does not tell.
    pub size: Option<u64>,
    /// The last check that worked.
    pub checked: Option<SystemTime>,
    pub busy: Option<Busy>,
    /// A whole sentence for the user.
    pub problem: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Busy {
    /// It is fetched as soon as the tools before it are done.
    Waiting,
    Fetching {
        done: u64,
        total: Option<u64>,
    },
    Unpacking,
    /// Started for the first time, which an antivirus can make long.
    Installing,
}

/// The programs for one job, the same from its start to its end. They stay on the disk until it is
/// dropped, whatever is installed in the meantime.
pub struct Lease(Arc<Lent>);

struct Lent {
    set: ToolSet,
    folders: Vec<(Tool, String)>,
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

/// How long to wait for things on this computer. Tests take short times.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// For another program to let go of `active.json`.
    pub held: Duration,
    /// Before a new version that did not start is started once more.
    pub second_start: Duration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            held: Duration::from_secs(2),
            second_start: Duration::from_secs(5),
        }
    }
}

/// Whether posts with pictures can be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Gallery {
    Ready,
    /// It is fetched, or will be in a moment.
    Coming,
    /// It could not be fetched, or does not start.
    Missing,
}

/// The newest version, and for which channel it was asked.
type Asked = (Channel, Result<Release, Trouble>);

pub struct Tools {
    dir: PathBuf,
    limits: Limits,
    net: Arc<Net>,
    sources: Sources,
    events: Sender<ToolEvent>,
    /// Held during a check, so that there is one at a time. Only a check writes `active.json`, so
    /// the writes are in order too.
    checking: Mutex<()>,
    /// Never held while a file is written, because `lease` and `status` need it at once.
    state: Mutex<State>,
    bell: Arc<Bell>,
    stop: AtomicBool,
}

struct State {
    active: Active,
    /// Another program held `active.json` when it was read, so it may be newer than `active`.
    unread: bool,
    /// What went wrong in the last check.
    unanswered: Option<String>,
    /// What keeps all of them from being looked at.
    problem: Option<String>,
    channel: Channel,
    automatic: bool,
    lent: Vec<Weak<Lent>>,
    now: Vec<Now>,
    failures: Failures,
    /// Somebody asked for a check while one was running, so no pause follows it.
    hurry: bool,
}

/// What is true of a tool until the app closes.
struct Now {
    tool: Tool,
    busy: Option<Busy>,
    size: Option<u64>,
    /// The version for people. It stands on the disk, and `status` is asked often.
    version: Option<String>,
    problem: Option<String>,
    /// To be looked at again soon: the last check failed, another channel was chosen, or the active
    /// version lost a file.
    again: bool,
    /// The last check failed.
    failed: bool,
    /// Whether the active version was whole when it was last looked at.
    whole: bool,
}

impl Now {
    fn name(&mut self, folder: Option<&str>, dir: &Path) {
        let dir = dir.join(self.tool.folder());
        let name = |name| install::shown_version(self.tool, &dir.join(name), name);
        self.version = folder.map(name);
    }
}

impl State {
    fn now(&mut self, tool: Tool) -> Option<&mut Now> {
        self.now.iter_mut().find(|now| now.tool == tool)
    }

    /// Looks at the files of all. Returns whether an active version had to be given up.
    fn look_over(&mut self, dir: &Path) -> bool {
        let mut any_lost = false;
        for now in &mut self.now {
            let version = self.active.of_mut(now.tool);
            let before = version.active.clone();
            now.whole = version.mend(now.tool, dir);
            if before.is_some() && version.active != before {
                now.again = true;
                any_lost = true;
            }
            now.name(version.active.as_deref(), dir);
        }
        any_lost
    }

    /// The folder of the active version, if it was whole when it was last looked at.
    fn folder(&self, tool: Tool, dir: &Path) -> Option<PathBuf> {
        self.now.iter().find(|now| now.tool == tool && now.whole)?;
        let name = self.active.of(tool).active.as_ref()?;
        Some(dir.join(tool.folder()).join(name))
    }

    fn looks(&self, dir: &Path) -> Vec<(Tool, Look)> {
        let look = |now: &Now| {
            let version = self.active.of(now.tool);
            let folder = self.folder(now.tool, dir);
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

    /// Ends a pause, and the one that the running check may bring.
    fn no_pause(&mut self) {
        self.failures.clear();
        self.hurry = true;
    }

    fn note_failure(&mut self, why: Why) {
        if self.hurry {
            self.failures.clear();
        } else {
            self.failures.add(why, SystemTime::now());
        }
    }

    /// Of those nothing works without.
    fn is_any_missing(&self) -> bool {
        self.now
            .iter()
            .any(|now| now.tool.is_needed() && !now.whole)
    }

    fn folders(&self) -> [Option<String>; 4] {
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
        Tools::open_with(dir, net, sources, events, Limits::default())
    }

    /// Waits no longer than this for `active.json`. The next check reads it again.
    pub(crate) fn open_quickly(
        dir: PathBuf,
        net: Arc<Net>,
        sources: Sources,
        events: Sender<ToolEvent>,
        held: Duration,
    ) -> Arc<Tools> {
        Tools::make(dir, net, sources, events, Limits::default(), held)
    }

    pub fn open_with(
        dir: PathBuf,
        net: Arc<Net>,
        sources: Sources,
        events: Sender<ToolEvent>,
        limits: Limits,
    ) -> Arc<Tools> {
        let held = limits.held;
        Tools::make(dir, net, sources, events, limits, held)
    }

    fn make(
        dir: PathBuf,
        net: Arc<Net>,
        sources: Sources,
        events: Sender<ToolEvent>,
        limits: Limits,
        held: Duration,
    ) -> Arc<Tools> {
        let idle = |tool| Now {
            tool,
            busy: None,
            size: None,
            version: None,
            problem: None,
            again: false,
            failed: false,
            whole: false,
        };
        let (active, recovered) = Active::read(&dir, held);
        let mut state = State {
            active: active.unwrap_or_default(),
            unread: recovered == Recovered::Unreadable,
            unanswered: None,
            problem: None,
            channel: Channel::default(),
            automatic: true,
            lent: Vec::new(),
            now: Tool::ALL.map(idle).into(),
            failures: Failures::default(),
            hurry: false,
        };
        state.look_over(&dir);
        Arc::new(Tools {
            dir,
            limits,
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

    /// Ends the thread and what it does, without waiting for it. From here on no event comes,
    /// nothing is installed, and no write of `active.json` begins.
    pub fn close(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.bell.close();
        // An event that is being sent right now is waited for.
        drop(self.state());
    }

    /// Ends the wait after a failed check, for a link that waits for the tools or a click on
    /// `Retry`. It returns at once; the thread of `keep_current` does the work. If nothing is
    /// missing or due, nothing happens.
    pub fn try_now(&self) {
        self.state().no_pause();
        self.bell.settings();
    }

    /// The programs for a job, or None until all that are needed are there.
    pub fn lease(&self) -> Option<Lease> {
        let mut state = self.state();
        // Something can vanish between two checks, for example into an antivirus.
        let lost = state.look_over(&self.dir);
        let lease = self.lend(&mut state);
        if lost || lease.is_none() {
            self.bell.settings();
        }
        lease
    }

    fn lend(&self, state: &mut State) -> Option<Lease> {
        let folder = |tool: Tool| {
            let name = state.active.of(tool).active.clone()?;
            Some((state.folder(tool, &self.dir)?, name))
        };
        let (ytdlp, ytdlp_name) = folder(Tool::YtDlp)?;
        let (ffmpeg, ffmpeg_name) = folder(Tool::Ffmpeg)?;
        let (deno, deno_name) = folder(Tool::Deno)?;
        let gallery = folder(Tool::GalleryDl);
        let lent = Arc::new(Lent {
            set: ToolSet {
                ytdlp: ytdlp.join("yt-dlp.exe"),
                ffmpeg_dir: ffmpeg,
                deno: deno.join("deno.exe"),
                gallery: (gallery.as_ref()).map(|(folder, _)| folder.join("gallery-dl.exe")),
            },
            folders: [
                (Tool::YtDlp, ytdlp_name),
                (Tool::Ffmpeg, ffmpeg_name),
                (Tool::Deno, deno_name),
            ]
            .into_iter()
            .chain(gallery.map(|(_, name)| (Tool::GalleryDl, name)))
            .collect(),
        });
        state.lent.retain(|lent| lent.strong_count() > 0);
        state.lent.push(Arc::downgrade(&lent));
        Some(Lease(lent))
    }

    pub(crate) fn gallery(&self) -> Gallery {
        let state = self.state();
        let now = state.now.iter().find(|now| now.tool == Tool::GalleryDl);
        match now {
            Some(now) if now.whole => Gallery::Ready,
            Some(now) if now.busy.is_some() => Gallery::Coming,
            Some(now) if now.problem.is_none() && state.problem.is_none() => Gallery::Coming,
            _ => Gallery::Missing,
        }
    }

    /// Looks for newer versions and installs them. It blocks, also while another check runs.
    pub fn check(&self, why: Why) -> CheckResult {
        // Taken before the wait: what another check installs meanwhile is new to this caller.
        let before = self.state().folders();
        let free = match self.checking.try_lock() {
            Ok(one) => Some(one),
            Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        };
        let had_to_wait = free.is_none();
        let _one = free.unwrap_or_else(|| lock(&self.checking));
        // Where one check got no answer a moment ago, the next one would not either.
        if had_to_wait
            && why == Why::JobFailed
            && let Some(problem) = self.state().unanswered.clone()
        {
            return CheckResult::Failed(problem);
        }
        if let Err(problem) = self.begin(why) {
            return CheckResult::Failed(problem);
        }
        let mut failed = None;
        let mut asked = self.ask_sizes();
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
            let first = asked.remove(&tool);
            if wanted && let Err(problem) = self.renew(tool, false, first) {
                failed.get_or_insert(problem);
            }
        }
        self.finish(why);
        let mut state = self.state();
        state.unanswered.clone_from(&failed);
        let usable = !state.is_any_missing();
        // If the jobs can go on, an update counts more than a tool that failed. `status` tells
        // about that one.
        if usable && state.folders() != before {
            CheckResult::Updated
        } else {
            failed.map_or(CheckResult::Same, CheckResult::Failed)
        }
    }

    /// Fetches all of them anew, also versions that did not start before. The present ones stay in
    /// use until their successors work.
    pub fn repair(&self) -> CheckResult {
        let _one = lock(&self.checking);
        if let Err(problem) = self.begin(Why::Asked) {
            return CheckResult::Failed(problem);
        }
        let mut failed = None;
        for tool in Tool::ALL {
            self.state().active.of_mut(tool).bad.clear();
            if let Err(problem) = self.renew(tool, true, None) {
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
            // Someone who chooses does not want to wait for the end of a pause.
            state.no_pause();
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
        Tools::status_of(&self.state())
    }

    fn status_of(state: &State) -> Vec<ToolStatus> {
        let status = |now: &Now| {
            let version = state.active.of(now.tool);
            ToolStatus {
                tool: now.tool,
                version: now.version.clone().filter(|_| now.whole),
                size: now.size,
                checked: version.checked(),
                busy: now.busy,
                problem: now.problem.clone().or_else(|| state.problem.clone()),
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

    /// Changes what `status` shows, and tells it.
    fn show(&self, change: impl FnOnce(&mut State)) {
        let mut state = self.state();
        change(&mut state);
        let status = Tools::status_of(&state);
        self.tell(&state, ToolEvent::Status(status));
    }

    /// Asks for the locked state, so that nothing comes after `close` has returned.
    fn tell(&self, _locked: &MutexGuard<State>, event: ToolEvent) {
        if !self.is_closed() {
            // Fails only when nobody listens any more.
            let _ = self.events.try_send(event);
        }
    }

    /// Only during a check, and without the lock of the state.
    fn save(&self, active: &Active) -> io::Result<()> {
        if self.is_closed() {
            return Err(io::Error::other("the app is closing"));
        }
        active.write(&self.dir, self.limits.held)
    }

    /// The start of every check. The error is a whole sentence; then nothing may be changed.
    fn begin(&self, why: Why) -> Result<(), String> {
        let couldnt = |reason: &str| format!("Couldn't update the tools: {reason}");
        if self.is_closed() {
            return Err(couldnt(&NetError::Stopped.to_string()));
        }
        let unread = {
            let mut state = self.state();
            state.hurry = false;
            state.unread
        };
        let problem = (unread && !self.read_again())
            .then(|| couldnt("another program holds the file active.json"));
        if let Some(problem) = problem {
            self.show(|state| {
                state.problem = Some(problem.clone());
                state.note_failure(why);
            });
            self.bell.settings();
            return Err(problem);
        }
        let mut state = self.state();
        state.problem = None;
        state.look_over(&self.dir);
        Ok(())
    }

    /// Gets what another program kept from being read at the start. Returns whether `active.json`
    /// may be written now.
    fn read_again(&self) -> bool {
        let (mut active, mut recovered) = Active::read(&self.dir, self.limits.held);
        if recovered == Recovered::Unreadable {
            if Active::move_unreadable(&self.dir).is_err() {
                return false;
            }
            // It may have been let go of just now, and then it was not moved.
            (active, recovered) = Active::read(&self.dir, Duration::ZERO);
            if recovered == Recovered::Unreadable {
                return false;
            }
        }
        let mut state = self.state();
        if let Some(active) = active {
            state.active = active;
        }
        state.unread = false;
        true
    }

    /// Before the first of the missing tools is fetched, all are asked for their sizes, so that the
    /// whole can be told. Gives what was learnt, so that nothing is asked twice.
    fn ask_sizes(&self) -> BTreeMap<Tool, Asked> {
        let mut asked = BTreeMap::new();
        let (missing, channel) = {
            let state = self.state();
            let missing = state.now.iter().filter(|now| !now.whole);
            let missing: Vec<Tool> = missing.map(|now| now.tool).collect();
            (missing, state.channel)
        };
        if missing.is_empty() {
            return asked;
        }
        self.show(|state| {
            for now in state.now.iter_mut().filter(|now| !now.whole) {
                now.busy = Some(Busy::Waiting);
            }
        });
        for tool in missing {
            if self.is_closed() {
                break;
            }
            let release = Release::latest(&self.net, &self.sources, tool, channel);
            let size = release.as_ref().map(|release| release.size(&self.net));
            // Without an answer the others would keep the user waiting as well.
            let is_answered = size.is_ok();
            if let Ok(size) = size
                && let Some(now) = self.state().now(tool)
            {
                now.size = size;
            }
            asked.insert(tool, (channel, release));
            if !is_answered {
                break;
            }
        }
        // All at once, so that no sum of a part looks like the whole.
        self.show(|_| {});
        asked
    }

    /// Brings one tool to the newest version. The error is a whole sentence. `asked` is what is
    /// known already about the newest version.
    fn renew(&self, tool: Tool, anew: bool, asked: Option<Asked>) -> Result<(), String> {
        let (missing, channel) = {
            let state = self.state();
            (state.folder(tool, &self.dir).is_none(), state.channel)
        };
        // The user may have chosen another channel since.
        let asked = asked.filter(|(of, _)| *of == channel);
        let asked = asked.map(|(_, release)| release);
        // The same name can hold another archive a moment later, when ffmpeg is built, and a
        // download that went on from an old part can be damaged. Both are cured by a new try.
        let done = match self.try_renew(tool, channel, anew, asked) {
            Err(Trouble::Mismatch) => self.try_renew(tool, channel, anew, None),
            done => done,
        };
        let (problem, failed) = match done {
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
        if !failed {
            let active = {
                let mut state = self.state();
                state.active.of_mut(tool).set_checked(SystemTime::now());
                state.active.clone()
            };
            // Without the time on disk the next start only checks once more.
            let _ = self.save(&active);
        }
        self.show(|state| {
            // Another channel may have been chosen while this one was asked.
            let other = tool == Tool::YtDlp && state.channel != channel;
            if let Some(now) = state.now(tool) {
                now.busy = None;
                now.failed = failed;
                now.again = failed || other;
                now.problem.clone_from(&problem);
            }
        });
        problem.map_or(Ok(()), Err)
    }

    fn try_renew(
        &self,
        tool: Tool,
        channel: Channel,
        anew: bool,
        asked: Option<Result<Release, Trouble>>,
    ) -> Result<(), Trouble> {
        if self.is_closed() {
            return Err(NetError::Stopped.into());
        }
        let latest = || Release::latest(&self.net, &self.sources, tool, channel);
        let mut release = asked.unwrap_or_else(latest)?;
        let folder = self.dir.join(tool.folder());
        if !anew {
            let (present, version) = {
                let state = self.state();
                (state.folder(tool, &self.dir), state.active.of(tool).clone())
            };
            let present = present.and(version.active);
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
            if install::is_whole(tool, &folder.join(&release.version)) {
                return self.switch(tool, release.version, None);
            }
        }

        let sha256 = release.checksum(&self.net, tool)?;
        let place = Place {
            net: &self.net,
            tool,
            folder: &folder,
            stop: &self.stop,
            second_start: self.limits.second_start,
        };
        let mut told: Option<Instant> = None;
        let tell = |busy| {
            let is_new = !matches!(busy, Busy::Fetching { .. });
            if is_new || told.is_none_or(|told| told.elapsed() >= PROGRESS) {
                told = Some(Instant::now());
                self.show(|state| {
                    if let Some(now) = state.now(tool) {
                        now.busy = Some(busy);
                    }
                });
            }
        };
        match place.install(&release, &sha256, tell) {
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
        let present = self.state().folder(tool, &self.dir);
        let works =
            present.is_some_and(|folder| doubt.is_none_or(|place| place.starts(&folder).is_ok()));
        let change = |active: &mut Active| {
            let version = active.of_mut(tool);
            let old = version.active.replace(name.clone());
            if works {
                version.good = old;
            }
        };

        // On the disk first, so that what is lent is never newer than the file.
        let mut active = self.state().active.clone();
        change(&mut active);
        self.save(&active)?;

        let mut state = self.state();
        change(&mut state.active);
        if let Some(now) = state.now(tool) {
            now.whole = true;
            now.name(Some(&name), &self.dir);
        }
        if !state.is_any_missing() {
            self.tell(&state, ToolEvent::NewSet);
        }
        Ok(())
    }

    /// The end of every check: old versions go, and the next check is planned.
    fn finish(&self, why: Why) {
        if self.is_closed() {
            return;
        }
        let is_left = |now: &Now| now.busy.is_some() || now.size.is_some();
        if self.state().now.iter().any(is_left) {
            self.show(|state| {
                for now in &mut state.now {
                    (now.busy, now.size) = (None, None);
                }
            });
        }
        let used = {
            let mut state = self.state();
            state.lent.retain(|lent| lent.strong_count() > 0);
            let lent: Vec<_> = state.lent.iter().filter_map(Weak::upgrade).collect();
            let used = |tool: Tool| -> Vec<String> {
                let version = state.active.of(tool);
                let lent = lent.iter().flat_map(|lent| &lent.folders);
                lent.filter(|(other, _)| *other == tool)
                    .map(|(_, name)| name)
                    .chain(&version.active)
                    .chain(&version.good)
                    .cloned()
                    .collect()
            };
            let used = Tool::ALL.map(|tool| (tool, used(tool)));

            let automatic = state.automatic;
            let failed = |now: &Now| !now.whole || (now.failed && automatic);
            if state.now.iter().any(failed) {
                state.note_failure(why);
            } else {
                state.failures.clear();
            }
            used
        };
        self.bell.settings();
        // Without the lock, because this takes time and a job may want its lease. Such a lease
        // gives the active version, which is among those that stay.
        for (tool, used) in used {
            install::tidy(&self.dir.join(tool.folder()), &used);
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
        let Some(open) = tools.upgrade() else {
            return;
        };
        open.check(why);
        if open.is_closed() {
            return;
        }
        drop(open);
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

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
