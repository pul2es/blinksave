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
/// Longer than the usual step from one packet to the next by this. Sound has no holes. ffmpeg can
/// stretch a packet over one.
const HOLE: f64 = 0.2;
/// A still picture is one long frame, but most films have frames of one length.
const STILL: f64 = 10.0;
/// A hole that a promise in whole seconds cannot tell.
const ROUNDED: f64 = 1.0;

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
    /// There are gaps between them that are the site's own. ffmpeg cannot join those well.
    pub own_gaps: bool,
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
    /// There is nothing in the file but its head.
    is_empty: bool,
    /// Where the first of them ends.
    end: f64,
    /// Seconds without sound or picture in between.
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

    /// Takes the lines of `PACKETS`. None if one of the streams has no packet there, and these are
    /// not all.
    pub fn reach(&self, packets: &str, are_all: bool) -> Option<Reach> {
        let streams = self.films.iter().chain(&self.sounds);
        // The times of its packets, and where the last of them ends.
        let mut found: BTreeMap<u32, (Vec<f64>, f64)> = streams
            .map(|stream| (stream.index, (Vec::new(), f64::MIN)))
            .collect();
        for line in packets.lines() {
            let mut parts = line.split(',').map(|part| part.trim().parse::<f64>().ok());
            let (Some(Some(index)), Some(Some(at))) = (parts.next(), parts.next()) else {
                continue;
            };
            if let Some((times, end)) = found.get_mut(&(index as u32)) {
                times.push(at);
                *end = end.max(at + parts.next().flatten().unwrap_or(0.0));
            }
        }
        let is_empty = found.values().all(|(times, _)| times.is_empty());
        for (times, end) in found.values_mut() {
            if times.is_empty() {
                if !are_all {
                    return None;
                }
                *end = self.start;
            }
        }
        let mut holes_of = |stream: Option<&Stream>, still: f64| {
            let times = stream.and_then(|stream| found.get_mut(&stream.index));
            times.map_or(0.0, |(times, _)| holes(times, still))
        };
        let holes = holes_of(self.sounds.first(), 1.0).max(holes_of(self.films.first(), STILL));
        let end = found.into_values().map(|(_, end)| end).reduce(f64::min)?;
        Some(Reach {
            is_empty,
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

/// The seconds that are missing between packets. They come in the order in which they are decoded.
fn holes(times: &mut [f64], still: f64) -> f64 {
    times.sort_by(f64::total_cmp);
    let steps = times.windows(2).map(|pair| pair[1] - pair[0]);
    let mut steps: Vec<f64> = steps.collect();
    steps.sort_by(f64::total_cmp);
    let usual = steps.get(steps.len() / 2).copied().unwrap_or(0.0);
    let holes = steps
        .iter()
        .filter(|step| **step > (usual + HOLE).max(usual * still));
    holes.map(|step| step - usual).sum()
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
    has_holes: bool,
}

impl Doubt {
    /// Whether an earlier download came to the same where the site had said something else. The
    /// format can be another one, and its length differs a little then.
    pub fn is_as(&self, earlier: Refused) -> bool {
        let lengths = self.seen.millis.zip(earlier.millis);
        // A hole can be at another place, and the length is the same then.
        (!(self.small || self.has_holes) || self.seen.bytes == earlier.bytes)
            && (!(self.short || self.uneven) || lengths.is_some_and(|(a, b)| a.abs_diff(b) <= 500))
    }
}

/// What cannot be told for sure counts as good.
pub(super) fn judge(facts: &Facts, reach: Option<Reach>, bytes: u64, promise: &Promise) -> Verdict {
    let film = facts.films.first();
    let is_empty = reach.as_ref().is_some_and(|reach| reach.is_empty);
    if is_empty || film.is_none() && facts.sounds.is_empty() {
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
    let has_holes = reach.as_ref().zip(told).is_some_and(|(reach, told)| {
        // Streams with advertisements jump in time, and are still as long as the site says.
        let is_all = promised.is_some_and(|promised| told - reach.holes >= promised - 1.0);
        promise.in_pieces && reach.holes > HOLE && (!is_all || reach.holes <= ROUNDED)
    });
    let ends_apart = |(reach, told): (&Reach, f64)| told - reach.end > UNEVEN;
    let uneven = has_holes || reach.as_ref().zip(told).is_some_and(ends_apart);
    let uneven = uneven && !promise.own_gaps;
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
        has_holes,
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
                own_gaps: false,
            };
            judge(&facts, facts.reach(packets, true), 1000, &promise)
        };
        // A packet each half second, to the end, but not in the places that are left out.
        let packets = |out: std::ops::Range<u32>| -> String {
            let all = (0..120).filter(|n| !out.contains(n));
            all.map(|n| format!("0,{},0.5\n", f64::from(n) / 2.0))
                .collect()
        };
        let hole = &packets(50..51);
        assert!(matches!(of(true, hole), Verdict::Bad(BREAKS_OFF)));
        assert!(matches!(of(false, hole), Verdict::Doubtful(_)));
        assert!(matches!(of(true, &packets(0..0)), Verdict::Good(_)));
        assert!(matches!(of(false, ""), Verdict::Bad(UNPLAYABLE)));
        // The head says 60 seconds, and there are 40.
        assert!(matches!(of(false, "0,0.0,40.0\n"), Verdict::Doubtful(_)));
    }
}
