//! From an archive to a folder that holds a working program.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use sha2::{Digest, Sha256};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DISABLED_BY_POLICY, ERROR_COMMITMENT_LIMIT,
    ERROR_SYSTEM_INTEGRITY_POLICY_VIOLATION, ERROR_VIRUS_DELETED, ERROR_VIRUS_INFECTED, FILETIME,
    NTSTATUS, STATUS_ACCESS_DENIED, STATUS_DLL_INIT_FAILED, STATUS_DLL_NOT_FOUND, SYSTEMTIME,
};
use windows::Win32::System::Time::FileTimeToSystemTime;
use zip::ZipArchive;
use zip::result::ZipError;

use super::source::Release;
use super::{Busy, Tool, Trouble};
use crate::net::{Net, NetError, file_reason};
use crate::process::{Child, Line};
use crate::store::{is_held, while_held};

/// An antivirus looks through all files of a program at its first start.
const FIRST_START: Duration = Duration::from_secs(120);
/// An antivirus holds new files for a moment, which keeps their folder from being renamed.
const RENAME: Duration = Duration::from_secs(15);

/// Lies in each version and says which files belong to it, with their sizes.
const FILES: &str = "files.json";
/// Lies in a version whose name says nothing, and holds one for people.
const SAID: &str = "version.txt";

/// Names that begin with a dot are never versions.
const DOWNLOADS: &str = ".download";
const NEW: &str = ".new";
const OLD: &str = ".old-";

/// What an installation needs besides the release itself.
pub(super) struct Place<'a> {
    pub net: &'a Net,
    pub tool: Tool,
    /// The folder with the versions of this tool.
    pub folder: &'a Path,
    pub stop: &'a AtomicBool,
    /// How long to wait before a program that did not start is started again.
    pub second_start: Duration,
}

