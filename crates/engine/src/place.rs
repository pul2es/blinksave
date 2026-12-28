//! Gives a finished file its name in the user's folder. It never replaces a file.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, ERROR_NOT_SAME_DEVICE};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_WRITE_THROUGH, MOVEFILE_WRITE_THROUGH,
    MoveFileExW, SetFileAttributesW,
};
use windows::core::PCWSTR;

use crate::store::{is_held, write_atomic};

/// In UTF-16 units, as Windows counts, with the " (2)" and the endings.
const LONGEST_NAME: usize = 180;
/// Many programs cannot open a file with a longer path.
const LONGEST_PATH: usize = 259;
/// In a deep folder the name keeps this much all the same.
const SHORTEST_NAME: usize = 60;
const LONGEST_ID: usize = 48;
/// The usual " (2)".
const NUMBER: usize = 4;
/// How long an antivirus may hold the new file.
const HELD: Duration = Duration::from_secs(10);
/// In the work folder: the copies that were begun in the user's folder.
const COPIES: &str = "copies.json";
const COPY_START: &str = ".blinksave-";
const COPY_END: &str = ".part";
/// One write to a slow disk must not take long, since a stop waits for it.
const PIECE: usize = 1024 * 1024;

pub(crate) const NOT_MEDIA: &str = "the site gave a file that is neither video nor sound";
/// Endings of video and sound, and of subtitles.
const MEDIA: [&str; 47] = [
    "3g2", "3gp", "aac", "ac3", "aif", "aiff", "alac", "ape", "asf", "avi", "divx", "dts", "eac3",
    "f4a", "f4v", "flac", "flv", "m2ts", "m4a", "m4b", "m4r", "m4v", "mk3d", "mka", "mkv", "mov",
    "mp1", "mp2", "mp3", "mp4", "mpeg", "mpg", "mts", "mxf", "oga", "ogg", "ogv", "opus", "spx",
    "srt", "ts", "vob", "wav", "weba", "webm", "wma", "wmv",
];

/// Whether a file with this name plays, and does nothing else when it is opened. The site chooses
/// the ending, so nothing else is saved, and the window asks this before it opens a file.
pub fn is_media_ending(path: &Path) -> bool {
    let ending = path.extension().and_then(|ending| ending.to_str());
    ending.is_some_and(|ending| MEDIA.iter().any(|media| media.eq_ignore_ascii_case(ending)))
}

/// Is told what the video is moved from and to, before each attempt.
pub(crate) type Before<'a> = &'a mut dyn FnMut(&Path, &Path) -> io::Result<()>;

/// Moves a video and its subtitles (language and file) to `folder`, as "title [id].mp4" and
/// "title [id].en.srt". All get the same " (2)" if one of the names is taken. Either all are
/// moved or none. A file that is not media is refused, see `is_media_ending`.
pub fn place(
    file: &Path,
    subs: &[(String, PathBuf)],
    folder: &Path,
    title: &str,
    id: &str,
) -> io::Result<PathBuf> {
    let never = AtomicBool::new(false);
    place_unless(&never, file, subs, folder, title, id, &mut |_, _| Ok(()))
}

/// `place` that gives up when `stop` becomes true. Then nothing has been moved.
pub(crate) fn place_unless(
    stop: &AtomicBool,
    file: &Path,
    subs: &[(String, PathBuf)],
    folder: &Path,
    title: &str,
    id: &str,
    before: Before,
) -> io::Result<PathBuf> {
    let mut all = subs.iter().map(|(_, path)| path.as_path()).chain([file]);
    if !all.all(is_media_ending) {
        return Err(io::Error::other(NOT_MEDIA));
    }
    fs::create_dir_all(folder)?;
    let ending = |path: &Path| {
        let ending = path.extension().map(|kind| clean(&kind.to_string_lossy()));
        ending.map_or_else(String::new, |kind| format!(".{kind}"))
    };
    // The video goes last: when it is there, everything is.
    let mut files: Vec<(PathBuf, String)> = subs
        .iter()
        .map(|(lang, path)| (path.clone(), format!(".{}{}", clean(lang), ending(path))))
        .collect();
    files.push((file.to_owned(), ending(file)));

    let longest = files.iter().map(|(_, ending)| units(ending)).max();
    let room = LONGEST_PATH
        .saturating_sub(folder.as_os_str().encode_wide().count() + 1)
        .clamp(SHORTEST_NAME, LONGEST_NAME);
    let stem = stem(
        title,
        id,
        room.saturating_sub(longest.unwrap_or(0) + NUMBER),
    );

    match move_all(stop, &files, folder, &stem, before) {
        Err(error) if is(&error, ERROR_NOT_SAME_DEVICE.0) => {
            place_copies(stop, &files, folder, &stem, before)
        }
        done => done,
    }
}

