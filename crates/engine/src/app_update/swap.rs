//! The new program takes the place of the running one, or everything goes back.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime};

use windows::Win32::Foundation::{ERROR_SHARING_VIOLATION, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, OpenEventW, SetEvent, WaitForMultipleObjects,
    WaitForSingleObject,
};
use windows::core::HSTRING;
use zip::ZipArchive;
use zip::result::ZipError;

use super::{AppUpdater, Manifest, UpdateError, lock};
use crate::settings::Settings;
use crate::store::{while_held, write_atomic};

/// Its name in the archive.
const PROGRAM: &str = "blinksave.exe";
const AFTER_UPDATE: &str = "--after-update";
const UPDATE_FAILED: &str = "--update-failed";
/// Behind `UPDATE_FAILED`, when it was the new version that failed.
const NO_START: &str = "start";
/// Held open for as long as a swap lasts.
const LOCK: &str = "swap.lock";
const BACKUP: &str = "backup";
/// What a new version could write before it turns out to be no good.
const STATE: [&str; 3] = ["settings.json", "queue.json", "history.jsonl"];

/// What the arguments of the program say about its start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Started {
    Normally,
    /// By the version before. It waits for `started_well` with this token.
    AfterUpdate(String),
    /// Again, since the update did not work. A whole sentence for the user.
    UpdateFailed(String),
}

/// `args` are those of the program, without its own name.
pub fn how_started(args: impl IntoIterator<Item = OsString>) -> Started {
    let args: Vec<String> = args
        .into_iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        [AFTER_UPDATE, token, ..] => Started::AfterUpdate(token.into()),
        [UPDATE_FAILED, why, ..] => Started::UpdateFailed(format!(
            "Couldn't update Blinksave: {}",
            if why == NO_START {
                "the new version did not start, so this one was put back"
            } else {
                "its files could not be replaced"
            }
        )),
        _ => Started::Normally,
    }
}

/// Tells the version before that this one works. To be called after the first frame.
pub fn started_well(token: &str) {
    // Without the event nobody waits any more.
    // SAFETY: the new handle has no other owner.
    let event = unsafe { OpenEventW(EVENT_MODIFY_STATE, false, &event_name(token)) };
    if let Ok(event) = event {
        // SAFETY: as above, and it is open for the length of the call.
        unsafe {
            let event = OwnedHandle::from_raw_handle(event.0);
            let _ = SetEvent(HANDLE(event.as_raw_handle()));
        }
    }
}

/// The new program lies beside the present one, and nobody else can begin a swap.
pub(super) struct Prepared {
    manifest: Manifest,
    files: Files,
    /// Windows closes it however the process ends.
    _lock: File,
}

struct Files {
    exe: PathBuf,
    new: PathBuf,
    old: PathBuf,
    bad: PathBuf,
}

impl Files {
    fn of(exe: &Path) -> Files {
        Files {
            exe: exe.into(),
            new: exe.with_extension("new.exe"),
            old: exe.with_extension("old.exe"),
            bad: exe.with_extension("bad.exe"),
        }
    }
}

impl AppUpdater {
    /// The first step, while the app still works: checks the update once more and puts the new
    /// program beside `exe`, the running one. After an error nothing has changed.
    pub fn prepare(&self, exe: &Path) -> Result<(), UpdateError> {
        let mut prepared = lock(&self.prepared);
        if prepared.is_some() {
            return Err(UpdateError::Busy);
        }
        fs::create_dir_all(&self.dir)?;
        let mut options = OpenOptions::new();
        options.create(true).write(true).truncate(false);
        options.share_mode(0);
        let lock = options.open(self.dir.join(LOCK)).map_err(|error| {
            if is_locked(&error) {
                UpdateError::Busy
            } else {
                error.into()
            }
        })?;

        let manifest = self.staged()?;
        let archive = self.open_checked(&manifest).inspect_err(|error| {
            if let UpdateError::Mismatch = error {
                // The next check fetches it again.
                self.forget(None);
            }
        })?;
        let files = Files::of(exe);
        if let Err(error) = self.unpack(archive, &files.new) {
            let _ = fs::remove_file(&files.new);
            return Err(error);
        }
        *prepared = Some(Prepared {
            manifest,
            files,
            _lock: lock,
        });
        Ok(())
    }

