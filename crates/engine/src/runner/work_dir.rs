//! The folder one job works in. Only files in it are ever deleted.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use windows::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_HIDDEN, FILE_FLAG_DELETE_ON_CLOSE, FILE_GENERIC_WRITE,
    GetDiskFreeSpaceExW, GetVolumePathNameW,
};
use windows::core::PCWSTR;

use super::whole::{Bad, Cuts, inspect};
use crate::place::is_picture_ending;
use crate::queue::{SavedFile, Unprepared};
use crate::store::{HELD, clear_way, while_held, write_atomic};
use crate::ytdlp::{Choice, Container, Kind};

/// Every file of yt-dlp begins like this, see `download_args`.
const MEDIA: &str = "media.";
/// What ffmpeg makes of a recording.
pub(super) const KEPT: &str = "kept.mkv";
/// What is made of a finished download for editing.
const PREPARED: &str = "prepared.";
/// For the temporary files of the programs. yt-dlp puts a copy of all cookies there.
const TEMP: &str = "tmp";
/// Between the name of a file and the number of its piece.
pub(super) const PIECE: &str = ".part-Frag";
const FINISHED: &str = "finished.json";
/// A reason for `Unprepared::Failed`.
pub(super) const DISK_FULL: &str = "the disk is full";

/// Endings of files that stand beside the media and are not media.
const BESIDE: [&str; 8] = ["srt", "vtt", "ytdl", "jpg", "jpeg", "png", "webp", "json"];
/// Every kind of sound file yt-dlp makes with `--audio-format best`.
const SOUND: [&str; 8] = ["m4a", "mp3", "opus", "ogg", "aac", "flac", "alac", "wav"];

/// Written when a file is whole, so that it is not fetched or converted again if it cannot be put
/// in its place.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Finished {
    pub file: String,
    pub title: String,
    pub id: String,
    /// What it was made for. Another choice needs another file.
    #[serde(default)]
    pub choice: Choice,
    #[serde(default)]
    pub placing: Option<Placing>,
    /// As in `SavedFile`.
    #[serde(default)]
    pub height: Option<u32>,
    /// Whether it is prepared for editing, and named for it. The setting may change until the file
    /// is in its place.
    #[serde(default)]
    pub for_editing: bool,
    /// The file that was made of it. Only a whole one is noted here.
    #[serde(default)]
    pub prepared: Option<String>,
    /// Like `height`, of that file.
    #[serde(default)]
    pub prepared_height: Option<u32>,
    /// As in `SavedFile`.
    #[serde(default)]
    pub unprepared: Option<Unprepared>,
}

/// Written before each attempt to move the file to its place. The app can end right after the
/// move, before the queue knows of it.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Placing {
    pub from: PathBuf,
    pub to: PathBuf,
    pub bytes: u64,
    pub without_subs: bool,
}

impl Finished {
    /// The file to save.
    pub fn best(&self) -> &str {
        self.prepared.as_ref().unwrap_or(&self.file)
    }

    pub fn best_height(&self) -> Option<u32> {
        let prepared = self.prepared.as_ref().and(self.prepared_height);
        prepared.or(self.height)
    }

    /// The download alone, for a drive that has no room for the larger file made of it.
    pub fn plain(&self, dir: &Path) -> Option<Finished> {
        let large = size(&dir.join(self.prepared.as_ref()?))?;
        let is_smaller = size(&dir.join(&self.file)).is_some_and(|size| size < large);
        is_smaller.then(|| Finished {
            prepared: None,
            unprepared: Some(Unprepared::Failed(DISK_FULL.into())),
            ..self.clone()
        })
    }

    /// The sound of a recording, which yt-dlp does not convert. It is made a WAV if that was chosen,
    /// for editing or not.
    pub fn is_sound_for_wav(&self) -> bool {
        let Choice {
            kind, container, ..
        } = &self.choice;
        self.file == KEPT && *kind == Kind::Audio && *container == Container::Wav
    }

    /// After a failure too: this time there may be more room, for instance.
    pub fn is_to_prepare(&self) -> bool {
        (self.for_editing || self.is_sound_for_wav())
            && self.prepared.is_none()
            && !is_picture_ending(Path::new(&self.file))
            && self.unprepared != Some(Unprepared::Skipped)
    }

    fn open(dir: &Path, choice: &Choice) -> Option<Finished> {
        let finished = fs::read(dir.join(FINISHED)).ok()?;
        let finished: Finished = serde_json::from_slice(&finished).ok()?;
        (finished.choice == *choice).then_some(finished)
    }