/// For a folder on another drive.
fn place_copies(
    stop: &AtomicBool,
    files: &[(PathBuf, String)],
    folder: &Path,
    stem: &str,
    before: Before,
) -> io::Result<PathBuf> {
    let copies = Copies::make(stop, files, folder)?;
    let placed = move_all(stop, &copies.0, folder, stem, before)?;
    for (original, _) in files {
        // The work folder is deleted soon anyway.
        let _ = fs::remove_file(original);
    }
    Ok(placed)
}

/// Deletes the copies that a try from this work folder has left when it was cut off.
pub(crate) fn drop_copies(work_dir: &Path) {
    let list = fs::read(work_dir.join(COPIES)).unwrap_or_default();
    let copies: Vec<PathBuf> = serde_json::from_slice(&list).unwrap_or_default();
    let is_ours = |path: &&PathBuf| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        name.starts_with(COPY_START) && name.ends_with(COPY_END)
    };
    for copy in copies.iter().filter(is_ours) {
        let _ = fs::remove_file(copy);
    }
}

/// Copies in the target folder, under hidden names. What is left of them goes at the end.
struct Copies(Vec<(PathBuf, String)>);

impl Copies {
    fn make(stop: &AtomicBool, files: &[(PathBuf, String)], folder: &Path) -> io::Result<Copies> {
        let work_dir = files.first().and_then(|(file, _)| file.parent());
        let work_dir = work_dir.unwrap_or(Path::new(""));
        drop_copies(work_dir);
        // The folder has the name of the job, which no other job ever gets.
        let job = work_dir.file_name().unwrap_or_default().to_string_lossy();
        let name = |number| folder.join(format!("{COPY_START}{job}-{number}{COPY_END}"));
        let names: Vec<PathBuf> = (0..files.len()).map(name).collect();
        // First, so that they are found again even if the app is ended in the middle.
        write_atomic(&work_dir.join(COPIES), &serde_json::to_vec(&names)?)?;

        let mut copies = Copies(Vec::new());
        for ((from, ending), to) in files.iter().zip(names) {
            let _ = fs::remove_file(&to);
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            options.attributes(FILE_ATTRIBUTE_HIDDEN.0);
            // Else the end of a large copy to a slow disk would be one long wait.
            options.custom_flags(FILE_FLAG_WRITE_THROUGH.0);
            let copy = options.open(&to)?;
            copies.0.push((to.clone(), ending.clone()));
            copy_all(stop, from, copy)?;
            show(&to)?;
        }
        Ok(copies)
    }
}

impl Drop for Copies {
    fn drop(&mut self) {
        for (path, _) in &self.0 {
            // Fails for those that were moved on.
            let _ = fs::remove_file(path);
        }
    }
}

fn copy_all(stop: &AtomicBool, from: &Path, mut to: File) -> io::Result<()> {
    let mut from = File::open(from)?;
    let mut buffer = vec![0; PIECE];
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(stopped());
        }
        let read = from.read(&mut buffer)?;
        if read == 0 {
            return to.sync_all();
        }
        to.write_all(&buffer[..read])?;
    }
}

fn move_all(
    stop: &AtomicBool,
    files: &[(PathBuf, String)],
    folder: &Path,
    stem: &str,
    before: Before,
) -> io::Result<PathBuf> {
    let mut number = 0;
    'names: loop {
        number += 1;
        let name = |ending: &str| {
            folder.join(match number {
                1 => format!("{stem}{ending}"),
                number => format!("{stem} ({number}){ending}"),
            })
        };
        let targets: Vec<PathBuf> = files.iter().map(|(_, ending)| name(ending)).collect();
        if targets.iter().any(|path| path.symlink_metadata().is_ok()) {
            continue;
        }
        if let (Some((from, _)), Some(to)) = (files.last(), targets.last()) {
            before(from, to)?;
        }
        for (at, ((from, _), to)) in files.iter().zip(&targets).enumerate() {
            if let Err(error) = move_new(stop, from, to) {
                for ((from, _), to) in files.iter().zip(&targets).take(at) {
                    let _ = move_file(to, from);
                }
                if is(&error, ERROR_ALREADY_EXISTS.0) || is(&error, ERROR_FILE_EXISTS.0) {
                    // Somebody took the name in this moment.
                    continue 'names;
                }
                return Err(error);
            }
        }
        return targets.into_iter().next_back().ok_or_else(stopped);
    }
}

/// Waits while another program holds the file.
fn move_new(stop: &AtomicBool, from: &Path, to: &Path) -> io::Result<()> {
    let started = Instant::now();
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(stopped());
        }
        match move_file(from, to) {
            Err(error) if is_held(&error) && started.elapsed() < HELD => {
                thread::sleep(Duration::from_millis(100));
            }
            done => return done,
        }
    }
}