    fn unpack(&self, archive: File, to: &Path) -> Result<(), UpdateError> {
        let unreadable = |error| match error {
            ZipError::Io(error) => UpdateError::from(error),
            _ => UpdateError::Archive,
        };
        let mut archive = ZipArchive::new(archive).map_err(unreadable)?;
        let mut program = archive.by_name(PROGRAM).map_err(unreadable)?;
        // No second try: in a folder that is not ours each start of the app would wait here.
        let mut file = File::create(to)?;
        io::copy(&mut program, &mut file)?;
        Ok(file.sync_all()?)
    }

    /// Another process is putting in an update, so this one has to leave without a word.
    pub fn is_swapping(&self) -> bool {
        let lock = File::open(self.dir.join(LOCK));
        lock.is_err_and(|error| is_locked(&error))
    }

    /// Replaces the program that `prepare` was called with and starts the new one. Before it,
    /// everything that writes state must have ended and the single-instance name must be free.
    ///
    /// The process ends in here, also when the present version had to be started again. It returns
    /// only if there is nothing prepared or not even that works.
    pub fn swap_and_restart(&self) -> UpdateError {
        let Some(prepared) = lock(&self.prepared).take() else {
            return UpdateError::NothingReady;
        };
        let (error, program) = match self.swap(&prepared) {
            Ok(()) => std::process::exit(0),
            Err(failed) => failed,
        };
        let why = match error {
            UpdateError::DidNotStart => NO_START,
            _ => "files",
        };
        // The lock goes first, or the program started now would leave at once.
        drop(prepared);
        match self.start(&program, &[UPDATE_FAILED, why]) {
            Ok(_) => std::process::exit(0),
            Err(_) => error,
        }
    }

    /// The error comes with the program that has to be started instead.
    fn swap(&self, prepared: &Prepared) -> Result<(), (UpdateError, PathBuf)> {
        let files = &prepared.files;
        let held = self.setup.held;
        let unchanged = |error: io::Error| {
            let _ = fs::remove_file(&files.new);
            // Gone only if the renaming broke off and could not be undone.
            let program = if files.exe.exists() {
                &files.exe
            } else {
                &files.old
            };
            (UpdateError::File(error), program.clone())
        };
        let token = token();
        let signal = Signal::new(&token).map_err(unchanged)?;
        self.back_up().map_err(unchanged)?;
        replace(&files.exe, &files.new, &files.old, held).map_err(unchanged)?;

        if let Ok(mut new) = self.start(&files.exe, &[AFTER_UPDATE, &token]) {
            if signal.comes_from(&new, self.setup.start) {
                return Ok(());
            }
            let _ = new.kill();
            let _ = new.wait();
            // Its signal came in the last moment, so it works after all.
            if signal.is_set() && self.start(&files.exe, &[]).is_ok() {
                return Ok(());
            }
        }

        let back = replace(&files.exe, &files.old, &files.bad, held);
        self.restore();
        let (mut settings, _) = Settings::open(&self.roaming);
        settings.bad_app_version = Some(prepared.manifest.version.clone());
        let _ = settings.save(&self.roaming);
        self.forget(None);
        // The old program works under its other name too.
        let program = if back.is_ok() { &files.exe } else { &files.old };
        Err((UpdateError::DidNotStart, program.clone()))
    }

