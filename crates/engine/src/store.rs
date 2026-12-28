//! Files that hold state. A power loss leaves the old content or the new one, never a half.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION, ERROR_USER_MAPPED_FILE,
};
use windows::Win32::System::SystemInformation::GetLocalTime;

/// How long a small file may be held by another program, such as an antivirus.
pub(crate) const HELD: Duration = Duration::from_secs(2);

/// The same for a file that was held a moment ago.
const RETRY: Duration = Duration::from_millis(100);

/// How long to wait for a file. Tests take short times.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Waits {
    /// For another program to let go of it.
    pub held: Duration,
    /// Before a failed write is tried again.
    pub again: Duration,
}

impl Default for Waits {
    fn default() -> Waits {
        Waits {
            held: HELD,
            again: Duration::from_secs(5),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovered {
    /// The file was fine, or there was none yet.
    No,
    /// The file was damaged or gone, and the one before it was used.
    FromBackup,
    /// Nothing readable was left.
    Lost,
    /// Another program holds the file or its backup. It may be fine, so it must be read again, or
    /// moved away with `move_unreadable`, before anything is written in its place.
    Unreadable,
}

/// Replaces the file and keeps the previous one as `<name>.bak`. The folder is made if needed.
/// Two writes to one path must not run at the same time.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_within(path, bytes, HELD)
}

pub(crate) fn write_within(path: &Path, bytes: &[u8], held: Duration) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    // One limit for all steps, so that the caller knows how long it may take.
    let started = Instant::now();
    let left = || held.saturating_sub(started.elapsed());
    let new = beside(path, ".tmp");
    write_flushed(&new, bytes, left())?;
    // Copied and not renamed, so that the file itself is there at every moment.
    match while_held(left(), || fs::read(path)) {
        Ok(previous) => {
            let copy = beside(path, ".bak.tmp");
            write_flushed(&copy, &previous, left())?;
            replace(&copy, &beside(path, ".bak"), left())?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    replace(&new, path, left())
}

fn replace(from: &Path, to: &Path, held: Duration) -> io::Result<()> {
    make_writable(to);
    while_held(held, || fs::rename(from, to))
}

/// Takes the read-only mark off a file of ours. A backup or a synced folder can bring it back with
/// one, and Windows answers as if there were no right to write.
#[expect(
    clippy::permissions_set_readonly_false,
    reason = "on Windows it only takes the mark off"
)]
pub(crate) fn make_writable(path: &Path) {
    let Ok(about) = fs::symlink_metadata(path) else {
        return;
    };
    let mut rights = about.permissions();
    if about.is_file() && rights.readonly() {
        rights.set_readonly(false);
        // If it cannot be done, the write tells why.
        let _ = fs::set_permissions(path, rights);
    }
}

/// Deletes a file that lies where a folder of ours has to be. Only for places inside the data
/// folder.
pub(crate) fn clear_way(folder: &Path) {
    if fs::symlink_metadata(folder).is_ok_and(|about| about.is_file()) {
        make_writable(folder);
        // If it stays, making the folder tells why.
        let _ = fs::remove_file(folder);
    }
}

/// One limit for several files in a row.
pub(crate) struct Patience(Instant);

impl Patience {
    pub fn new(whole: Duration) -> Patience {
        Patience(Instant::now() + whole)
    }

    pub fn left(&self) -> Duration {
        self.0.saturating_duration_since(Instant::now())
    }
}

/// Reads a JSON file, or its backup if the file is damaged or gone. A damaged file is moved to a
/// dated name, so that the next write cannot put it in the place of the good backup.
pub fn read_or_backup<T: DeserializeOwned>(path: &Path) -> (Option<T>, Recovered) {
    read_within(path, HELD)
}

pub(crate) fn read_within<T: DeserializeOwned>(
    path: &Path,
    held: Duration,
) -> (Option<T>, Recovered) {
    let started = Instant::now();
    let left = || held.saturating_sub(started.elapsed());
    let file = read(path, held);
    if let Found::Good(value) = file {
        return (Some(value), Recovered::No);
    }
    let backup = read(&beside(path, ".bak"), left());
    if let (Found::Nothing, Found::Nothing) = (&file, &backup) {
        return (None, Recovered::No);
    }
    if let Found::Damaged = file {
        // If it cannot be moved it stays where it is, and the value is still right.
        let _ = while_held(left(), || fs::rename(path, dated(path)));
    }
    match (file, backup) {
        (Found::Unreadable, Found::Good(value)) => (Some(value), Recovered::Unreadable),
        (_, Found::Good(value)) => (Some(value), Recovered::FromBackup),
        (Found::Unreadable, _) | (_, Found::Unreadable) => (None, Recovered::Unreadable),
        _ => (None, Recovered::Lost),
    }
}

/// Moves the file and its backup to a dated name if they still cannot be read, so that a write
/// does not put an end to them.
pub(crate) fn move_unreadable(path: &Path) -> io::Result<()> {
    for path in [path, &beside(path, ".bak")] {
        match fs::read(path) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => fs::rename(path, dated(path))?,
        }
    }
    Ok(())
}

