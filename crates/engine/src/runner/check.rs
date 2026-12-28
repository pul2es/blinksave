//! Whether a finished file is what the site promised. A network that asks for a sign-in answers
//! every request with a page of its own, and yt-dlp takes that for the video.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::queue::Refused;
use crate::ytdlp::usual_height;

/// For ffprobe, before the file.
pub(super) const QUESTION: [&str; 6] = [
    "-v",
    "error",
    "-show_entries",
    "format=format_name,start_time,duration:format_tags=major_brand:\
     stream=index,codec_type,codec_name,width,height:stream_disposition=attached_pic",
    "-of",
    "json",
];

/// Before the file and `READ_INTERVALS`. One line for each packet.
pub(super) const PACKETS: [&str; 6] = [
    "-v",
    "error",
    "-show_entries",
    "packet=stream_index,pts_time,duration_time",
    "-of",
    "csv=p=0",
];

/// The kinds that ffprobe may take a file for whose ending says nothing. Others can lead to files
/// and addresses beside it.
pub(super) const KINDS: [&str; 2] = [
    "-format_whitelist",
    "mov,matroska,webm,avi,flv,asf,mpegts,mpeg,ogg,mp3,aac,wav,flac,ac3,eac3,dts,ape,mxf,aiff",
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

/// A film is read from here to its end. It is quick for any size, since the way there is written down
/// in the file.
const NEAR_END: f64 = 30.0;
/// Picture and sound seldom end together, but not this far apart.
const UNEVEN: f64 = 2.0;
/// Sound has no holes.
const HOLE: f64 = 0.2;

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
    /// It was put together from pieces, so there can be holes in it.
    pub in_pieces: bool,
    /// Some of them break off each time.
    pub broken: bool,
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
    index: u32,
    codec_name: String,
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
    start_time: Option<String>,
    duration: Option<String>,
    tags: Tags,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Tags {
    major_brand: String,
}

/// What ffprobe says of a file.
#[derive(Default)]
pub(super) struct Facts {
    films: Vec<Stream>,
    sounds: Vec<Stream>,
    kind: String,
    brand: String,
    start: f64,
    /// As the head of the file has it.
    length: Option<f64>,
}

/// How far picture and sound really go.
pub(super) struct Reach {
    /// Where the first of them ends.
    end: f64,
    /// Seconds without sound in between.
    holes: f64,
}

impl Facts {
    pub fn read(answer: &str) -> Option<Facts> {
        let answer: Answer = serde_json::from_str(answer).ok()?;
        let number = |text: Option<String>| text.and_then(|text| text.parse::<f64>().ok());
        // The picture on a song is a video to ffmpeg.
        let streams = answer.streams.into_iter();
        let mut media = streams.filter(|stream| stream.disposition.attached_pic == 0);
        let (films, others): (Vec<_>, Vec<_>) = media
            .by_ref()
            .partition(|stream| stream.codec_type == "video");
        let sounds = others.into_iter().filter(|s| s.codec_type == "audio");
        Some(Facts {
            films,
            sounds: sounds.collect(),
            kind: answer.format.format_name,
            brand: answer.format.tags.major_brand,
            start: number(answer.format.start_time).unwrap_or(0.0),
            length: number(answer.format.duration),
        })
    }

    /// Other kinds, such as a bare MP3, do not hold their length, and ffprobe guesses it.
    fn tells_length(&self) -> bool {
        ["mp4", "matroska", "ogg"]
            .iter()
            .any(|kind| self.kind.contains(kind))
    }

    /// From where the packets are to be read, or None if there is nothing to compare them with.
    /// Zero: all of them.
    pub fn read_from(&self, promise: &Promise) -> Option<f64> {
        let length = self
            .length
            .filter(|_| promise.converted || self.tells_length())?;
        let from = self.start + length - NEAR_END;
        Some(if promise.in_pieces {
            0.0
        } else {
            from.max(0.0)
        })
    }

    /// Takes the lines of `PACKETS`. None if one of the streams has no packet there.
    pub fn reach(&self, packets: &str) -> Option<Reach> {
        let streams = self.films.iter().chain(&self.sounds);
        let mut ends: BTreeMap<u32, Option<f64>> = streams.map(|s| (s.index, None)).collect();
        let sound = self.sounds.first().map(|sound| sound.index);
        let mut holes = 0.0;
        for line in packets.lines() {
            let mut parts = line.split(',').map(|part| part.trim().parse::<f64>().ok());
            let (Some(Some(index)), Some(Some(at))) = (parts.next(), parts.next()) else {
                continue;
            };
            let Some(end) = ends.get_mut(&(index as u32)) else {
                continue;
            };
            if let Some(end) = end.filter(|_| sound == Some(index as u32))
                && at - end > HOLE
            {
                holes += at - end;
            }
            let ends_at = at + parts.next().flatten().unwrap_or(0.0);
            *end = Some(end.map_or(ends_at, |end| end.max(ends_at)));
        }
        let ends: Option<Vec<f64>> = ends.into_values().collect();
        let end = ends?.into_iter().reduce(f64::min)?;
        Some(Reach {
            end: end - self.start,
            holes,
        })
    }

    /// The usual ending of such a file, if there is picture or sound in it.
    pub fn ending(&self) -> Option<&'static str> {
        let is = |kind: &str| self.kind.split(',').any(|name| name == kind);
        let film = self.films.first();
        let sound = self.sounds.first();
        let codec = film.or(sound)?.codec_name.as_str();
        let plain = [
            "avi", "flv", "mp3", "aac", "wav", "flac", "ac3", "eac3", "dts", "ape", "mxf", "aiff",
        ];
        if let Some(kind) = plain.into_iter().find(|kind| is(kind)) {
            return Some(kind);
        }
        let for_web = |stream: Option<&Stream>, codecs: &[&str]| {
            stream.is_none_or(|stream| codecs.contains(&stream.codec_name.as_str()))
        };
        Some(match film.is_some() {
            true if is("mp4") && self.brand.trim() == "qt" => "mov",
            true if is("mp4") => "mp4",
            false if is("mp4") => "m4a",
            is_film if is("matroska") => {
                let web =
                    for_web(film, &["vp8", "vp9", "av1"]) && for_web(sound, &["opus", "vorbis"]);
                match (web, is_film) {
                    (true, true) => "webm",
                    (true, false) => "weba",
                    (false, true) => "mkv",
                    (false, false) => "mka",
                }
            }
            true if is("asf") => "wmv",
            false if is("asf") => "wma",
            _ if is("mpegts") => "ts",
            _ if is("mpeg") => "mpg",
            true if is("ogg") => "ogv",
            false if is("ogg") && codec == "opus" => "opus",
            false if is("ogg") => "ogg",
            _ => return None,
        })
    }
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
    uneven: bool,
}

