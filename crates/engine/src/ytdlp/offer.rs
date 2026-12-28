//! Which streams yt-dlp will take for a height when MP4 is chosen. It has to be known before the
//! download, to tell the size and the ending. The rules are those of `args::video`.

use std::cmp::Reverse;
use std::collections::BTreeSet;

use super::height::{room, usual_height};

/// What counts of a format. The list is in the order of yt-dlp, the best one last.
#[derive(Clone, Debug, Default)]
pub(super) struct Stream {
    pub vcodec: Codec,
    pub acodec: Codec,
    pub channels: Option<u32>,
    pub ext: String,
    pub protocol: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// yt-dlp takes a higher one before all else.
    pub preference: i64,
    /// How far its colours are from SDR, by yt-dlp's order. 0 is SDR.
    pub hdr: u8,
    pub bytes: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum Codec {
    /// The site does not tell, so there may be one.
    #[default]
    Unknown,
    Missing,
    Named(String),
}

pub(super) struct Offer {
    pub height: u32,
    pub ending: String,
    /// None unless the size of every stream is known.
    pub bytes: Option<u64>,
}

/// One for each height, the largest first. `for_editing`: a picture in SDR comes first, see
/// `args::resolution`.
pub(super) fn offers(streams: &[Stream], for_editing: bool) -> Vec<Offer> {
    let streams: Vec<&Stream> = streams
        .iter()
        .filter(|stream| !stream.protocol.starts_with("rtmp"))
        .collect();
    let heights: BTreeSet<u32> = streams.iter().filter_map(|s| s.usual_height()).collect();
    let offer = |height| {
        let (film, sound) = choose(&streams, height, for_editing)?;
        Some(Offer {
            height,
            ending: sound.map_or(film.ext.clone(), |sound| joined(film, sound).into()),
            bytes: match sound {
                Some(sound) => film
                    .bytes
                    .zip(sound.bytes)
                    .map(|(a, b)| a.saturating_add(b)),
                None => film.bytes,
            },
        })
    };
    heights.into_iter().rev().filter_map(offer).collect()
}

fn choose<'a>(
    streams: &[&'a Stream],
    height: u32,
    for_editing: bool,
) -> Option<(&'a Stream, Option<&'a Stream>)> {
    // `max_by_key` takes the last of equals.
    let best = |fits: &dyn Fn(&Stream) -> bool| {
        let fitting = streams.iter().copied().filter(|stream| fits(stream));
        fitting.max_by_key(|stream| stream.rank(for_editing))
    };
    let sound = best(&|s| s.vcodec == Codec::Missing && s.acodec != Codec::Missing);
    [true, false].into_iter().find_map(|upright| {
        let is_film = |s: &Stream| s.vcodec != Codec::Missing && s.fits(height, upright);
        let film = best(&is_film)?;
        if film.acodec != Codec::Missing {
            return Some((film, None));
        }
        match sound {
            Some(sound) => Some((film, Some(sound))),
            // Then it takes one with sound, if there is any at all.
            None => match best(&|s| is_film(s) && s.acodec != Codec::Missing) {
                Some(whole) => Some((whole, None)),
                None => Some((film, None)),
            },
        }
    })
}

impl Stream {
    fn usual_height(&self) -> Option<u32> {
        if self.vcodec == Codec::Missing {
            return None;
        }
        match (self.width, self.height) {
            (Some(width), Some(height)) => Some(usual_height(width, height)),
            (None, Some(height)) => Some(usual_height(height, height)),
            (Some(_), None) | (None, None) => None,
        }
    }

    /// The filters of `args::boxes`. What is not known passes.
    fn fits(&self, height: u32, upright: bool) -> bool {
        let (long, short) = room(height);
        let is_upright = matches!((self.width, self.height), (Some(w), Some(h)) if w < h);
        let (wide, high) = if upright {
            (short, long)
        } else {
            (long, short)
        };
        is_upright == upright
            && self.width.is_none_or(|width| width <= wide)
            && self.height.is_none_or(|height| height <= high)
    }