/// When a state file was written last, and what came of it.
pub(crate) struct Saving {
    pub waits: Waits,
    /// Something is not on the disk yet.
    pub unsaved: bool,
    pub problem: Option<io::Error>,
    tried: Instant,
}

impl Saving {
    pub fn new(waits: Waits, problem: Option<io::Error>) -> Saving {
        Saving {
            waits,
            unsaved: false,
            problem,
            tried: Instant::now(),
        }
    }

    /// How long a write may wait. After one that failed the file is likely held for long, and the
    /// caller is not kept waiting each time.
    pub fn patience(&self) -> Duration {
        if self.problem.is_some() {
            self.waits.held.min(RETRY)
        } else {
            self.waits.held
        }
    }

    /// The same for reading a file that was held at the start.
    pub fn reading(&self) -> Duration {
        if self.is_due() {
            self.patience()
        } else {
            self.waits.held
        }
    }

    pub fn is_due(&self) -> bool {
        self.tried.elapsed() >= self.waits.again
    }

    /// A write failed just now. Another would only make the caller wait for nothing.
    pub fn must_rest(&self) -> bool {
        self.problem.is_some() && !self.is_due()
    }

    pub fn note(&mut self, written: io::Result<()>) {
        self.problem = written.err();
        self.unsaved = self.problem.is_some();
        self.tried = Instant::now();
    }

    /// The file could be read again, or not. What is unsaved stays so.
    pub fn note_reading(&mut self, problem: Option<io::Error>) {
        self.problem = problem;
        self.tried = Instant::now();
    }
}

pub(crate) fn held_by_another() -> io::Error {
    io::Error::other("another program holds the file")
}

/// Tries again while another program holds the file, which an antivirus does with new ones.
pub(crate) fn while_held<T>(
    limit: Duration,
    mut action: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    let started = Instant::now();
    loop {
        match action() {
            Err(error) if is_held(&error) && started.elapsed() < limit => {
                thread::sleep(Duration::from_millis(250).min(limit));
            }
            result => return result,
        }
    }
}

pub(crate) fn is_held(error: &io::Error) -> bool {
    [
        ERROR_ACCESS_DENIED,
        ERROR_SHARING_VIOLATION,
        ERROR_LOCK_VIOLATION,
        ERROR_USER_MAPPED_FILE,
    ]
    .iter()
    .any(|held| error.raw_os_error() == Some(held.0.cast_signed()))
}

enum Found<T> {
    Good(T),
    Damaged,
    /// It is there, but Windows does not hand it out.
    Unreadable,
    Nothing,
}

fn read<T: DeserializeOwned>(path: &Path, held: Duration) -> Found<T> {
    match while_held(held, || fs::read(path)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_or(Found::Damaged, Found::Good),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Found::Nothing,
        Err(_) => Found::Unreadable,
    }
}

fn write_flushed(path: &Path, bytes: &[u8], held: Duration) -> io::Result<()> {
    make_writable(path);
    let mut file = while_held(held, || File::create(path))?;
    file.write_all(bytes)?;
    file.sync_all()
}

pub(crate) fn beside(path: &Path, ending: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(ending);
    name.into()
}

/// "queue.json" becomes "queue.damaged-20261228-142725.json".
pub(crate) fn dated(path: &Path) -> PathBuf {
    // SAFETY: the call only returns a value.
    let t = unsafe { GetLocalTime() };
    let mut ending = format!(
        "damaged-{:04}{:02}{:02}-{:02}{:02}{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    );
    if let Some(kind) = path.extension() {
        ending = format!("{ending}.{}", kind.to_string_lossy());
    }
    path.with_extension(ending)
}