    /// The saved file, if an earlier run has moved it and could not tell.
    pub fn placed(dir: &Path, choice: &Choice) -> Option<SavedFile> {
        let finished = Finished::open(dir, choice)?;
        let placing = finished.placing.clone()?;
        let is_moved = !placing.from.exists() && size(&placing.to) == Some(placing.bytes);
        is_moved.then_some(SavedFile {
            path: placing.to,
            bytes: placing.bytes,
            without_subs: placing.without_subs,
            height: finished.best_height(),
            unprepared: finished.unprepared,
        })
    }

    pub fn read(dir: &Path, choice: &Choice) -> Option<Finished> {
        let mut finished = Finished::open(dir, choice)?;
        let is_there = |name: &String| {
            let plain = Path::new(name)
                .file_name()
                .is_some_and(|plain| *plain == **name);
            plain && size(&dir.join(name)).is_some_and(|size| size > 0)
        };
        finished.prepared.take_if(|name| !is_there(name));
        is_there(&finished.file).then_some(finished)
    }

    pub fn write(&self, dir: &Path) -> io::Result<()> {
        write_atomic(&dir.join(FINISHED), &serde_json::to_vec(self)?)
    }
}

/// The name of the file for editing.
pub(super) fn prepared(ending: &str) -> String {
    format!("{PREPARED}{ending}")
}

/// Deletes what was made for editing, whole or not.
pub(super) fn drop_prepared(dir: &Path) -> io::Result<()> {
    for (name, path) in files(dir) {
        if name.starts_with(PREPARED) {
            while_held(HELD, || fs::remove_file(&path))?;
        }
    }
    Ok(())
}

/// Makes an empty folder for temporary files.
pub(super) fn make_temp(dir: &Path) -> io::Result<PathBuf> {
    clear_way(dir);
    drop_temp(dir)?;
    let temp = dir.join(TEMP);
    fs::create_dir_all(&temp)?;
    Ok(temp)
}