impl Doubt {
    /// Whether an earlier download came to the same where the site had said something else. The
    /// format can be another one, and its length differs a little then.
    pub fn is_as(&self, earlier: Refused) -> bool {
        let lengths = self.seen.millis.zip(earlier.millis);
        (!self.small || self.seen.bytes == earlier.bytes)
            && (!(self.short || self.uneven) || lengths.is_some_and(|(a, b)| a.abs_diff(b) <= 500))
    }
}

/// What cannot be told for sure counts as good.
pub(super) fn judge(facts: &Facts, reach: Option<Reach>, bytes: u64, promise: &Promise) -> Verdict {
    let film = facts.films.first();
    if film.is_none() && facts.sounds.is_empty() {
        return Verdict::Bad(UNPLAYABLE);
    }
    let height = film
        .filter(|film| film.width > 0 && film.height > 0)
        .map(|film| usual_height(film.width, film.height));
    if promise.broken && reach.as_ref().is_some_and(|reach| reach.holes > HOLE) {
        return Verdict::Bad(BREAKS_OFF);
    }
    let small = promise.whole && promise.bytes.is_some_and(|promised| bytes < promised / 2);
    let promised = promise.seconds.map(|seconds| seconds as f64);
    let told = facts.length;
    let told = told.filter(|_| promise.converted || facts.tells_length());
    let length = reach.as_ref().map(|reach| reach.end).or(told);
    let short = told
        .zip(promised)
        .is_some_and(|(length, promised)| is_too_short(length, promised));
    let uneven = reach.zip(told).is_some_and(|(reach, told)| {
        // Streams with advertisements jump in time, and are still as long as the site says.
        let is_all = promised.is_some_and(|promised| told - reach.holes >= promised - 1.0);
        told - reach.end > UNEVEN || (reach.holes > HOLE && !is_all)
    });
    let reason = match (small, short, uneven) {
        (false, false, false) => return Verdict::Good(height),
        (true, ..) => "what came is much smaller than the site had said",
        (_, true, _) => "what came is much shorter than the site had said",
        (_, _, true) => "a part of it is missing",
    };
    Verdict::Doubtful(Doubt {
        reason,
        seen: Refused {
            bytes,
            millis: length.map(|length| (length.max(0.0) * 1000.0) as u64),
        },
        height,
        small,
        short,
        uneven,
    })
}

pub(super) const BREAKS_OFF: &str = "the server breaks the file off before its end";
pub(super) const UNPLAYABLE: &str = "what came cannot be played";

fn is_too_short(length: f64, promised: f64) -> bool {
    let missing = promised - length;
    length > 0.0 && (length < promised / 2.0 && missing > 5.0)
        || (missing > MISSING && missing > promised / 10.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hole_beside_a_broken_piece_is_never_the_sites_own() {
        let answer = r#"{"streams": [{"index": 0, "codec_type": "audio", "codec_name": "aac"}],
            "format": {"format_name": "mov,mp4", "duration": "60"}}"#;
        let facts = Facts::read(answer).unwrap();
        let of = |broken, packets: &str| {
            let promise = Promise {
                bytes: None,
                seconds: Some(60),
                whole: false,
                converted: false,
                in_pieces: true,
                broken,
            };
            judge(&facts, facts.reach(packets), 1000, &promise)
        };
        let hole = "0,0.0,20.0\n0,20.5,39.5\n";
        assert!(matches!(of(true, hole), Verdict::Bad(BREAKS_OFF)));
        // As long as the site says: a jump in time.
        assert!(matches!(of(false, hole), Verdict::Good(_)));
        assert!(matches!(of(true, "0,0.0,60.0\n"), Verdict::Good(_)));
        // The head says 60 seconds, and there are 40.
        assert!(matches!(of(false, "0,0.0,40.0\n"), Verdict::Doubtful(_)));
    }
}
