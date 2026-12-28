//! The new program takes the place of the running one, or everything goes back.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime};

use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, OpenEventW, SetEvent, WaitForMultipleObjects,
    WaitForSingleObject,
};
use windows::core::HSTRING;
use zip::ZipArchive;
use zip::result::ZipError;

use super::way_back::{Unconfirmed, is_locked};
use super::{AppUpdater, Manifest, UpdateError, lock};
use crate::store::while_held;

/// Its name in the archive.
const PROGRAM: &str = "blinksave.exe";
const AFTER_UPDATE: &str = "--after-update";
pub(super) const UPDATE_FAILED: &str = "--update-failed";
/// Behind `UPDATE_FAILED`, when it was the new version that failed.
pub(super) const NO_START: &str = "start";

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

/// Tells the version before that this one works.
fn started_well(token: &str) {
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

/// The names that one program can have.
pub(super) struct Files {
    pub exe: PathBuf,
    pub new: PathBuf,
    pub old: PathBuf,
    pub bad: PathBuf,
    /// The running program is the one named `old`, since it could not be put back.
    pub is_spare: bool,
}

impl Files {
    /// `running` is the path of the running program.
    pub fn of(running: &Path) -> Files {
        let name = running.file_name().unwrap_or_default().to_string_lossy();
        let before = name
            .to_ascii_lowercase()
            .strip_suffix(".old.exe")
            .map(str::len);
        let exe = match before {
            Some(length) => running.with_file_name(format!("{}.exe", &name[..length])),
            None => running.into(),
        };
        Files {
            new: exe.with_extension("new.exe"),
            old: exe.with_extension("old.exe"),
            bad: exe.with_extension("bad.exe"),
            is_spare: before.is_some(),
            exe,
        }
    }
}

/// Starts the app again, since the swap did not work.
struct Restart {
    program: PathBuf,
    args: &'static [&'static str],
    error: UpdateError,
}

impl AppUpdater {
    /// The first step, while the app still works: checks the update once more and puts the new
    /// program beside `exe`, the running one. After an error nothing has changed.
    pub fn prepare(&self, exe: &Path) -> Result<(), UpdateError> {
        let mut prepared = lock(&self.prepared);
        if prepared.is_some() {
            return Err(UpdateError::Busy);
        }
        let files = Files::of(exe);
        if files.is_spare {
            return Err(UpdateError::NotInPlace);
        }
        let lock = self.home.lock().map_err(|error| {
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
                self.home.forget(None);
            }
        })?;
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

    /// Replaces the program that `prepare` was called with and starts the new one. Before it,
    /// everything that writes state must have ended and the single-instance name must be free.
    ///
    /// The process ends in here, also when the present version had to be started again. It returns
    /// only if there is nothing prepared or not even that works.
    pub fn swap_and_restart(&self) -> UpdateError {
        let Some(prepared) = lock(&self.prepared).take() else {
            return UpdateError::NothingReady;
        };
        let Err(restart) = self.swap(&prepared) else {
            std::process::exit(0);
        };
        // The lock goes first, or the program started now would leave at once.
        drop(prepared);
        match start(&restart.program, restart.args, self.setup.held) {
            Ok(_) => std::process::exit(0),
            Err(_) => restart.error,
        }
    }

    fn swap(&self, prepared: &Prepared) -> Result<(), Restart> {
        let files = &prepared.files;
        let held = self.setup.held;
        let failed = |program: &Path, error: io::Error| {
            let _ = fs::remove_file(&files.new);
            Restart {
                program: program.into(),
                args: &[UPDATE_FAILED, "files"],
                error: error.into(),
            }
        };
        let unchanged = |error| failed(&files.exe, error);
        let swap = Unconfirmed {
            version: prepared.manifest.version.clone(),
            exe: files.exe.clone(),
            failed: false,
        };
        let token = token();
        let signal = Signal::new(&token).map_err(unchanged)?;
        self.home.back_up(held).map_err(unchanged)?;
        self.home.note(&swap).map_err(unchanged)?;
        if let Err(error) = replace(&files.exe, &files.new, &files.old, held) {
            if files.exe.exists() {
                self.home.confirm();
                return Err(unchanged(error));
            }
            // The renaming broke off half way. The spare copy puts itself back.
            return Err(failed(&files.old, error));
        }

        if let Ok(mut new) = start(&files.exe, &[AFTER_UPDATE, &token], held) {
            if signal.comes_from(&new, self.setup.start) {
                self.home.confirm();
                return Ok(());
            }
            let _ = new.kill();
            let _ = new.wait();
            // Its signal came in the last moment, so it works after all.
            if signal.is_set() {
                self.home.confirm();
                return Err(Restart {
                    program: files.exe.clone(),
                    args: &[],
                    error: UpdateError::DidNotStart,
                });
            }
        }

        // The old program works under its other name too.
        let is_back = self.home.go_back(swap, files, held);
        let program = if is_back { &files.exe } else { &files.old };
        Err(Restart {
            program: program.clone(),
            args: &[UPDATE_FAILED, NO_START],
            error: UpdateError::DidNotStart,
        })
    }

    /// To be called at every start, after the first drawn frame and not before: from then on this
    /// version counts as one that works. Tells that to the version before, or removes what earlier
    /// updates left.
    pub fn first_frame(&self, exe: &Path, started: &Started) {
        if let Started::AfterUpdate(token) = started {
            // Here too, since the version before may have been ended meanwhile.
            self.home.confirm();
            started_well(token);
            return;
        }
        self.home.clean_up(&Files::of(exe));
        // The staged update is the present version by now.
        if matches!(self.staged(), Err(UpdateError::NotNewer)) {
            self.home.forget(None);
        }
    }
}

/// Outside of a job object, since it has to outlive this process.
pub(super) fn start(program: &Path, args: &[&str], held: Duration) -> io::Result<Child> {
    let mut command = Command::new(program);
    command.args(args);
    command.stdin(Stdio::null());
    command.stdout(Stdio::null()).stderr(Stdio::null());
    while_held(held, || command.spawn())
}

/// Puts `with` in the place of the running `exe`, which goes on as `keep`. After an error `exe`
/// is what it was.
pub(super) fn replace(exe: &Path, with: &Path, keep: &Path, held: Duration) -> io::Result<()> {
    if !exe.exists() {
        return while_held(held, || fs::rename(with, exe));
    }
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