/// Deletes the temporary files, and the work folder too if it is empty then.
pub(crate) fn drop_temp(dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(dir.join(TEMP)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    // Fails if something is in it.
    let _ = fs::remove_dir(dir);
    Ok(())
}

/// Makes the folder. `fresh` empties it: what is there belongs to a choice that no longer holds.
pub(super) fn prepare(dir: &Path, fresh: bool) -> io::Result<()> {
    clear_way(dir);
    if fresh && dir.exists() {
        fs::remove_dir_all(dir)?;
    }
    fs::create_dir_all(dir)
}

/// Lets a video that comes in pieces be put together anew from its whole pieces. yt-dlp would add
/// to what is joined already, but a run that was cut off can have left a piece in it twice or by
/// half. Anything else goes on where it was.
pub(super) fn drop_joined(dir: &Path, cuts: &mut Cuts) -> io::Result<()> {
    // The app may have been killed before it looked at them.
    let joined: BTreeSet<String> = files(dir)
        .iter()
        .filter_map(|(name, _)| Some(name[..name.find(PIECE)?].to_owned()))
        .filter(|media| dir.join(media).exists())
        .collect();
    for media in joined {
        if let Some(bad) = inspect(dir, &media, cuts) {
            drop_bad(&bad)?;
        }
    }
    drop_pieces(dir);
    let files = files(dir);
    let media = |name: &str| {
        let end = name
            .find(PIECE)
            .or_else(|| name.strip_suffix(".ytdl").map(str::len));
        end.map(|end| name[..end].to_owned())
    };
    let in_pieces: BTreeSet<String> = files.iter().filter_map(|(name, _)| media(name)).collect();
    for (name, path) in files {
        let is_joined = [".part", ".ytdl"].iter().any(|ending| {
            let media = name.strip_suffix(ending);
            media.is_some_and(|media| in_pieces.contains(media))
        });
        let is_half = name.contains(PIECE) && name.ends_with(".part");
        if is_joined || is_half {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

pub(super) fn drop_bad(bad: &Bad) -> io::Result<()> {
    for file in &bad.files {
        match while_held(HELD, || fs::remove_file(file)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

/// Deletes the pieces of those files that are whole.
pub(super) fn drop_pieces(dir: &Path) {
    for (name, path) in files(dir) {
        let media = name.find(PIECE).map(|end| dir.join(&name[..end]));
        if media.is_some_and(|media| media.exists()) {
            // What stays goes with the folder.
            let _ = fs::remove_file(path);
        }
    }
}

/// Removes what a stopped conversion has left. yt-dlp would take half a file for a whole one.
pub(super) fn drop_half_converted(dir: &Path, container: Container) -> io::Result<()> {
    let target: &[&str] = match container {
        Container::M4a => &["m4a"],
        Container::Mp3 => &["mp3"],
        Container::Opus => &["opus"],
        Container::Wav => &["wav"],
        Container::Original | Container::Mp4 | Container::Mkv | Container::Webm => &SOUND,
    };
    for (name, path) in files(dir) {
        let ending = name.rsplit('.').next().unwrap_or_default();
        let is_target = name.starts_with(MEDIA) && target.contains(&ending);
        // "media.251.temp.mp3" and "media.251.orig.mp3".
        let mut steps = name.rsplit('.').skip(1);
        let is_step = steps
            .next()
            .is_some_and(|step| step == "temp" || step == "orig");
        let is_partial = ["part", "ytdl"].contains(&ending) || ending.starts_with("part-Frag");
        if is_target || (is_step && !is_partial) {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

/// The largest file of a recording, whether yt-dlp had finished it or not.
pub(super) fn recording(dir: &Path) -> Option<PathBuf> {
    let media = files(dir).into_iter().filter(|(name, _)| {
        let ending = name.rsplit('.').next().unwrap_or_default();
        name.starts_with(MEDIA) && !BESIDE.contains(&ending)
    });
    media
        .filter_map(|(_, path)| Some((size(&path).filter(|size| *size > 0)?, path)))
        .max()
        .map(|(_, path)| path)
}

/// The converted subtitles with their languages: "media.137+140.en.srt".
pub(super) fn subtitles(dir: &Path) -> Vec<(String, PathBuf)> {
    let found: BTreeMap<String, PathBuf> = files(dir)
        .into_iter()
        .filter_map(|(name, path)| {
            let stem = name.strip_prefix(MEDIA)?.strip_suffix(".srt")?;
            let (_, lang) = stem.rsplit_once('.')?;
            size(&path).filter(|size| *size > 0)?;
            Some((lang.to_owned(), path))
        })
        .collect();
    found.into_iter().collect()
}

/// The bytes of all files in it.
pub(crate) fn bytes(dir: &Path) -> u64 {
    files(dir).iter().filter_map(|(_, path)| size(path)).sum()
}

/// Asked of the file itself, since the list of a folder is behind while a file is written.
pub(super) fn size(path: &Path) -> Option<u64> {
    let about = fs::metadata(path).ok()?;
    about.is_file().then_some(about.len())
}

/// Free bytes on the disk of this folder, for this user. None if Windows does not tell.
pub(super) fn free_space(dir: &Path) -> Option<u64> {
    let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: the text ends with a zero, and both it and `free` outlive the call.
    unsafe { GetDiskFreeSpaceExW(PCWSTR(path.as_ptr()), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

/// Makes a small file in the user's folder, which Windows deletes when it is closed.
pub(super) fn try_folder(folder: &Path, job: &str) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    options.access_mode(FILE_GENERIC_WRITE.0 | DELETE.0);
    options.attributes(FILE_ATTRIBUTE_HIDDEN.0);
    options.custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0);
    options
        .open(folder.join(format!(".blinksave-{job}.try")))?
        .write_all(b"Blinksave")
}

/// Whether moving a file from one folder to the other has to copy it. If Windows does not tell,
/// they count as one drive.
pub(super) fn is_elsewhere(one: &Path, other: &Path) -> bool {
    let drive = |path: &Path| {
        let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut drive = vec![0; path.len().max(260)];
        // SAFETY: the text ends with a zero and outlives the call.
        unsafe { GetVolumePathNameW(PCWSTR(path.as_ptr()), &mut drive) }.ok()?;
        let drive = String::from_utf16_lossy(&drive);
        Some(drive.trim_end_matches('\0').to_lowercase())
    };
    drive(one)
        .zip(drive(other))
        .is_some_and(|(one, other)| one != other)
}

pub(super) fn files(dir: &Path) -> Vec<(String, PathBuf)> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_pieces_are_used_again() {
        let dir = std::env::temp_dir().join(format!("blinksave-pieces-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        // The first is whole, the second was being joined, the third was never in pieces.
        for name in [
            "media.a+b.fa.mp4",
            "media.a+b.fa.mp4.part-Frag1",
            "media.a+b.fb.m4a.part",
            "media.a+b.fb.m4a.ytdl",
            "media.a+b.fb.m4a.part-Frag1",
            "media.a+b.fb.m4a.part-Frag2.part",
            "media.22.mp4.part",
        ] {
            fs::write(dir.join(name), name).unwrap();
        }
        drop_joined(&dir, &mut Cuts::default()).unwrap();
        let mut left: Vec<String> = files(&dir).into_iter().map(|(name, _)| name).collect();
        left.sort();
        let expected = [
            "media.22.mp4.part",
            "media.a+b.fa.mp4",
            "media.a+b.fb.m4a.part-Frag1",
        ];
        assert_eq!(left, expected);
        fs::remove_dir_all(&dir).unwrap();
    }
}
