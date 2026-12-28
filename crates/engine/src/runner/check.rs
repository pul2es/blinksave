//! Whether a finished file is what the site promised. A network that asks for a sign-in answers
//! every request with a page of its own, and yt-dlp takes that for the video.

use serde::Deserialize;

use crate::queue::Refused;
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

/// Reads all of the file. It tells on its pipe for errors if the file breaks off.
pub(super) const TO_THE_END: [&str; 7] = [
    "-v",
    "error",
    "-count_packets",
    "-show_entries",
    "stream=nb_read_packets",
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

pub(super) enum Verdict {
    /// With the height of the picture.
    Good(Option<u32>),
    Bad(&'static str),
    Doubtful(Doubt),
}

/// The file can be played, but the site had said something else.
pub(super) struct Doubt {
    pub reason: &'static str,
    pub seen: Refused,
    pub height: Option<u32>,
    small: bool,
    short: bool,
}

impl Doubt {
    /// Whether an earlier download came to the same where the site had said something else. The
    /// format can be another one, and its length differs a little then.
    pub fn is_as(&self, earlier: Refused) -> bool {
        let lengths = self.seen.millis.zip(earlier.millis);
        (!self.small || self.seen.bytes == earlier.bytes)
            && (!self.short || lengths.is_some_and(|(a, b)| a.abs_diff(b) <= 500))
    }
}

/// Takes what ffprobe wrote. What cannot be told for sure counts as good.
pub(super) fn judge(answer: &str, bytes: u64, promise: &Promise) -> Verdict {
    let Ok(answer) = serde_json::from_str::<Answer>(answer) else {
        return Verdict::Good(None);
    };
    let is = |stream: &&Stream, kind| stream.codec_type == kind;
    // The picture on a song is a video to ffmpeg.
    let mut streams = answer.streams.iter();
    let media = |stream: &&Stream| stream.disposition.attached_pic == 0;
    let mut films = streams.clone().filter(media).filter(|s| is(s, "video"));
    let film = films.next();
    if film.is_none() && !streams.any(|stream| is(&stream, "audio")) {
        return Verdict::Bad(UNPLAYABLE);
    }
    let height = film
        .filter(|film| film.width > 0 && film.height > 0)
        .map(|film| usual_height(film.width, film.height));
    let small = promise.whole && promise.bytes.is_some_and(|promised| bytes < promised / 2);
    // Other kinds, such as a bare MP3, do not hold their length, and ffprobe guesses it.
    let format = &answer.format;
    let is_told = ["mp4", "matroska", "ogg"].iter();
    let is_told = promise.converted || is_told.into_iter().any(|n| format.format_name.contains(n));
    let length: Option<f64> = format.duration.as_ref().and_then(|text| text.parse().ok());
    let length = length.filter(|_| is_told);
    let short = length
        .zip(promise.seconds)
        .is_some_and(|(length, promised)| is_too_short(length, promised as f64));
    let reason = match (small, short) {
        (false, false) => return Verdict::Good(height),
        (true, _) => "what came is much smaller than the site had said",
        (false, true) => "what came is much shorter than the site had said",
    };
    Verdict::Doubtful(Doubt {
        reason,
        seen: Refused {
            bytes,
            millis: length.map(|length| (length * 1000.0) as u64),
        },
        height,
        small,
        short,
    })
}

pub(super) const UNPLAYABLE: &str = "what came cannot be played";

fn is_too_short(length: f64, promised: f64) -> bool {
    let missing = promised - length;
    length > 0.0 && (length < promised / 2.0 && missing > 5.0)
        || (missing > MISSING && missing > promised / 10.0)
}
