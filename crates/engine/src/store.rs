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
const HELD: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovered {
    /// The file was fine, or there was none yet.
    No,
    /// The file was damaged or gone, and the one before it was used.
    FromBackup,
    /// Nothing readable was left.
    Lost,
}

/// Replaces the file and keeps the previous one as `<name>.bak`. The folder is made if needed.
/// Two writes to one path must not run at the same time.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let new = beside(path, ".tmp");
    write_flushed(&new, bytes)?;
    // Copied and not renamed, so that the file itself is there at every moment.
    match while_held(HELD, || fs::read(path)) {
        Ok(previous) => {
            let copy = beside(path, ".bak.tmp");
            write_flushed(&copy, &previous)?;
            while_held(HELD, || fs::rename(&copy, beside(path, ".bak")))?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    while_held(HELD, || fs::rename(&new, path))
}

/// Reads a JSON file, or its backup if the file is damaged or gone. A damaged file is moved to a
/// dated name, so that the next write cannot put it in the place of the good backup.
pub fn read_or_backup<T: DeserializeOwned>(path: &Path) -> (Option<T>, Recovered) {
    let file = read(path);
    if let Found::Good(value) = file {
        return (Some(value), Recovered::No);
    }
    let backup = read(&beside(path, ".bak"));
    if let (Found::Nothing, Found::Nothing) = (&file, &backup) {
        return (None, Recovered::No);
    }
    if let Found::Damaged = file {
        // If it cannot be moved it stays where it is, and the value is still right.
        let _ = while_held(HELD, || fs::rename(path, dated(path)));
    }
    match backup {
        Found::Good(value) => (Some(value), Recovered::FromBackup),
        _ => (None, Recovered::Lost),
    }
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

fn read<T: DeserializeOwned>(path: &Path) -> Found<T> {
    match while_held(HELD, || fs::read(path)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_or(Found::Damaged, Found::Good),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Found::Nothing,
        Err(_) => Found::Unreadable,
    }
}

fn write_flushed(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = while_held(HELD, || File::create(path))?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn beside(path: &Path, ending: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(ending);
    name.into()
}

/// "queue.json" becomes "queue.damaged-20261228-142725.json".
fn dated(path: &Path) -> PathBuf {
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