impl Place<'_> {
    /// Returns the name of the new folder. Until then nothing that is in use has changed.
    pub fn install(
        &self,
        release: &Release,
        sha256: &str,
        mut tell: impl FnMut(Busy),
    ) -> Result<String, Trouble> {
        let name = format!("{}.zip", release.version);
        let downloads = self.folder.join(DOWNLOADS);
        forget_others(&downloads, &name);
        let archive = downloads.join(&name);
        // It is there if an earlier installation got this far.
        if !archive.is_file() {
            let seen = |done, total| tell(Busy::Fetching { done, total });
            release.fetch(self.net, &archive, seen, self.stop)?;
        }
        tell(Busy::Unpacking);
        if sha256_of(&archive)? != sha256 {
            let _ = fs::remove_file(&archive);
            return Err(Trouble::Mismatch);
        }

        let new = self.folder.join(NEW);
        let made = self.unpack(&archive, &new).and_then(|()| {
            tell(Busy::Installing);
            let said = self.starts_at_last(&new)?;
            if let Some(date) = said.as_deref().and_then(build_date) {
                // Without it the day of the installation is told.
                let _ = fs::write(new.join(SAID), date);
            }
            let name = free_name(self.folder, &release.version);
            while_held(RENAME, || fs::rename(&new, self.folder.join(&name)))?;
            Ok(name)
        });
        if made.is_err() {
            let _ = fs::remove_dir_all(&new);
        }
        // Kept only when it is worth another try.
        if !matches!(made, Err(Trouble::Later(_))) {
            let _ = fs::remove_file(&archive);
        }
        made
    }

    fn unpack(&self, archive: &Path, to: &Path) -> Result<(), Trouble> {
        if to.exists() {
            while_held(RENAME, || fs::remove_dir_all(to))?;
        }
        fs::create_dir_all(to)?;
        if self.tool == Tool::GalleryDl {
            return self.take_program(archive, to);
        }
        let unreadable = |error| match error {
            ZipError::Io(error) => Trouble::from(error),
            other => Trouble::Bad(format!("its archive cannot be read ({other})")),
        };
        let mut files = Files::new();
        let mut zip = ZipArchive::new(File::open(archive)?).map_err(unreadable)?;
        for index in 0..zip.len() {
            if self.stop.load(Ordering::Relaxed) {
                return Err(NetError::Stopped.into());
            }
            let mut entry = zip.by_index(index).map_err(unreadable)?;
            let Some(name) = entry.enclosed_name().filter(|_| !entry.is_symlink()) else {
                return Err(Trouble::Bad("its archive writes outside its folder".into()));
            };
            let Some(name) = self.tool.kept(&name) else {
                continue;
            };
            let target = to.join(&name);
            if entry.is_dir() {
                fs::create_dir_all(target)?;
                continue;
            }
            if let Some(folder) = target.parent() {
                fs::create_dir_all(folder)?;
            }
            let mut file = File::create(target)?;
            let size = io::copy(&mut entry, &mut file)?;
            // The folder gets its final name later, and that name has to stand for whole files.
            file.sync_all()?;
            files.insert(with_slashes(&name), size);
        }
        let mut programs = self.tool.programs().iter();
        if !programs.all(|program| files.contains_key(*program)) {
            return Err(Trouble::Bad("its archive lacks the program".into()));
        }
        write_list(&files, to)
    }

    /// For a tool that comes as one program without an archive around it.
    fn take_program(&self, program: &Path, to: &Path) -> Result<(), Trouble> {
        let mut files = Files::new();
        for name in self.tool.programs() {
            let target = to.join(name);
            let size = while_held(RENAME, || fs::copy(program, &target))?;
            File::options().write(true).open(&target)?.sync_all()?;
            files.insert((*name).into(), size);
        }
        write_list(&files, to)
    }

    /// A version is given up for good only if it fails twice, some seconds apart, with all of its
    /// files there. A single failure can come from an antivirus or a computer short of memory.
    fn starts_at_last(&self, folder: &Path) -> Result<Option<String>, Trouble> {
        let try_once = || match self.starts(folder) {
            Err(Trouble::Bad(_)) if !is_whole(self.tool, folder) => {
                let reason = "Windows or an antivirus removed a part of it";
                Err(Trouble::Later(reason.into()))
            }
            result => result,
        };
        let first = try_once();
        if !matches!(first, Err(Trouble::Bad(_))) {
            return first;
        }
        let failed = Instant::now();
        while failed.elapsed() < self.second_start && !self.stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(50));
        }
        try_once()
    }

    /// Starts each program once with its version switch. Returns the first line of the first one.
    pub fn starts(&self, folder: &Path) -> Result<Option<String>, Trouble> {
        let (send, lines) = mpsc::channel();
        for program in self.tool.programs() {
            let args: Vec<_> = self.tool.version_switch().iter().map(Into::into).collect();
            let send = send.clone();
            let hear = move |line| {
                if let Line::Out(text) = line {
                    let _ = send.send(text);
                }
            };
            let child = Child::start(&folder.join(program), &args, &[], hear).map_err(|error| {
                if may_start_later(&error) {
                    Trouble::Later(format!(
                        "Windows or an antivirus blocked {program} ({error})"
                    ))
                } else {
                    Trouble::Bad(format!("{program} does not start ({error})"))
                }
            })?;
            let started = Instant::now();
            let code = loop {
                if let Some(code) = child.wait(Duration::from_millis(200)) {
                    break code;
                }
                if self.stop.load(Ordering::Relaxed) {
                    child.stop();
                    return Err(NetError::Stopped.into());
                }
                if started.elapsed() > FIRST_START {
                    child.stop();
                    return Err(Trouble::Later(format!("{program} took too long to start")));
                }
            };
            if NOT_ITS_FAULT.iter().any(|status| status.0 == code) {
                return Err(Trouble::Later(format!(
                    "Windows could not start {program} (code {code:#x})"
                )));
            }
            if code != 0 {
                return Err(Trouble::Bad(format!(
                    "{program} does not start (code {code})"
                )));
            }
        }
        Ok(lines.try_iter().next())
    }
}

fn write_list(files: &Files, to: &Path) -> Result<(), Trouble> {
    let list = serde_json::to_vec(files).map_err(io::Error::from)?;
    let mut file = File::create(to.join(FILES))?;
    file.write_all(&list)?;
    file.sync_all()?;
    Ok(())
}

