//! Whether a finished file is what the site promised. A network that asks for a sign-in answers
//! every request with a page of its own, and yt-dlp takes that for the video.

use serde::Deserialize;

use crate::ytdlp::usual_height;

/// For ffprobe, before the file.
pub(super) const QUESTION: [&str; 6] = [
    "-v",
    "error",
    "-show_entries",
    "format=format_name,duration:stream=codec_type,width,height:stream_disposition=attached_pic",
    "-of",
    "json",
];

/// Shorter by more than this, and by more than a tenth, is too short. Some sites round to minutes.
const MISSING: f64 = 30.0;

pub(super) struct Promise {
    /// What the site said without rounding, for all that was fetched.
    pub bytes: Option<u64>,
    pub seconds: Option<u64>,
    /// Sound can have been taken out of a video, and is much smaller then.
    pub whole: bool,
    /// ffmpeg made the file, and writes the length down.
    pub converted: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Answer {
    streams: Vec<Stream>,
    format: Format,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Stream {
    codec_type: String,
    width: u32,
    height: u32,
    disposition: Disposition,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Disposition {
    attached_pic: u8,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Format {
    format_name: String,
    duration: Option<String>,
}

/// Takes what ffprobe wrote and gives the height of the picture, or the reason why the file is no
/// good. What cannot be told for sure counts as good.
pub(super) fn judge(
    answer: &str,
    bytes: u64,
    promise: &Promise,
) -> Result<Option<u32>, &'static str> {
    let Ok(answer) = serde_json::from_str::<Answer>(answer) else {
        return Ok(None);
    };
    let is = |stream: &&Stream, kind| stream.codec_type == kind;
    // The picture on a song is a video to ffmpeg.
    let mut streams = answer.streams.iter();
    let media = |stream: &&Stream| stream.disposition.attached_pic == 0;
    let mut films = streams.clone().filter(media).filter(|s| is(s, "video"));
    let film = films.next();
    if film.is_none() && !streams.any(|stream| is(&stream, "audio")) {
        return Err(UNPLAYABLE);
    }
    if promise.whole && promise.bytes.is_some_and(|promised| bytes < promised / 2) {
        return Err("what came is much smaller than the site had said");
    }
    // Other kinds, such as a bare MP3, do not hold their length, and ffprobe guesses it.
    let format = &answer.format;
    let is_told = ["mp4", "matroska", "ogg"].iter();
    let is_told = promise.converted || is_told.into_iter().any(|n| format.format_name.contains(n));
    let length = format.duration.as_ref().and_then(|text| text.parse().ok());
    if let (true, Some(length), Some(promised)) = (is_told, length, promise.seconds)
        && is_too_short(length, promised as f64)
    {
        return Err("what came is much shorter than the site had said");
    }
    Ok(film
        .filter(|film| film.width > 0 && film.height > 0)
        .map(|film| usual_height(film.width, film.height)))
}

pub(super) const UNPLAYABLE: &str = "what came cannot be played";

fn is_too_short(length: f64, promised: f64) -> bool {
    let missing = promised - length;
    length > 0.0 && (length < promised / 2.0 && missing > 5.0)
        || (missing > MISSING && missing > promised / 10.0)
}