    /// `args::MP4_ORDER`.
    fn rank(&self, for_editing: bool) -> impl Ord + use<> {
        let short = [self.width, self.height].into_iter().flatten().min();
        let ending = match self.ext.as_str() {
            _ if self.vcodec == Codec::Missing => 0,
            "mp4" => 5,
            "mov" => 4,
            "webm" => 3,
            "flv" => 2,
            _ => 1,
        };
        let stereo = match self.channels.map(i64::from) {
            Some(more @ 3..) => -more,
            Some(channels) => channels,
            None => i64::MIN,
        };
        let protocol = self.protocol.as_str();
        let way = match protocol {
            _ if protocol.starts_with("https") || protocol.starts_with("ftps") => 5,
            "http" | "ftp" => 4,
            _ if protocol.starts_with("m3u8") => 3,
            _ if protocol.contains("dash") => 2,
            _ => 1,
        };
        (
            self.preference,
            short.unwrap_or(0),
            Reverse(if for_editing { self.hdr } else { 0 }),
            ending,
            way,
            near(&self.vcodec, FILM, "h264"),
            near(&self.acodec, SOUND, "aac"),
            stereo,
        )
    }
}

type Kinds = &'static [(&'static str, &'static [&'static str])];
/// The best ones first, as yt-dlp has them.
const FILM: Kinds = &[
    ("av1", &["av01", "av1"]),
    ("vp9.2", &["vp9.2", "vp09.02"]),
    ("vp9", &["vp9", "vp09"]),
    ("h265", &["h265", "x265", "hevc", "hev", "hvc"]),
    ("h264", &["h264", "x264", "avc"]),
    ("vp8", &["vp8", "vp08"]),
    ("mp4v", &["mp4v", "h263"]),
    ("theora", &["theora"]),
];
const SOUND: Kinds = &[
    ("flac", &["flac", "alac"]),
    ("wav", &["wav", "aiff"]),
    ("opus", &["opus"]),
    ("vorbis", &["vorbis", "ogg"]),
    ("aac", &["aac"]),
    ("mp4a", &["mp4a", "m4a", "mp4"]),
    ("mp3", &["mp3"]),
    ("ac4", &["ac4", "ac-4"]),
    ("eac3", &["eac3", "ec-3", "eac-3"]),
    ("ac3", &["ac3", "ac-3"]),
    ("dts", &["dts"]),
];

/// yt-dlp takes the wanted kind first, then worse ones, then better ones, the nearest first.
fn near(codec: &Codec, kinds: Kinds, wanted: &str) -> (u8, Reverse<usize>) {
    let wanted = kinds.iter().position(|(kind, _)| *kind == wanted);
    let wanted = wanted.unwrap_or(0);
    match codec {
        Codec::Missing => (1, Reverse(usize::MAX)),
        Codec::Unknown => (1, Reverse(usize::MAX - 1)),
        Codec::Named(name) => {
            let is = |(_, starts): &(&str, &[&str])| starts.iter().any(|s| name.starts_with(s));
            match kinds.iter().position(is) {
                Some(place) if place >= wanted => (1, Reverse(place)),
                Some(place) => (0, Reverse(wanted - place)),
                None => (1, Reverse(usize::MAX - 2)),
            }
        }
    }
}

/// The ending of two streams put together. Only these need MKV. What the site does not tell is nearly
/// always H.264 with AAC.
fn joined(film: &Stream, sound: &Stream) -> &'static str {
    let is = |codec: &Codec, kinds: Kinds, unfit: &[&str]| {
        let Codec::Named(name) = codec else {
            return false;
        };
        let named = |(_, starts): &&(&str, &[&str])| starts.iter().any(|s| name.starts_with(s));
        kinds
            .iter()
            .find(named)
            .is_some_and(|(kind, _)| unfit.contains(kind))
    };
    let film = is(&film.vcodec, FILM, &["vp9.2", "vp9", "vp8", "theora"]);
    let sound = is(
        &sound.acodec,
        SOUND,
        &["flac", "wav", "opus", "vorbis", "dts"],
    );
    if film || sound { "mkv" } else { "mp4" }
}