/// Codes with which Windows ends a program that never got to run.
const NOT_ITS_FAULT: [NTSTATUS; 3] = [
    STATUS_ACCESS_DENIED,
    STATUS_DLL_NOT_FOUND,
    STATUS_DLL_INIT_FAILED,
];

/// Whether a start failed for a reason that lies with this computer and can pass.
fn may_start_later(error: &io::Error) -> bool {
    let passing = [
        ERROR_VIRUS_INFECTED,
        ERROR_VIRUS_DELETED,
        ERROR_ACCESS_DISABLED_BY_POLICY,
        ERROR_SYSTEM_INTEGRITY_POLICY_VIOLATION,
        ERROR_COMMITMENT_LIMIT,
    ];
    is_held(error)
        || error.kind() == io::ErrorKind::NotFound
        || (passing.iter()).any(|code| error.raw_os_error() == Some(code.0.cast_signed()))
}

/// Paths inside a version, with forward slashes, and sizes.
type Files = BTreeMap<String, u64>;

/// Whether every file of a version is there with its size. A folder without a list is not whole.
/// It costs one look into each folder and none at each file, so a lease can afford it.
pub(super) fn is_whole(tool: Tool, folder: &Path) -> bool {
    let listed = fs::read(folder.join(FILES))
        .ok()
        .and_then(|list| serde_json::from_slice::<Files>(&list).ok());
    let Some(listed) = listed else {
        return false;
    };
    let mut there = Files::new();
    let mut programs = tool.programs().iter();
    collect(folder, "", &mut there).is_ok()
        && programs.all(|program| listed.contains_key(*program))
        && listed
            .iter()
            .all(|(name, size)| there.get(name) == Some(size))
}

fn collect(folder: &Path, inside: &str, files: &mut Files) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = format!("{inside}{}", entry.file_name().to_string_lossy());
        // On Windows both come with the entry itself, so the file is not opened.
        if entry.file_type()?.is_dir() {
            collect(&entry.path(), &format!("{name}/"), files)?;
        } else {
            files.insert(name, entry.metadata()?.len());
        }
    }
    Ok(())
}

fn with_slashes(path: &Path) -> String {
    let parts: Vec<_> = path.iter().map(|part| part.to_string_lossy()).collect();
    parts.join("/")
}

impl Tool {
    fn version_switch(self) -> &'static [&'static str] {
        match self {
            Tool::YtDlp => &["--ignore-config", "--no-plugin-dirs", "--version"],
            Tool::Ffmpeg => &["-version"],
            Tool::Deno => &["--version"],
            Tool::GalleryDl => &["--config-ignore", "--version"],
        }
    }

    /// Where a file of the archive goes, or None if it is not needed. ffmpeg's archive holds one
    /// folder with everything in it, of which only the programs and the licence are kept.
    fn kept(self, name: &Path) -> Option<PathBuf> {
        if self != Tool::Ffmpeg {
            return Some(name.into());
        }
        let inner: PathBuf = name.components().skip(1).collect();
        let program = inner.strip_prefix("bin").ok();
        match program {
            Some(file) if file.as_os_str().is_empty() || file == "ffplay.exe" => None,
            Some(file) => Some(file.into()),
            None => (inner == Path::new("LICENSE.txt")).then_some(inner),
        }
    }
}

/// Folders that hold a version, the newest first.
pub(super) fn versions(folder: &Path) -> Vec<String> {
    let mut found: Vec<_> = names(folder)
        .into_iter()
        .filter(|name| !name.starts_with('.'))
        .map(|name| (made(&folder.join(&name)), name))
        .collect();
    found.sort();
    found.into_iter().rev().map(|(_, name)| name).collect()
}

/// When a version was unpacked.
pub(super) fn made(folder: &Path) -> Option<SystemTime> {
    fs::metadata(folder).ok()?.modified().ok()
}

/// Removes each version that `used` does not name, and what earlier installations left. What
/// Windows does not let go stays until the next time.
pub(super) fn tidy(folder: &Path, used: &[String]) {
    for name in names(folder) {
        let path = folder.join(&name);
        if name.starts_with('.') {
            if name != DOWNLOADS {
                let _ = fs::remove_dir_all(path);
            }
        } else if !used.contains(&name) {
            // Renamed first: that works only as a whole, so no half of a version can be left.
            let old = folder.join(format!("{OLD}{name}"));
            if fs::rename(path, &old).is_ok() {
                let _ = fs::remove_dir_all(old);
            }
        }
    }
}

