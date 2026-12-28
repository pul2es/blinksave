//! What yt-dlp prints while it works.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::problem::scrub;
use super::shorten;
use crate::process::Line;

pub(super) const PROGRESS: &str = "@@DL";
pub(super) const POST: &str = "@@PP";
/// Told of every video before anything is fetched.
pub(super) const LIVE: &str = "@@LIVE";
pub(super) const META: &str = "@@META";
pub(super) const DONE: &str = "@@DONE";

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// What will be fetched. `parts` holds the size of each file that is put together at the end.
    Formats {
        id: String,
        title: String,
        format_id: String,
        parts: Vec<Option<u64>>,
        /// It comes in many small pieces, each a file of its own until the end.
        in_pieces: bool,
        /// The bytes of all of them, if the site has told every one without rounding.
        exact: Option<u64>,
    },
    /// Whether it is on air, which is not known before of a video in a playlist.
    Live(bool),
    Progress(Progress),
    /// A step after the download, such as joining picture and sound.
    Post {
        name: String,
        started: bool,
    },
    /// The finished file. It counts only together with exit code 0.
    Done(PathBuf),
    /// Without user folders and full addresses, like `Error`.
    Warning(String),
    Error(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Progress {
    /// The name of the file being fetched, without its folder. Subtitles are parts too.
    pub part: String,
    pub done: u64,
    /// Often an estimate, which changes on the way.
    pub total: Option<u64>,
    /// Bytes in a second.
    pub speed: Option<f64>,
    pub finished: bool,
}

/// Reads one line. The markers are looked for on both pipes and anywhere in the line: yt-dlp
/// writes `@@PP` to the error pipe, and puts a number in front when it shows several rows.
pub fn read_line(line: &Line) -> Option<Event> {
    let text = match line {
        Line::Out(text) => text,
        Line::Err(text) => {
            // First, because the words of a site can hold anything, a marker too.
            if let Some(message) = text.strip_prefix("ERROR:") {
                return Some(Event::Error(scrub(message.trim())));
            }
            if let Some(message) = text.strip_prefix("WARNING:") {
                return Some(Event::Warning(scrub(message.trim())));
            }
            text
        }
    };
    let (marker, rest) = marked(text)?;
    match marker {
        PROGRESS => progress(json(rest)?),
        POST => post(json(rest)?),
        // "NA" if the site does not say.
        LIVE => Some(Event::Live(json(rest) == Some(true))),
        META => Some(formats(json(rest)?)),
        _ => Some(Event::Done(json(rest)?)),
    }
}

/// The first marker in a line, and what follows it.
pub(super) fn marked(text: &str) -> Option<(&str, &str)> {
    text.match_indices("@@").find_map(|(at, _)| {
        let (marker, rest) = text[at..].split_once(' ')?;
        [PROGRESS, POST, LIVE, META, DONE]
            .contains(&marker)
            .then_some((marker, rest))
    })
}

/// The first JSON value in `text`; whatever follows it does not matter.
fn json<T: DeserializeOwned>(text: &str) -> Option<T> {
    serde_json::Deserializer::from_str(text)
        .into_iter()
        .next()?
        .ok()
}

// Sizes are read as floats, because yt-dlp's estimates are.
#[derive(Deserialize)]
struct RawProgress {
    status: String,
    filename: Option<String>,
    downloaded_bytes: Option<f64>,
    total_bytes: Option<f64>,
    total_bytes_estimate: Option<f64>,
    speed: Option<f64>,
    fragment_index: Option<f64>,
    fragment_count: Option<f64>,
}

fn progress(raw: RawProgress) -> Option<Event> {
    let finished = match raw.status.as_str() {
        "downloading" => false,
        "finished" => true,
        _ => return None,
    };
    let by_fragments = || {
        let share = raw.fragment_index? / raw.fragment_count?;
        (share > 0.0).then_some(raw.downloaded_bytes? / share)
    };
    // Until the first of many pieces is there, yt-dlp's estimate is little more than the bytes it
    // has, and the bar would begin at its end.
    let estimate = raw
        .total_bytes_estimate
        .filter(|_| raw.fragment_index != Some(0.0));
    let total = raw
        .total_bytes
        .or(estimate)
        .or_else(by_fragments)
        .filter(|total| *total > 0.0);
    let done = raw
        .downloaded_bytes
        .or(total.filter(|_| finished))
        .unwrap_or(0.0);
    let part = raw.filename.unwrap_or_default();
    Some(Event::Progress(Progress {
        part: Path::new(&part)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        done: done as u64,
        // An estimate can be too low; what is there already is there.
        total: total.map(|total| total.max(done) as u64),
        speed: raw.speed,
        finished,
    }))
}

#[derive(Deserialize)]
struct RawPost {
    status: String,
    postprocessor: String,
}

fn post(raw: RawPost) -> Option<Event> {
    let started = match raw.status.as_str() {
        "started" => true,
        "finished" => false,
        _ => return None,
    };
    Some(Event::Post {
        name: raw.postprocessor,
        started,
    })
}

#[derive(Deserialize)]
struct RawVideo {
    id: Option<String>,
    title: Option<String>,
    format_id: Option<String>,
    /// Of joined formats all of them: "https+m3u8_native".
    protocol: Option<String>,
    #[serde(flatten)]
    size: Size,
}

/// The two sizes yt-dlp may know of a format.
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(default)]
pub(super) struct Size {
    filesize: Option<f64>,
    filesize_approx: Option<f64>,
}

impl Size {
    fn exact(self) -> Option<u64> {
        self.filesize
            .filter(|size| *size > 0.0)
            .map(|size| size as u64)
    }

    pub(super) fn bytes(self) -> Option<u64> {
        self.filesize
            .or(self.filesize_approx)
            .filter(|size| *size > 0.0)
            .map(|size| size as u64)
    }
}

fn formats((video, mut parts): (RawVideo, Vec<Size>)) -> Event {
    if parts.is_empty() {
        parts.push(video.size);
    }
    let sum = |all: u64, one: Option<u64>| Some(all.saturating_add(one?));
    let protocol = video.protocol.unwrap_or_default();
    Event::Formats {
        id: shorten(video.id.unwrap_or_default()),
        title: shorten(video.title.unwrap_or_default()),
        format_id: video.format_id.unwrap_or_default(),
        in_pieces: ["m3u8", "dash_segments", "ism", "f4m"]
            .iter()
            .any(|kind| protocol.contains(kind)),
        exact: parts.iter().map(|part| part.exact()).try_fold(0, sum),
        parts: parts.into_iter().map(Size::bytes).collect(),
    }
}
