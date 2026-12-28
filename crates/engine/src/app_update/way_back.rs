//! What happens when a swap was cut off, or a file was held while everything went back.
//!
//! Before the program is replaced, `updates\unconfirmed.json` is written. It goes when the new
//! version has drawn its first frame, or when everything is back. Who finds it at a start:
//!
//! - the new version: it puts the old one back and starts it;
//! - the old version under its spare name: it puts itself back and starts itself there. If that
//!   does not work it goes on as it is, since it is the only one that is known to work;
//! - the old version in its place: only state files can be missing, and it goes on in any case.
//!
//! Each of them starts only one that stands further down, so this cannot go in a circle.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::ERROR_SHARING_VIOLATION;

use super::swap::{Files, NO_START, Started, UPDATE_FAILED, replace, start};
use super::{Manifest, STAGED, Setup};
use crate::paths::Paths;
use crate::settings::SettingsFile;
use crate::store::{Recovered, while_held, write_atomic, write_within};

/// Held open for as long as a swap lasts.
const LOCK: &str = "swap.lock";
const UNCONFIRMED: &str = "unconfirmed.json";
const BACKUP: &str = "backup";
/// What a new version could write before it turns out to be no good.
const STATE: [&str; 3] = ["settings.json", "queue.json", "history.jsonl"];
/// The user sees nothing yet while a start waits for a held file.
const AT_START: Duration = Duration::from_secs(2);

/// What a start of the program has to do after `settle`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    GoOn,
    /// Without a word: another process is there, or will be in a moment.
    Leave,
}

/// Ends a swap that was cut off. To be called as the very first thing in the program, before the
/// single-instance name is taken and before any state file is opened: this may be a version that
/// hangs a moment later.
pub fn settle(paths: &Paths, exe: &Path, started: &Started, setup: &Setup) -> Next {
    if let Started::AfterUpdate(_) = started {
        return Next::GoOn;
    }
    let home = Home::of(paths);
    let files = Files::of(exe);
    let held = setup.held.min(AT_START);
    if home.is_swapping() {
        return Next::Leave;
    }
    if !home.has_unconfirmed() {
        // The spare copy of an update that went well, started by hand.
        if files.is_spare && files.exe.exists() && start(&files.exe, &[], setup.held).is_ok() {
            return Next::Leave;
        }
        return Next::GoOn;
    }

    let lock = match home.lock() {
        Err(error) if is_locked(&error) => return Next::Leave,
        // Without rights there is nobody to keep out either.
        lock => lock.ok(),
    };
    let swap = match fs::read(home.updates.join(UNCONFIRMED)) {
        // Another start was faster, and has started the right program.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Next::Leave,
        Err(_) => return Next::GoOn,
        Ok(swap) => serde_json::from_slice::<Unconfirmed>(&swap),
    };
    let Ok(swap) = swap else {
        home.confirm();
        return Next::GoOn;
    };
    if !is_same(&swap.exe, &files.exe) {
        // Another copy of the app with the same data.
        return Next::GoOn;
    }
    if !files.is_spare && setup.present != swap.version {
        if swap.failed {
            // The way back was cut off before the bad download was gone.
            home.forget(None);
        }
        home.finish(&swap, true);
        return Next::GoOn;
    }
    if !files.old.exists() {
        // The new version is all there is.
        home.confirm();
        return Next::GoOn;
    }
    let is_back = home.go_back(swap, &files, held);
    // The lock goes first, or the program started now would leave at once.
    drop(lock);
    let program = if is_back { &files.exe } else { &files.old };
    let is_other = is_back || !files.is_spare;
    if is_other && start(program, &[UPDATE_FAILED, NO_START], setup.held).is_ok() {
        return Next::Leave;
    }
    Next::GoOn
}

/// The program was replaced, and nobody knows yet whether the new one works.
#[derive(Serialize, Deserialize)]
pub(super) struct Unconfirmed {
    /// The one that was put in.
    pub version: String,
    pub exe: PathBuf,
    /// It does not work, and the way back has begun.
    pub failed: bool,
}

/// The folders that a swap needs.
pub(super) struct Home {
    pub updates: PathBuf,
    /// Settings, queue and history.
    pub roaming: PathBuf,
}

impl Home {
    pub fn of(paths: &Paths) -> Home {
        Home {
            updates: paths.local.join("updates"),
            roaming: paths.roaming.clone(),
        }
    }

    /// Windows closes the file however the process ends.
    pub fn lock(&self) -> io::Result<File> {
        fs::create_dir_all(&self.updates)?;
        let mut options = OpenOptions::new();
        options.create(true).write(true).truncate(false);
        options.share_mode(0).open(self.updates.join(LOCK))
    }