/// The version a folder holds: "2.9.10~2" is a second copy of 2.9.10.
pub(super) fn version_of(folder: &str) -> &str {
    folder
        .split_once('~')
        .map_or(folder, |(version, _)| version)
}

/// The version for people. ffmpeg is built anew each day, and its name here is only a checksum, so
/// the day it was built is told, or else the day it was installed.
pub(super) fn shown_version(tool: Tool, folder: &Path, name: &str) -> String {
    if tool != Tool::Ffmpeg {
        return version_of(name).into();
    }
    let said = fs::read_to_string(folder.join(SAID)).ok();
    said.filter(|said| said.len() == 10)
        .or_else(|| made(folder).and_then(day))
        .unwrap_or_else(|| version_of(name).into())
}

/// "2026-12-27" from "ffmpeg version N-130994-gbce9601cf5-20261227 Copyright (c) ...".
fn build_date(line: &str) -> Option<String> {
    let version = line.strip_prefix("ffmpeg version ")?.split(' ').next()?;
    let date = version.rsplit('-').next()?;
    let is_date = date.len() == 8 && date.starts_with("20") && date.parse::<u32>().is_ok();
    is_date.then(|| format!("{}-{}-{}", &date[..4], &date[4..6], &date[6..]))
}

fn day(time: SystemTime) -> Option<String> {
    let since = time.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    // Windows counts in steps of 100 nanoseconds from the year 1601.
    let steps = (since.as_secs() + 11_644_473_600).checked_mul(10_000_000)?;
    let time = FILETIME {
        dwLowDateTime: steps as u32,
        dwHighDateTime: (steps >> 32) as u32,
    };
    let mut date = SYSTEMTIME::default();
    // SAFETY: both live through the call.
    unsafe { FileTimeToSystemTime(&time, &mut date) }.ok()?;
    let SYSTEMTIME {
        wYear,
        wMonth,
        wDay,
        ..
    } = date;
    Some(format!("{wYear:04}-{wMonth:02}-{wDay:02}"))
}

/// Nothing is ever written over a version, so a second copy gets a number.
fn free_name(folder: &Path, version: &str) -> String {
    let numbered = (2..).map(|n: u32| format!("{version}~{n}"));
    std::iter::once(version.to_owned())
        .chain(numbered)
        .find(|name| !folder.join(name).exists())
        .unwrap_or_default()
}

fn names(folder: &Path) -> Vec<String> {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect()
}

/// Removes the downloads of other versions, which nobody will finish.
fn forget_others(downloads: &Path, archive: &str) {
    for entry in fs::read_dir(downloads).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.strip_suffix(".partial").unwrap_or(&name) != archive {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn sha256_of(path: &Path) -> io::Result<String> {
    let mut file = while_held(RENAME, || File::open(path))?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 128 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

impl From<io::Error> for Trouble {
    fn from(error: io::Error) -> Trouble {
        Trouble::Later(file_reason(&error))
    }
}

impl From<NetError> for Trouble {
    fn from(error: NetError) -> Trouble {
        Trouble::Later(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_of_ffmpeg_is_named_by_its_day() {
        let said = "ffmpeg version N-130994-gbce9601cf5-20261227 Copyright (c) 2000-2026";
        assert_eq!(build_date(said).as_deref(), Some("2026-12-27"));
        assert_eq!(build_date("ffmpeg version 8.1 Copyright (c)"), None);
        let new_year = SystemTime::UNIX_EPOCH + Duration::from_secs(1_798_761_600);
        assert_eq!(day(new_year).as_deref(), Some("2027-01-01"));
    }

    #[test]
    fn what_windows_forbids_can_pass() {
        // Forbidden by policy, by Smart App Control, and no memory left.
        for code in [1260, 4551, 1455] {
            assert!(may_start_later(&io::Error::from_raw_os_error(code)));
        }
        // Not a program.
        assert!(!may_start_later(&io::Error::from_raw_os_error(193)));
    }
}
