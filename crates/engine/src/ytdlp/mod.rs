//! Running yt-dlp: what it is told, and what its answers mean.

mod args;
mod height;
mod language;
mod media;
mod offer;
mod output;
mod problem;
pub(crate) mod quick;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use args::{DownloadSpec, download_args, is_web_address, probe_args};
pub(crate) use height::usual_height;
pub use language::language_name;
pub(crate) use media::seconds;
pub use media::{Entry, Media, PostFile};
pub use output::{Event, Progress, read_line};
pub(crate) use problem::{Barrier, barrier};
pub use problem::{Problem, classify, scrub};

/// The words of a site have no limit of their own, and a title goes with every update.
const LONGEST_TEXT: usize = 500;

pub(crate) fn shorten(mut text: String) -> String {
    if let Some((end, _)) = text.char_indices().nth(LONGEST_TEXT) {
        text.truncate(end);
        text.shrink_to_fit();
    }
    text
}

/// The programs of one job. They stay the same from its start to its end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolSet {
    pub ytdlp: PathBuf,
    pub ffmpeg_dir: PathBuf,
    pub deno: PathBuf,
    /// Reads posts with pictures. It may be missing.
    pub gallery: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    #[default]
    Video,
    Audio,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Container {
    #[default]
    Mp4,
    Mkv,
    Webm,
    M4a,
    Mp3,
    Opus,
    /// 48 kHz and 16 bit, whatever the site has.
    Wav,
    /// Whatever the site has, not converted.
    Original,
}

/// What the user wants from a link.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choice {
    pub kind: Kind,
    /// The short side of the picture, so 1080 for both 1920x1080 and 1080x1920. None: the best.
    pub height: Option<u32>,
    pub container: Container,
    pub subs: Vec<SubChoice>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SubChoice {
    pub lang: String,
    /// Made by a machine, not by a person.
    pub auto: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SignIn {
    #[default]
    None,
    Firefox {
        /// The name of the profile folder, such as "abcd1234.default-release". Never a path and
        /// never the display name. None: the profile used last.
        profile: Option<String>,
    },
}
