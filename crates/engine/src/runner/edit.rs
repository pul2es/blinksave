//! Whether DaVinci Resolve and After Effects should both open a file, by the lists that their makers
//! publish, and what has to be made of it if not.

use std::ffi::OsString;
use std::path::Path;

use serde::Deserialize;

use super::encoder::Encoder;
use crate::ytdlp::usual_height;

/// For ffprobe, before the file.
pub(super) const QUESTION: [&str; 6] = [
    "-v",
    "error",
    "-show_entries",
    "stream=index,codec_type,codec_name,pix_fmt,width,height,sample_aspect_ratio,r_frame_rate,\
     color_transfer,color_range:stream_disposition=attached_pic:stream_side_data=rotation,\
     dv_profile,dv_bl_signal_compatibility_id:format=format_name,start_time",
    "-of",
    "json",
];

/// Of the whole file, one line for each packet. For `Found::take`.
pub(super) const PACKETS: [&str; 6] = [
    "-v",
    "error",
    "-show_entries",
    "packet=stream_index,pts_time,dts_time,duration_time,flags",
    "-of",
    "csv=p=0",
];

/// H.264 encoders and the free Resolve end here. An upright picture has the sides changed.
const LARGEST: (u32, u32) = (4096, 2304);
/// Frames a second, as fractions.
const RATES: [(u32, u32); 9] = [
    (24000, 1001),
    (24, 1),
    (25, 1),
    (30000, 1001),
    (30, 1),
    (48, 1),
    (50, 1),
    (60000, 1001),
    (60, 1),
];
/// Matroska, WebM and FLV round times to thousandths, so two steps that are meant to be one differ
/// by as much.
const ROUNDED: f64 = 0.00115;
/// Of the steps from one frame to the next, so many may be odd in a constant rate.
const FEW: usize = 1000;
/// Picture and sound may not drift further apart than this, nor may the length change by more.
const APART: f64 = 0.2;
/// So many of the frames may be broken, and always two: the last one is often cut off.
const DAMAGED: f64 = 0.001;
/// What ffmpeg allows by itself.
const DAMAGED_AT_MOST: f64 = 0.66;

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
    codec_type: String,
    codec_name: String,
    pix_fmt: String,
    width: u32,
    height: u32,
    sample_aspect_ratio: String,
    r_frame_rate: String,
    color_transfer: String,
    color_range: String,
    disposition: Disposition,
    side_data_list: Vec<SideData>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Disposition {
    attached_pic: u8,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct SideData {
    rotation: Option<f64>,
    /// Of Dolby Vision.
    dv_profile: Option<u32>,
    dv_bl_signal_compatibility_id: Option<u32>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Format {
    format_name: String,
    start_time: Option<String>,
}

/// The picture or one sound of a file. It has at least one time after `Found::close`.
struct Track {
    about: Stream,
    /// Of its frames, sorted by `Found::close`. Of a sound only the first one is kept.
    times: Vec<f64>,
    /// The same by the order of decoding, for files that tell no others.
    decoded: Vec<f64>,
    /// Of its packets.
    count: u32,
    end: f64,
}

impl Track {
    fn is_aac(&self) -> bool {
        self.about.codec_name == "aac"
    }

    /// Dolby Vision with colours of its own, which ffmpeg would take for ordinary ones. The other
    /// kinds are HDR or SDR to a program that does not know them.
    fn has_own_colours(&self) -> bool {
        self.about.side_data_list.iter().any(|data| {
            let told = (data.dv_profile, data.dv_bl_signal_compatibility_id);
            matches!(told, (Some(5), _) | (Some(10), Some(0)))
        })
    }

    fn first(&self) -> f64 {
        self.times.first().copied().unwrap_or_default()
    }
}

/// What ffprobe says of a file.
pub(super) struct Found {
    kind: String,
    /// ffmpeg counts from here.
    start: f64,
    film: Option<Track>,
    sounds: Vec<Track>,
}

/// What has to be made of a file, all in one run of ffmpeg.
#[derive(Debug, PartialEq)]
pub(super) struct Need {
    /// None: it is copied, or there is none.
    pub picture: Option<Picture>,
    sound: Sound,
    pub ending: &'static str,
}

#[derive(Debug, PartialEq)]
pub(super) struct Picture {
    pub size: (u32, u32),
    /// Frames a second, as ffmpeg takes it.
    pub rate: String,
    /// At least one key frame a second, so that a film can be searched quickly.
    pub key: u32,
    filters: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Sound {
    Copy,
    /// Those that are AAC already are copied.
    Aac,
    Wav,
}

impl Found {
    /// The packets have to follow, see `take` and `close`.
    pub fn read(answer: &str) -> Option<Found> {
        let answer: Answer = serde_json::from_str(answer).ok()?;
        let track = |about| Track {
            about,
            times: Vec::new(),
            decoded: Vec::new(),
            count: 0,
            end: f64::MIN,
        };
        // The picture on a song is a video to ffmpeg.
        let streams = answer.streams.into_iter();
        let (films, others): (Vec<_>, Vec<_>) = streams
            .filter(|stream| stream.disposition.attached_pic == 0)
            .partition(|stream| stream.codec_type == "video");
        let sounds = others.into_iter().filter(|s| s.codec_type == "audio");
        let start = answer.format.start_time.and_then(|text| text.parse().ok());
        Some(Found {
            kind: answer.format.format_name,
            start: start.unwrap_or(0.0),
            film: films.into_iter().next().map(track),
            sounds: sounds.map(track).collect(),
        })
    }

    /// One line of `PACKETS`.
    pub fn take(&mut self, line: &str) {
        let mut parts = line.split(',');
        let mut number = || parts.next().map(|part| part.trim().parse::<f64>().ok());
        let (Some(Some(index)), Some(shown), Some(decoded), Some(length)) =
            (number(), number(), number(), number())
        else {
            return;
        };
        // It is only needed to decode what follows.
        if parts.next().is_some_and(|flags| flags.contains('D')) {
            return;
        }
        let is_film = |track: &&mut Track| track.about.index == index as u32;
        let (track, is_film) = match self.film.as_mut().filter(is_film) {
            Some(film) => (film, true),
            None => match self.sounds.iter_mut().find(is_film) {
                Some(sound) => (sound, false),
                None => return,
            },
        };
        track.count += 1;
        for (at, times) in [(shown, &mut track.times), (decoded, &mut track.decoded)] {
            if let Some(at) = at
                && (is_film || times.is_empty())
            {
                times.push(at);
            }
        }
        if let Some(at) = shown.or(decoded) {
            track.end = track.end.max(at + length.unwrap_or(0.0));
        }
    }

    /// After the last packet. Leaves out what is only announced. False: there is nothing in it.
    pub fn close(&mut self) -> bool {
        for track in self.film.iter_mut().chain(&mut self.sounds) {
            let decoded = std::mem::take(&mut track.decoded);
            if track.times.is_empty() {
                track.times = decoded;
            }
            track.times.sort_by(f64::total_cmp);
        }
        self.film.take_if(|film| film.times.is_empty());
        self.sounds.retain(|sound| !sound.times.is_empty());
        self.film.is_some() || !self.sounds.is_empty()
    }

    fn tracks(&self) -> impl Iterator<Item = &Track> {
        self.film.iter().chain(&self.sounds)
    }

    fn first(&self) -> f64 {
        self.tracks().map(Track::first).fold(f64::MAX, f64::min)
    }

    /// In seconds.
    pub fn length(&self) -> f64 {
        self.tracks()
            .map(|track| track.end)
            .fold(f64::MIN, f64::max)
            - self.first()
    }

    /// As in `SavedFile`.
    pub fn height(&self) -> Option<u32> {
        let film = &self.film.as_ref()?.about;
        (film.width > 0 && film.height > 0).then(|| usual_height(film.width, film.height))
    }

    /// Whether all of `source` is in this file, which was made of it.
    pub fn is_all_of(&self, source: &Found) -> bool {
        let ends = |found: &Found| -> Vec<f64> {
            let first = found.first();
            found.tracks().map(|track| track.end - first).collect()
        };
        let (ours, theirs) = (ends(self), ends(source));
        self.film.is_some() == source.film.is_some()
            && ours.len() == theirs.len()
            && (self.length() - source.length()).abs() <= APART
            && ours
                .iter()
                .zip(theirs)
                .all(|(our, their)| *our >= their - APART)
    }

    fn is(&self, kind: &str) -> bool {
        self.kind.split(',').any(|name| name == kind)
    }

    /// Why nothing good can be made of it.
    pub fn refusal(&self) -> Option<&'static str> {
        let film = self.film.as_ref()?;
        film.has_own_colours()
            .then_some("the colours of this kind of Dolby Vision cannot be changed")
    }

    /// None: both programs should open it as it is. `wav`: a file without a picture has to be a WAV.
    pub fn need(&self, ending: &str, wav: bool) -> Option<Need> {
        let Some(film) = &self.film else {
            let first = self.sounds.first()?;
            let (sound, ending) = match &*first.about.codec_name {
                _ if self.is("wav") => return None,
                _ if wav => (Sound::Wav, "wav"),
                "mp3" if self.is("mp3") => return None,
                "aac" if self.is("aac") || self.is("mp4") => return None,
                "aac" => (Sound::Copy, "m4a"),
                _ => (Sound::Wav, "wav"),
            };
            return Some(Need {
                picture: None,
                sound,
                ending,
            });
        };
        let picture = self.picture(film);
        let sound = if self.sounds.iter().all(Track::is_aac) {
            Sound::Copy
        } else {
            Sound::Aac
        };
        let ending = ending.to_ascii_lowercase();
        let fits = self.is("mp4") && ["mp4", "mov", "m4v"].contains(&&*ending);
        let is_fine = picture.is_none() && sound == Sound::Copy && fits;
        (!is_fine).then_some(Need {
            picture,
            sound,
            ending: "mp4",
        })
    }

    /// None: it can stay as it is.
    fn picture(&self, film: &Track) -> Option<Picture> {
        let about = &film.about;
        let (step, is_even, is_held) = rhythm(&film.times, film.end);
        let is_hdr = ["smpte2084", "arib-std-b67"].contains(&&*about.color_transfer);
        let is_plain = ["yuv420p", "yuvj420p"].contains(&&*about.pix_fmt);
        let is_large = about.width.max(about.height) > LARGEST.0;
        if about.codec_name == "h264" && is_plain && is_even && !is_hdr && !is_large {
            return None;
        }
        let rate = if is_even {
            constant_rate(&about.r_frame_rate, step)
        } else {
            nearest_rate(step)
        };
        // ffmpeg turns the picture itself, before the filters.
        let turns = about.side_data_list.iter().find_map(|data| data.rotation);
        let is_turned = turns.is_some_and(|by| (by.abs() % 180.0 - 90.0).abs() < 45.0);
        let size = fitting(if is_turned {
            (about.height, about.width)
        } else {
            (about.width, about.height)
        });

        let mut filters = Vec::new();
        if !is_even || is_held {
            // Counted from the first frame, so that a constant part keeps each of its frames. Unlike
            // `-r` it knows how long the last frame is shown.
            let first = (film.first() - self.start).max(0.0);
            filters.push(format!("fps=fps={}:start_time={first:.6}", rate.0));
        }
        // A line less, and the others stay sharp. In the filter's own words, since a site can change
        // the size in the middle.
        if !is_large && (about.width % 2 == 1 || about.height % 2 == 1) {
            filters.push("crop=trunc(iw/2)*2:trunc(ih/2)*2:0:0".into());
        }
        // Also for a size that stays, for the same reason.
        let mut scale = format!("scale={}:{}", size.0, size.1);
        if ["gb", "rgb", "bgr", "0rgb", "argb", "abgr", "pal8"]
            .iter()
            .any(|start| about.pix_fmt.starts_with(start))
        {
            scale += ":out_color_matrix=bt709:out_range=tv";
        }
        filters.push(scale);
        if ["", "1:1", "0:1", "N/A"].contains(&&*about.sample_aspect_ratio) {
            // Rounding to even sides would leave it a little off.
            filters.push("setsar=1".into());
        }
        if is_hdr {
            filters.push(to_sdr(&about.color_transfer, about.color_range == "pc"));
        }
        Some(Picture {
            size,
            key: (rate.1.floor() as u32).max(1),
            rate: rate.0,
            filters,
        })
    }

    /// Which share of the frames may be broken. ffmpeg has one number for the picture and each sound,
    /// so the shortest of them decides.
    fn allowed(&self, need: &Need) -> f64 {
        let sounds = self.sounds.iter();
        let sounds = sounds.filter(|sound| need.sound != Sound::Copy && !sound.is_aac());
        let counts = self.film.iter().chain(sounds).map(|track| track.count);
        let least = f64::from(counts.min().unwrap_or(1).max(1));
        (2.5 / least).clamp(DAMAGED, DAMAGED_AT_MOST)
    }

    /// For ffmpeg. The answer to `-progress` comes on its pipe for output.
    pub fn args(&self, need: &Need, encoder: Encoder, from: &Path, to: &Path) -> Vec<OsString> {
        let mut args: Vec<OsString> = ["-nostdin", "-y"].map(Into::into).into();
        if need.picture.is_some() {
            // Without them a picture that is frozen or broken in places passes for a good one.
            let rate = self.allowed(need).to_string();
            args.extend(["-max_error_rate", &rate, "-err_detect:v", "+explode"].map(Into::into));
        }
        args.extend(["-i".into(), from.into()]);
        let mut add = |more: &[&str]| args.extend(more.iter().map(Into::into));
        add(&["-v", "error", "-nostats"]);
        add(&["-progress", "pipe:1", "-stats_period", "0.5"]);
        for track in self.tracks() {
            add(&["-map", &format!("0:{}", track.about.index)]);
        }
        // An MP4 has them as one more stream, which not every program expects.
        add(&["-map_chapters", "-1"]);
        match &need.picture {
            Some(picture) => {
                let mut filters = picture.filters.clone();
                filters.push(format!("format={}", encoder.pixels()));
                add(&["-vf", &filters.join(",")]);
                add(&["-fps_mode", "cfr", "-r", &picture.rate]);
                add(encoder.args());
                add(&["-profile:v", "high", "-g", &picture.key.to_string()]);
            }
            None if self.film.is_some() => add(&["-c:v", "copy"]),
            None => {}
        }
        // Fills holes with silence, or what follows would come too early.
        let even = "aresample=48000:async=1:first_pts=0";
        match need.sound {
            _ if self.sounds.is_empty() => {}
            Sound::Copy => add(&["-c:a", "copy"]),
            Sound::Aac => {
                // Those that AAC has a number for. Others need a description that few programs read.
                let layouts = "aformat=channel_layouts=mono|stereo|3.0|4.0|5.0|5.1";
                for (n, sound) in self.sounds.iter().enumerate() {
                    if sound.is_aac() {
                        add(&[&format!("-c:a:{n}"), "copy"]);
                        continue;
                    }
                    add(&[&format!("-filter:a:{n}"), &format!("{even},{layouts}")]);
                    add(&[&format!("-c:a:{n}"), "aac", &format!("-b:a:{n}"), "320k"]);
                }
            }
            Sound::Wav => {
                add(&["-af", even]);
                // A plain WAV ends at 4 GB.
                add(&["-c:a", "pcm_s16le", "-rf64", "auto"]);
            }
        }
        if need.ending != "wav" {
            add(&["-movflags", "+faststart"]);
        }
        args.push(to.into());
        args
    }
}

/// The usual step from one frame to the next, whether it is always that one, and whether the last
/// frame is shown for longer, which ffmpeg only does with `fps`. `times` are sorted.
fn rhythm(times: &[f64], end: f64) -> (f64, bool, bool) {
    let mut times = times.to_vec();
    times.dedup_by(|b, a| *b - *a < 0.0001);
    let mut steps: Vec<f64> = times.windows(2).map(|pair| pair[1] - pair[0]).collect();
    let [first, .., last] = times[..] else {
        // One picture, perhaps under a whole song.
        let shown = times.first().map_or(0.0, |first| end - first);
        return (shown.max(0.0), shown <= 1.0, false);
    };
    steps.sort_by(f64::total_cmp);
    // The most steps that differ only by rounding.
    let (mut from, mut best) = (0, 0..0);
    for to in 0..steps.len() {
        while steps[to] - steps[from] > 2.0 * ROUNDED {
            from += 1;
        }
        if to + 1 - from > best.len() {
            best = from..to + 1;
        }
    }
    let usual = steps[best.clone()].iter().sum::<f64>() / best.len() as f64;
    let is_odd = |step: &&f64| (**step - usual).abs() > ROUNDED;
    let odd = steps.iter().filter(is_odd).count();
    // Programs count frames, so each one that is missing brings picture and sound apart.
    let off = times.iter().zip(0_u32..);
    let off = off.map(|(at, number)| at - first - f64::from(number) * usual);
    let (least, most) = off.fold((0.0, 0.0), |(least, most): (f64, f64), off| {
        (least.min(off), most.max(off))
    });
    let is_held = end - last > usual + APART;
    let is_even =
        odd <= (steps.len() / FEW).max(2) && most - least <= APART && usual <= 1.0 && last > first;
    if is_even {
        return (usual, true, is_held);
    }
    // A phone is now too early and now too late, but right on the whole.
    let near = steps
        .iter()
        .filter(|step| (*step / usual - 1.0).abs() < 0.35);
    let (sum, count) = near.fold((0.0, 0.0), |(sum, count), step| (sum + step, count + 1.0));
    (sum / count, false, is_held)
}

fn nearest_rate(step: f64) -> (String, f64) {
    let rate = 1.0 / step.max(0.001);
    let value = |(over, under): (u32, u32)| f64::from(over) / f64::from(under);
    let nearest = RATES.into_iter().min_by(|a, b| {
        let off = |usual| (value(usual) - rate).abs();
        off(*a).total_cmp(&off(*b))
    });
    let nearest = nearest.unwrap_or((25, 1));
    (format!("{}/{}", nearest.0, nearest.1), value(nearest))
}

/// `told` is what ffprobe says. It is more exact than the times, but can be quite wrong.
fn constant_rate(told: &str, step: f64) -> (String, f64) {
    let value = told.split_once('/').and_then(|(over, under)| {
        let (over, under) = (over.parse::<f64>().ok()?, under.parse::<f64>().ok()?);
        (over > 0.0 && under > 0.0).then(|| over / under)
    });
    let fits = |rate: f64| (rate * step - 1.0).abs() < 0.002;
    // There is no step to compare it with if there is only one frame.
    if let Some(value) = value.filter(|value| fits(*value)) {
        return (told.into(), value);
    }
    let nearest = nearest_rate(step);
    if fits(nearest.1) || step <= 0.0 {
        return nearest;
    }
    (format!("{:.3}", 1.0 / step), 1.0 / step)
}

/// Within `LARGEST`, with the even sides that 4:2:0 needs.
fn fitting((width, height): (u32, u32)) -> (u32, u32) {
    let (long, short) = (width.max(height), width.min(height));
    let even = |side: f64| ((side / 2.0) as u32 * 2).max(2);
    if long <= LARGEST.0 {
        return (even(width.into()), even(height.into()));
    }
    let by = f64::from(LARGEST.0) / f64::from(long);
    let by = by.min(f64::from(LARGEST.1) / f64::from(short.max(1)));
    // To the nearest one, not down.
    let side = |side: u32| even(f64::from(side) * by + 1.0);
    (side(width), side(height))
}

/// From HDR to the colours of an ordinary screen. The white of a page (203 nits) becomes a little
/// darker than the brightest there is, what is darker than 60 nits stays as it was, and 1000 nits
/// are the brightest. That is how most films are made, whatever they say about themselves.
/// What they say goes at the end, or programs would take the new file for HDR too.
fn to_sdr(transfer: &str, is_full: bool) -> String {
    let range = if is_full { "pc" } else { "tv" };
    format!(
        "zscale=tin={transfer}:pin=bt2020:min=bt2020nc:rin={range}:t=linear:npl=203,\
         format=gbrpf32le,zscale=p=bt709,tonemap=mobius:param=0.3:desat=0:peak=4.93,\
         zscale=t=bt709:m=bt709:r=tv,sidedata=mode=delete"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "codec pix_fmt WxH, codec..." with the times of the frames. The sound goes to `length`. With
    /// "held" in `more` one more frame comes there, and stays for 3 seconds.
    fn found(kind: &str, streams: &str, more: &str, times: &[f64], length: f64) -> Found {
        let stream = |(index, text): (usize, &str)| {
            let parts: Vec<&str> = text.split_whitespace().collect();
            match parts[..] {
                [codec, pixels, size] => {
                    let (width, height) = size.split_once('x').unwrap();
                    format!(
                        r#"{{"index": {index}, "codec_type": "video", "codec_name": "{codec}",
                        "pix_fmt": "{pixels}", "width": {width}, "height": {height} {more}}}"#
                    )
                }
                _ => format!(
                    r#"{{"index": {index}, "codec_type": "audio", "codec_name": "{text}"}}"#
                ),
            }
        };
        let list: Vec<String> = streams.split(", ").enumerate().map(stream).collect();
        let list = list.join(",");
        let answer = format!(r#"{{"streams": [{list}], "format": {{"format_name": "{kind}"}}}}"#);
        let mut found = Found::read(&answer).unwrap();
        for at in times {
            found.take(&format!("0,{at:.6},N/A,0.01,___"));
        }
        if more.contains("held") {
            found.take(&format!("0,{length:.6},N/A,3,___"));
        }
        let sound = found.sounds.first().map(|sound| sound.about.index);
        if let Some(sound) = sound {
            found.take(&format!("{sound},-0.021333,-0.021333,0.021333,KD_"));
            found.take(&format!("{sound},0.000000,0.000000,0.020000,K__"));
            found.take(&format!("{sound},{},N/A,0.02,K__", length - 0.02));
        }
        assert!(found.close());
        found
    }

    fn told(need: Option<Need>) -> String {
        let Some(need) = need else {
            return "fine".into();
        };
        let picture = need.picture.map(|picture| {
            let has = |what: &str| picture.filters.iter().any(|filter| filter.contains(what));
            let steady = if has("fps=") { " made steady" } else { "" };
            let sdr = if has("tonemap") { " from HDR" } else { "" };
            let (width, height) = picture.size;
            format!("{width}x{height} at {}{steady}{sdr}, ", picture.rate)
        });
        let picture = picture.unwrap_or_default();
        format!("{picture}{:?}, {}", need.sound, need.ending)
    }

    #[test]
    fn only_what_programs_do_not_open_is_changed() {
        // Frames of 20 seconds, rounded as in WebM.
        let steady = |rate: f64| -> Vec<f64> {
            let frames = (0..(20.0 * rate) as u32).map(|n| f64::from(n) / rate);
            frames.map(|at| (at * 1000.0).round() / 1000.0).collect()
        };
        let (thirty, film) = (steady(30.0), steady(24000.0 / 1001.0));
        let without = |times: &[f64], left_out: fn(usize) -> bool| -> Vec<f64> {
            let times = times.iter().enumerate();
            times
                .filter(|(n, _)| !left_out(*n))
                .map(|(_, at)| *at)
                .collect()
        };
        let few_gone = without(&thirty, |n| n == 200 || n == 400);
        let long_hole = without(&thirty, |n| (200..212).contains(&n));
        let screen = without(&steady(60.0), |n| n % 5 == 1 || n % 7 == 1);
        let phone: Vec<f64> = (0_u32..600)
            .map(|n| f64::from(n) / 29.97 + f64::from(n * 7 % 5) * 0.002)
            .collect();
        let fast = without(&steady(240.0), |n| n % 9 == 0);
        let still = [0.0, 10.0];
        let (mp4, web, ts) = ("mov,mp4,m4a", "matroska,webm", "mpegts");
        let pq = r#", "color_transfer": "smpte2084""#;
        let held = r#", "held": true"#;
        let turned = r#", "side_data_list": [{"rotation": -90}]"#;
        let r = |rate: &str| format!(r#", "r_frame_rate": "{rate}""#);
        let (ntsc, wrong) = (r("24000/1001"), r("90000/1"));

        let h264 = "h264 yuv420p 1920x1080, aac";
        for (kind, ending, streams, more, times, expected) in [
            (mp4, "mp4", h264, "", &thirty[..], "fine"),
            (mp4, "MOV", "h264 yuvj420p 1080x1920", "", &thirty, "fine"),
            (mp4, "mp4", h264, "", &few_gone, "fine"),
            (mp4, "mp4", h264, turned, &film, "fine"),
            (web, "mkv", h264, "", &film, "Copy, mp4"),
            (ts, "ts", h264, "", &thirty, "Copy, mp4"),
            (mp4, "3gp", h264, "", &thirty, "Copy, mp4"),
            (
                mp4,
                "mp4",
                "h264 yuv420p 1920x1080, opus",
                "",
                &thirty,
                "Aac, mp4",
            ),
            (
                mp4,
                "mp4",
                "h264 yuv420p 1920x1080, mp3",
                "",
                &thirty,
                "Aac, mp4",
            ),
            (
                web,
                "webm",
                "vp9 yuv420p 1920x1080, opus",
                &ntsc,
                &film,
                "1920x1080 at 24000/1001, Aac, mp4",
            ),
            (
                mp4,
                "mp4",
                "av1 yuv420p 1919x801, aac",
                &wrong,
                &film,
                "1918x800 at 24000/1001, Copy, mp4",
            ),
            (
                mp4,
                "mp4",
                "hevc yuv420p 1920x1080, aac",
                "",
                &thirty,
                "1920x1080 at 30/1, Copy, mp4",
            ),
            (
                mp4,
                "mp4",
                "h264 yuv420p10le 1920x1080",
                "",
                &thirty,
                "1920x1080 at 30/1, Copy, mp4",
            ),
            (
                mp4,
                "mp4",
                "h264 yuv444p 1920x1080",
                "",
                &thirty,
                "1920x1080 at 30/1, Copy, mp4",
            ),
            (
                mp4,
                "mp4",
                h264,
                "",
                &screen,
                "1920x1080 at 60/1 made steady, Copy, mp4",
            ),
            (
                mp4,
                "mp4",
                h264,
                "",
                &phone,
                "1920x1080 at 30000/1001 made steady, Copy, mp4",
            ),
            (
                mp4,
                "mp4",
                h264,
                "",
                &fast,
                "1920x1080 at 60/1 made steady, Copy, mp4",
            ),
            (
                mp4,
                "mp4",
                h264,
                "",
                &long_hole,
                "1920x1080 at 30/1 made steady, Copy, mp4",
            ),
            (mp4, "mp4", h264, held, &thirty, "fine"),
            (
                mp4,
                "mp4",
                "vp9 yuv420p 1920x1080, aac",
                held,
                &thirty,
                "1920x1080 at 30/1 made steady, Copy, mp4",
            ),
            (
                mp4,
                "mp4",
                h264,
                "",
                &still,
                "1920x1080 at 24000/1001 made steady, Copy, mp4",
            ),
            (
                mp4,
                "mp4",
                "hevc yuv420p10le 3840x2160, aac",
                pq,
                &thirty,
                "3840x2160 at 30/1 from HDR, Copy, mp4",
            ),
            (
                web,
                "webm",
                "vp9 yuv420p 7680x4320, opus",
                "",
                &thirty,
                "4096x2304 at 30/1, Aac, mp4",
            ),
            (
                mp4,
                "mp4",
                "h264 yuv420p 7680x3200",
                turned,
                &thirty,
                "1706x4096 at 30/1, Copy, mp4",
            ),
            (mp4, "m4a", "aac", "", &[], "fine"),
            ("mp3", "mp3", "mp3", "", &[], "fine"),
            ("wav", "wav", "pcm_s24le", "", &[], "fine"),
            (web, "mkv", "aac", "", &[], "Copy, m4a"),
            (web, "weba", "opus", "", &[], "Wav, wav"),
            ("flac", "flac", "flac", "", &[], "Wav, wav"),
        ] {
            let found = found(kind, streams, more, times, 20.0);
            assert_eq!(
                told(found.need(ending, false)),
                expected,
                "{streams} in {ending}"
            );
        }
        // Where a WAV was chosen, other sound will not do.
        let sound = |kind, codec| found(kind, codec, "", &[], 20.0).need("mkv", true);
        assert_eq!(told(sound(web, "aac")), "Wav, wav");
        assert_eq!(told(sound("wav", "pcm_s16le")), "fine");
    }

    #[test]
    fn what_is_shorter_is_not_the_whole() {
        let of = |streams: &str, frames: u32, sound: f64| {
            let times: Vec<f64> = (0..frames).map(|n| f64::from(n) / 25.0).collect();
            found("mov,mp4", streams, "", &times, sound)
        };
        let both = "h264 yuv420p 640x360, aac";
        let source = of(both, 500, 20.0);
        assert!(of(both, 497, 20.1).is_all_of(&source));
        // The film, the sound, or all of it.
        assert!(!of(both, 480, 20.0).is_all_of(&source));
        assert!(!of(both, 500, 19.5).is_all_of(&source));
        assert!(!of("h264 yuv420p 640x360", 500, 0.0).is_all_of(&source));
        assert!(!of(both, 500, 20.5).is_all_of(&source));
    }
}