    pub fn is_swapping(&self) -> bool {
        File::open(self.updates.join(LOCK)).is_err_and(|error| is_locked(&error))
    }

    pub fn note(&self, swap: &Unconfirmed) -> io::Result<()> {
        write_atomic(
            &self.updates.join(UNCONFIRMED),
            &serde_json::to_vec(swap).map_err(io::Error::from)?,
        )
    }

    pub fn has_unconfirmed(&self) -> bool {
        self.updates.join(UNCONFIRMED).exists()
    }

    pub fn confirm(&self) {
        let _ = while_held(AT_START, || fs::remove_file(self.updates.join(UNCONFIRMED)));
    }

    /// Puts the old version in its place again, with the state it had. False: the program could
    /// not be renamed, and the old one still lies beside it.
    pub fn go_back(&self, mut swap: Unconfirmed, files: &Files, held: Duration) -> bool {
        swap.failed = true;
        // On a full disk the earlier note stays, which says nearly the same.
        let _ = self.note(&swap);
        let is_back = replace(&files.exe, &files.old, &files.bad, held).is_ok();
        self.forget(None);
        self.finish(&swap, is_back);
        is_back
    }

    /// What is left to do after the renaming. The note stays until all of it is done.
    fn finish(&self, swap: &Unconfirmed, is_back: bool) {
        let restored = self.restore();
        // After the restoring, which brings back settings without the mark.
        let marked = !swap.failed || self.mark_bad(&swap.version);
        if is_back && restored && marked {
            self.confirm();
        }
    }

    pub fn back_up(&self, held: Duration) -> io::Result<()> {
        let backup = self.updates.join(BACKUP);
        if backup.exists() {
            while_held(held, || fs::remove_dir_all(&backup))?;
        }
        fs::create_dir_all(&backup)?;
        for name in STATE {
            let from = self.roaming.join(name);
            match while_held(held, || fs::copy(&from, backup.join(name))) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        Ok(())
    }

    /// True when every file is back. One that is back leaves the backup, so that a later try for
    /// the others does not undo what was done since. A file that is not in the backup is new and
    /// no harm: an older version can read it.
    fn restore(&self) -> bool {
        let mut all = true;
        for name in STATE {
            let from = self.updates.join(BACKUP).join(name);
            let done = match fs::read(&from) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error),
                Ok(bytes) => write_within(&self.roaming.join(name), &bytes, AT_START)
                    .and_then(|()| while_held(AT_START, || fs::remove_file(&from))),
            };
            all &= done.is_ok();
        }
        all
    }

    fn mark_bad(&self, version: &str) -> bool {
        let (mut file, found) = SettingsFile::open(&self.roaming);
        if found == Recovered::Unreadable {
            // Saving now would put the defaults over the settings of the user.
            return false;
        }
        if file.get().bad_app_version.as_deref() == Some(version) {
            return true;
        }
        let mut settings = file.get().clone();
        settings.bad_app_version = Some(version.into());
        file.set(settings);
        file.problem().is_none()
    }

    /// Removes the downloads, except that of `keep`.
    pub fn forget(&self, keep: Option<&Manifest>) {
        for entry in fs::read_dir(&self.updates).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let goes = match keep {
                Some(found) => name.contains(".zip") && !name.starts_with(&found.sha256),
                None => name.contains(".zip") || name.starts_with(STAGED),
            };
            if goes {
                let _ = while_held(AT_START, || fs::remove_file(entry.path()));
            }
        }
    }

    /// Removes what earlier updates left. Only for a program that has drawn its first frame.
    pub fn clean_up(&self, files: &Files) {
        if files.is_spare || self.is_swapping() || self.has_unconfirmed() {
            return;
        }
        for file in [&files.new, &files.old, &files.bad] {
            let _ = fs::remove_file(file);
        }
        let _ = fs::remove_dir_all(self.updates.join(BACKUP));
    }
}

/// Only this error counts. A folder without rights must not look like a swap that never ends.
pub(super) fn is_locked(error: &io::Error) -> bool {
    error.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0.cast_signed())
}

/// Whether two paths name one program, even if it is missing at the moment.
fn is_same(one: &Path, other: &Path) -> bool {
    let whole = |path: &Path| {
        let folder = path
            .parent()
            .and_then(|folder| fs::canonicalize(folder).ok());
        let name = path.file_name().map(|name| name.to_ascii_lowercase());
        folder.zip(name)
    };
    whole(one).is_some_and(|one| Some(one) == whole(other))
}