/// Not `fs::rename`, which replaces a file that is there.
fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (verbatim(from)?, verbatim(to)?);
    // SAFETY: both texts end with a zero and outlive the call.
    unsafe {
        MoveFileExW(
            PCWSTR(from.as_ptr()),
            PCWSTR(to.as_ptr()),
            MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(system)
}

fn show(path: &Path) -> io::Result<()> {
    let path = verbatim(path)?;
    // SAFETY: the text ends with a zero and outlives the call.
    unsafe { SetFileAttributesW(PCWSTR(path.as_ptr()), FILE_ATTRIBUTE_NORMAL) }.map_err(system)
}

/// The error with the plain number of Windows, which the wrapper hides in a longer one.
fn system(error: windows::core::Error) -> io::Error {
    io::Error::from_raw_os_error(error.code().0 & 0xFFFF)
}

fn is(error: &io::Error, code: u32) -> bool {
    error.raw_os_error() == Some(code.cast_signed())
}

fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "it was stopped")
}

/// The path in the form that has no limit of length, with a zero at the end.
fn verbatim(path: &Path) -> io::Result<Vec<u16>> {
    let path = std::path::absolute(path)?;
    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    let starts = |start: &str| wide.starts_with(&start.encode_utf16().collect::<Vec<_>>());
    let (prefix, skipped) = if starts(r"\\?\") || starts(r"\\.\") {
        ("", 0)
    } else if starts(r"\\") {
        (r"\\?\UNC\", 2)
    } else {
        (r"\\?\", 0)
    };
    let rest = wide[skipped..].iter().copied();
    Ok(prefix.encode_utf16().chain(rest).chain([0]).collect())
}

/// "title [id]", at most `room` units long.
fn stem(title: &str, id: &str, room: usize) -> String {
    let id = clean(id);
    let id = match cut(&id, LONGEST_ID) {
        "" => String::new(),
        id => format!(" [{id}]"),
    };
    let title = clean(title);
    // One is kept back for the "_" below.
    let title = cut(&title, room.saturating_sub(units(&id) + 1));
    let title = if title.is_empty() { "video" } else { title };
    let stem = format!("{title}{id}");
    if is_reserved(&stem) {
        format!("_{stem}")
    } else {
        stem
    }
}

/// Without what Windows does not allow in a name, and without signs that turn the direction of
/// writing, which can make an ending look like another one.
fn clean(text: &str) -> String {
    let turns = |c: char| matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let allowed = |c: char| match c {
        '"' => '\'',
        '<' | '>' | ':' | '/' | '\\' | '|' | '?' | '*' => '_',
        c if c.is_control() => ' ',
        c => c,
    };
    let text: String = text.chars().filter(|c| !turns(*c)).map(allowed).collect();
    let words: Vec<&str> = text.split_whitespace().collect();
    trimmed(&words.join(" ")).to_owned()
}

/// Windows drops dots and spaces at the end of a name.
fn trimmed(text: &str) -> &str {
    text.trim_start().trim_end_matches(['.', ' '])
}

/// The start of the text, at most `room` UTF-16 units long.
fn cut(text: &str, room: usize) -> &str {
    let mut used = 0;
    let end = text.char_indices().find_map(|(at, c)| {
        used += c.len_utf16();
        (used > room).then_some(at)
    });
    match end {
        None => text,
        // An emoji can be several characters with a joiner between them.
        Some(end) => trimmed(text[..end].trim_end_matches('\u{200d}')),
    }
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Names of devices, also with an ending behind them.
fn is_reserved(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or_default().trim_end();
    let base = base.to_ascii_uppercase();
    let numbered = |start: &str| {
        base.strip_prefix(start).is_some_and(|rest| {
            let mut rest = rest.chars();
            let digit = rest.next();
            digit.is_some_and(|c| "123456789¹²³".contains(c)) && rest.next().is_none()
        })
    };
    ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&base.as_str())
        || numbered("COM")
        || numbered("LPT")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_that_was_cut_off_does_not_stay() {
        let dir = std::env::temp_dir().join(format!("blinksave-copies-{}", std::process::id()));
        let (work_dir, folder) = (dir.join("77"), dir.join("saved"));
        fs::create_dir_all(&work_dir).unwrap();
        fs::create_dir_all(&folder).unwrap();
        let file = work_dir.join("media.1.mp4");
        fs::write(&file, vec![7; 3 * PIECE]).unwrap();
        let files = [(file, ".mp4".to_owned())];
        let there = || {
            let files = fs::read_dir(&folder).unwrap().map(|file| file.unwrap());
            let names = files.map(|file| file.file_name().into_string().unwrap());
            names.collect::<Vec<_>>()
        };
        let (go, stop) = (AtomicBool::new(false), AtomicBool::new(true));
        // As if the app was ended: nothing cleans up.
        let cut = || std::mem::forget(Copies::make(&go, &files, &folder).unwrap());

        cut();
        assert_eq!(there(), [".blinksave-77-0.part"]);
        drop_copies(&work_dir);
        assert!(there().is_empty());

        cut();
        let stopped = place_copies(&stop, &files, &folder, "Cat", &mut |_, _| Ok(()));
        assert_eq!(stopped.unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert!(there().is_empty());

        cut();
        place_copies(&go, &files, &folder, "Cat", &mut |_, _| Ok(())).unwrap();
        assert_eq!(there(), ["Cat.mp4"]);
        fs::remove_dir_all(&dir).unwrap();
    }
}