    /// Outside of a job object, since it has to outlive this process.
    fn start(&self, program: &Path, args: &[&str]) -> io::Result<Child> {
        let mut command = Command::new(program);
        command.args(args);
        command.stdin(Stdio::null());
        command.stdout(Stdio::null()).stderr(Stdio::null());
        while_held(self.setup.held, || command.spawn())
    }

    fn back_up(&self) -> io::Result<()> {
        let backup = self.dir.join(BACKUP);
        if backup.exists() {
            fs::remove_dir_all(&backup)?;
        }
        fs::create_dir_all(&backup)?;
        for name in STATE {
            let from = self.roaming.join(name);
            match while_held(self.setup.held, || fs::copy(&from, backup.join(name))) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        Ok(())
    }

    /// A file that stays as the new version wrote it is no harm: an older one can read it.
    fn restore(&self) {
        for name in STATE {
            if let Ok(bytes) = fs::read(self.dir.join(BACKUP).join(name)) {
                let _ = write_atomic(&self.roaming.join(name), &bytes);
            }
        }
    }

    /// Removes what earlier updates left beside `exe` and among the updates. Not to be called by
    /// a program that was started `AfterUpdate`: the version before may still be needed.
    pub fn clean_up(&self, exe: &Path) {
        if self.is_swapping() {
            return;
        }
        let files = Files::of(exe);
        for file in [files.new, files.old, files.bad] {
            let _ = fs::remove_file(file);
        }
        let _ = fs::remove_dir_all(self.dir.join(BACKUP));
        // The staged update is the present version by now.
        if matches!(self.staged(), Err(UpdateError::NotNewer)) {
            self.forget(None);
        }
    }
}

/// Only this error counts. A folder without rights must not look like a swap that never ends.
fn is_locked(error: &io::Error) -> bool {
    error.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0.cast_signed())
}

/// Puts `with` in the place of the running `exe`, which goes on as `keep`. After an error `exe`
/// is what it was.
fn replace(exe: &Path, with: &Path, keep: &Path, held: Duration) -> io::Result<()> {
    if keep.exists() {
        while_held(held, || fs::remove_file(keep))?;
    }
    // Windows lets a running program be replaced if its file has a second name. That is one step,
    // so a power loss cannot leave the folder without a program.
    if fs::hard_link(exe, keep).is_ok() {
        if while_held(held, || fs::rename(with, exe)).is_ok() {
            return Ok(());
        }
        fs::remove_file(keep)?;
    }
    // Not every file system has second names.
    while_held(held, || fs::rename(exe, keep))?;
    while_held(held, || fs::rename(with, exe)).inspect_err(|_| {
        let _ = while_held(held, || fs::rename(keep, exe));
    })
}

/// The event with which the new version says that it works.
struct Signal(OwnedHandle);

impl Signal {
    fn new(token: &str) -> io::Result<Signal> {
        // SAFETY: the new handle has no other owner.
        unsafe {
            let event = CreateEventW(None, true, false, &event_name(token))?;
            Ok(Signal(OwnedHandle::from_raw_handle(event.0)))
        }
    }

    /// False if the process ends without it or the limit passes.
    fn comes_from(&self, process: &Child, limit: Duration) -> bool {
        // If both are set the first one counts: it has signalled and was then closed.
        let either = [self.raw(), HANDLE(process.as_raw_handle())];
        // SAFETY: both handles are open for the length of the call.
        unsafe { WaitForMultipleObjects(&either, false, limit.as_millis() as u32) == WAIT_OBJECT_0 }
    }

    fn is_set(&self) -> bool {
        // SAFETY: the handle is ours and open.
        unsafe { WaitForSingleObject(self.raw(), 0) == WAIT_OBJECT_0 }
    }

    fn raw(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }
}

fn event_name(token: &str) -> HSTRING {
    HSTRING::from(format!("Local\\Blinksave-started-{token}"))
}

/// Different at each swap.
fn token() -> String {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let now = now.map_or(0, |now| now.as_nanos());
    format!("{:x}-{now:x}", std::process::id())
}
