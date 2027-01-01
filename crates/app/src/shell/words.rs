//! Sizes, times and formats in words, the same in every tab.

use blinksave_engine::{
    queue::SavedFile,
    ytdlp::{Container, Kind, SubChoice, language_name},
};

/// Between two parts of a line.
pub const DOT: &str = "  ·  ";

const MB: f64 = 1e6;
const GB: f64 = 1e9;
/// From here on it would read 1000 MB.
const LARGE: f64 = 999.5 * MB;

/// "9.4 MB", "298 MB", "1.5 GB".
pub fn size(bytes: u64) -> String {
    let bytes = bytes as f64;
    if bytes >= LARGE {
        format!("{:.1} GB", bytes / GB)
    } else if bytes > 0. && bytes < 9.95 * MB {
        // Never "0.0 MB", as something is there.
        format!("{:.1} MB", (bytes / MB).max(0.1))
    } else {
        format!("{:.0} MB", bytes / MB)
    }
}

/// "227 of 540 MB", "0.3 of 1.5 GB".
pub fn size_of(done: u64, total: u64) -> String {
    let (part, whole) = (done as f64, total as f64);
    if whole >= LARGE {
        return format!("{:.1} of {:.1} GB", part / GB, whole / GB);
    }
    // The same number of places on both sides.
    if whole < 9.95 * MB {
        return format!("{:.1} of {:.1} MB", part / MB, whole / MB);
    }
    format!("{:.0} of {:.0} MB", part / MB, whole / MB)
}

/// "8.4 MB/s", "120 KB/s".
pub fn speed(bytes: f64) -> String {
    if bytes < 0.95 * MB {
        format!("{:.0} KB/s", bytes / 1e3)
    } else {
        format!("{:.1} MB/s", bytes / MB)
    }
}

/// "38 s left", "9 min left", "3 h left".
pub fn time_left(seconds: f64) -> String {
    if seconds >= 90. * 60. {
        format!("{:.0} h left", seconds / 3600.)
    } else if seconds > 90. {
        format!("{:.0} min left", seconds / 60.)
    } else if seconds > 60. {
        format!("{:.0} s left", (seconds / 5.).ceil() * 5.)
    } else {
        format!("{:.0} s left", seconds.ceil().max(1.))
    }
}

/// "9:56", "1:02:03".
pub fn length(seconds: u64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

pub fn container(container: Container) -> &'static str {
    match container {
        Container::Mp4 => "MP4",
        Container::Mkv => "MKV",
        Container::Webm => "WebM",
        Container::M4a => "M4A",
        Container::Mp3 => "MP3",
        Container::Opus => "Opus",
        Container::Wav => "WAV",
        Container::Original => "As it is",
    }
}

/// "1080p", or "Best" where the height is not known.
pub fn quality(height: Option<u32>) -> String {
    height.map_or_else(|| "Best".into(), |height| format!("{height}p"))
}

/// How a format is written in the menus, by the ending of its files.
pub fn format_of(ending: &str) -> String {
    match ending.to_lowercase().as_str() {
        "webm" => "WebM".into(),
        "opus" => "Opus".into(),
        other => other.to_uppercase(),
    }
}

/// "1080p MP4" or "M4A" of a file that is there. `height` counts if the file has
/// none that is known.
pub fn what_file(kind: Kind, file: &SavedFile, height: Option<u32>) -> String {
    let format = format_of(&file.path.extension().unwrap_or_default().to_string_lossy());
    match (kind, file.height.or(height)) {
        (Kind::Video, Some(height)) => format!("{height}p {format}").trim_end().into(),
        _ => format,
    }
}

/// "example.com" of an address, for a link that was not read yet.
pub fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    // A name and password before it are nobody's business.
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    host.strip_prefix("www.").unwrap_or(host)
}

/// A path that `fits`: folders in its middle go first, "C:\…\Videos\Films", and
/// then what is in the middle of a long name.
pub fn short_path(path: &str, fits: impl Fn(&str) -> bool) -> String {
    if fits(path) {
        return path.into();
    }
    let parts: Vec<&str> = path.split('\\').collect();
    let mut short = path.to_owned();
    for from in 2..parts.len() {
        short = format!("{}\\…\\{}", parts[0], parts[from..].join("\\"));
        if fits(&short) {
            return short;
        }
    }
    let all: Vec<char> = short.chars().collect();
    let cut = |keep: usize| {
        let (head, tail) = (&all[..keep / 2], &all[all.len() - keep.div_ceil(2)..]);
        head.iter().chain(&['…']).chain(tail).collect::<String>()
    };
    let mut cuts = (0..all.len()).rev().map(cut);
    cuts.find(|cut| fits(cut)).unwrap_or(short)
}

/// "Subtitles", "English" or "2 languages".
pub fn subtitles(subs: &[SubChoice]) -> String {
    match subs {
        [] => "Subtitles".into(),
        [one] => language(&one.lang),
        more => format!("{} languages", more.len()),
    }
}

/// The name of a language by its code, such as "en" or "pt-BR".
pub fn language(code: &str) -> String {
    language_name(code).unwrap_or_else(|| code.into())
}
