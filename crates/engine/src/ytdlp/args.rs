//! The command lines. Each is a list of arguments, never a line for a shell.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use super::height::room;
use super::output::{DONE, LIVE, META, POST, PROGRESS};
use super::{Choice, Container, Kind, LONGEST_TEXT, SignIn, SubChoice, ToolSet};

/// One run of yt-dlp that saves a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadSpec {
    pub url: String,
    /// Which video of the page, as in `Entry::item`.
    pub item: Option<u32>,
    pub choice: Choice,
    pub sign_in: SignIn,
    pub work_dir: PathBuf,
    /// The format an earlier run began with, so that its part files are used again.
    pub format_id: Option<String>,
    pub live: bool,
    /// The streams fit into an MP4, see `Media::fits_mp4`. yt-dlp itself takes MKV for all codecs
    /// that it does not know by name.
    pub fits_mp4: bool,
    /// Pauses between requests, for sites that watch an account.
    pub gentle: bool,
    /// Asks for what programs for cutting video open, or what is easily made into it. `choice` stays
    /// what the user chose.
    pub for_editing: bool,
    /// What the site holds was read before, and comes through the input of yt-dlp.
    pub is_read: bool,
}

/// Only these addresses may be given to yt-dlp.
pub fn is_web_address(url: &str) -> bool {
    let starts_with = |scheme: &str| {
        url.get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
            && url.len() > scheme.len()
    };
    starts_with("https://") || starts_with("http://")
}

/// A way into YouTube that needs neither its player script nor Deno, which take more than half of
/// the time. The lists of pieces that are left out hold the same pictures again.
const QUICK: &str = "youtube:player_client=visionos;skip=hls";

/// Asks what is behind an address. The answer is one line of JSON for `Media::read`.
/// `quick`: for a video of YouTube, see `quick`.
pub fn probe_args(
    tools: &ToolSet,
    url: &str,
    sign_in: &SignIn,
    playlist: bool,
    quick: bool,
) -> Vec<OsString> {
    let mut args = base(tools);
    if quick {
        args.add(["--extractor-args", QUICK]);
    }
    args.add(["-J", "--flat-playlist"]);
    args.add([if playlist {
        "--yes-playlist"
    } else {
        "--no-playlist"
    }]);
    args.sign_in(sign_in);
    args.finish(url)
}

pub fn download_args(tools: &ToolSet, job: &DownloadSpec) -> Vec<OsString> {
    let mut args = base(tools);
    // Every video of a playlist is a job of its own, whatever else its address names.
    args.add(["--no-playlist"]);
    let mut filters = Vec::new();
    if let Some(item) = job.item {
        args.add(["--playlist-items", &item.to_string()]);
        // Without this, a page that now gives one video, or a list in another shape, would save
        // that instead. With it nothing is saved, and the job fails.
        filters.push(format!("playlist_index={item}"));
    }
    if !job.live {
        // Told by `LIVE`, and then begun anew as a recording. A recording that starts here would
        // give ffmpeg the cookies on its command line, where every program can read them.
        filters.push("!is_live".into());
    }
    if !filters.is_empty() {
        args.add(["--match-filters", &filters.join(" & ")]);
    }
    args.sign_in(&job.sign_in);
    if job.gentle {
        args.add(["--sleep-requests", "0.75"]);
        args.add(["--sleep-interval", "10"]);
        args.add(["--max-sleep-interval", "20"]);
    }
    args.report();
    args.output(&job.work_dir);
    if job.live {
        // One stream, so that a recording cut short is still a file that plays.
        let mut formats: Vec<String> = boxes(job.choice.height)
            .iter()
            .map(|fits| format!("b[protocol^=m3u8]{fits}"))
            .collect();
        formats.push(format!("b[protocol^=m3u8]/{BOTH}"));
        args.add(["-f", &formats.join("/")]);
        args.add(["-S", &resolution(job)]);
    } else {
        match job.choice.kind {
            Kind::Video => args.video(job),
            Kind::Audio => args.audio(job),
        }
        args.subtitles(&job.choice.subs);
        // Without the first one, a piece that cannot be fetched is left out, and the file counts as
        // whole. The second one lets a new run put the file together anew, see `drop_joined`.
        args.add(["--abort-on-unavailable-fragments", "--keep-fragments"]);
    }
    if job.is_read {
        args.add(["--load-info-json", "-"]);
        return args.0;
    }
    args.finish(&job.url)
}

/// Picture and sound in one. An rtmp stream needs a program that Blinksave does not have.
const BOTH: &str = "b[protocol!^=rtmp]";
/// The same for each alone, then for both.
const PAIR: &str = "bv*[protocol!^=rtmp]+ba[protocol!^=rtmp]/b[protocol!^=rtmp]";
/// At one height MP4 comes before WebM, because then the file can be an MP4: H.264, or else AV1. The
/// way of sending is there for VP9, which YouTube also sends in pieces of MP4. Stereo comes
/// before 5.1 sound, which can be larger than a small picture. `offer` counts on this order.
const MP4_ORDER: &str = "vext,proto,vcodec:h264,acodec:aac,channels:2";

/// Filters for a picture of this height, for an upright one and for a wide one. yt-dlp's own `res`
/// goes by the shorter side, and would take a film of 2560x1072 for 1080p.
fn boxes(height: Option<u32>) -> Vec<String> {
    let Some((long, short)) = height.map(room) else {
        return Vec::new();
    };
    vec![
        format!("[aspect_ratio<1][width<=?{short}][height<=?{long}]"),
        // A shape that is not known passes here.
        format!("[aspect_ratio>=?1][width<=?{long}][height<=?{short}]"),
    ]
}

/// The best pair in each of the boxes. `more` is one more filter for all.
fn pairs(height: Option<u32>, more: &str) -> String {
    let pair = |fits: String| {
        format!(
            "bv*[protocol!^=rtmp]{more}{fits}+ba[protocol!^=rtmp]{more}/b[protocol!^=rtmp]{more}{fits}/"
        )
    };
    boxes(height).into_iter().map(pair).collect()
}

struct Args(Vec<OsString>);

fn base(tools: &ToolSet) -> Args {
    let mut args = Args(Vec::new());
    args.add(["--ignore-config", "--no-plugin-dirs", "--no-update"]);
    args.add(["--color", "never", "--encoding", "utf-8"]);
    args.add(["--ffmpeg-location"]);
    args.0.push(tools.ffmpeg_dir.clone().into());
    args.add(["--js-runtimes"]);
    args.prefixed("deno:", &tools.deno);
    args
}

impl Args {
    fn add<const N: usize>(&mut self, args: [&str; N]) {
        self.0.extend(args.map(OsString::from));
    }

    fn prefixed(&mut self, prefix: &str, path: &Path) {
        let mut arg = OsString::from(prefix);
        arg.push(path);
        self.0.push(arg);
    }

    fn sign_in(&mut self, sign_in: &SignIn) {
        match sign_in {
            SignIn::None => {}
            SignIn::Firefox { profile: None } => self.add(["--cookies-from-browser", "firefox"]),
            SignIn::Firefox {
                profile: Some(folder),
            } => self.add(["--cookies-from-browser", &format!("firefox:{folder}")]),
        }
    }

    /// Everything read by `read_line`. The `j` conversion writes plain ASCII, which no code page
    /// can damage. The fields are named one by one, because the whole would bring headers,
    /// cookies and signed addresses with it.
    fn report(&mut self) {
        self.add(["--newline", "--progress", "--no-simulate"]);
        self.add(["--progress-delta", "0.2"]);
        self.add([
            "--progress-template",
            &format!(
                "download:{PROGRESS} %(progress.{{status,downloaded_bytes,total_bytes,\
                 total_bytes_estimate,speed,fragment_index,fragment_count,filename}})j"
            ),
        ]);
        self.add([
            "--progress-template",
            &format!("postprocess:{POST} %(progress.{{status,postprocessor}})j"),
        ]);
        self.add(["--print", &format!("pre_process:{LIVE} %(is_live)j")]);
        self.add([
            "--print",
            &format!(
                "before_dl:{META} [%(.{{id,title,format_id,protocol,filesize,filesize_approx}})j,\
                 %(requested_formats.:.{{format_id,filesize,filesize_approx}}|[])j]"
            ),
        ]);
        self.add(["--print", &format!("after_move:{DONE} %(filepath)j")]);
    }

    /// The title is not in the name: it may be too long, and it may change between two runs. The
    /// format id is, so that another format is never added to an old part file.
    fn output(&mut self, work_dir: &Path) {
        self.add(["-P"]);
        self.prefixed("home:", work_dir);
        self.add(["-o", "media.%(format_id).60B.%(ext)s"]);
        self.add(["--windows-filenames", "--continue"]);
    }

    fn video(&mut self, job: &DownloadSpec) {
        let (choice, format_id) = (&job.choice, job.format_id.as_deref());
        let res = resolution(job);
        let any = format!("{}{PAIR}", pairs(choice.height, ""));
        let (formats, sort, merge): (String, _, _) = match choice.container {
            // The codecs do not matter then, since the file is made anew where it has to be. An MP4
            // of VP8 cannot be made at all, and an SDR picture was not counted on in `fits_mp4`.
            _ if job.for_editing => (any, format!("{res},{MP4_ORDER}"), Some("mp4/mkv")),
            Container::Mp4 => (
                any,
                format!("{res},{MP4_ORDER}"),
                Some(if job.fits_mp4 { "mp4" } else { "mp4/mkv" }),
            ),
            Container::Mkv => (any, format!("{res},fps"), Some("mkv")),
            Container::Webm => (
                format!(
                    "{}bv*[ext=webm]+ba[ext=webm]/b[ext=webm]/{any}",
                    pairs(choice.height, "[ext=webm]")
                ),
                format!("{res},fps"),
                Some("webm/mkv"),
            ),
            // The sound containers belong to `Kind::Audio`; here they ask for nothing special.
            Container::M4a
            | Container::Mp3
            | Container::Opus
            | Container::Wav
            | Container::Original => (any, format!("{res},fps"), None),
        };
        self.add(["-f", &resuming(format_id, &formats)]);
        self.add(["-S", &sort]);
        if let Some(merge) = merge {
            self.add(["--merge-output-format", merge]);
        }
    }

    fn audio(&mut self, job: &DownloadSpec) {
        let container = job.choice.container;
        // A site that has the wanted kind of sound gives it, so that nothing is lost by changing it.
        let (format, own) = match container {
            Container::M4a => ("m4a", Some("mp4a")),
            Container::Mp3 => ("mp3", None),
            Container::Opus => ("opus", Some("opus")),
            Container::Wav => ("wav", None),
            Container::Original | Container::Mp4 | Container::Mkv | Container::Webm => {
                ("best", None)
            }
        };
        let any = format!("ba[protocol!^=rtmp]/{BOTH}");
        let formats = match own {
            Some(codec) => format!("ba[acodec^={codec}][protocol!^=rtmp]/{any}"),
            None => any,
        };
        self.add(["-f", &resuming(job.format_id.as_deref(), &formats), "-x"]);
        // Some programs for cutting take an MP3 only if its rate is constant.
        let is_constant = job.for_editing && container == Container::Mp3;
        let quality = if is_constant { "320K" } else { "0" };
        self.add(["--audio-format", format, "--audio-quality", quality]);
        self.add(["--embed-metadata"]);
        if container == Container::Wav {
            // A plain WAV ends at 4 GB. The second one writes the file again with its title.
            let args = "ExtractAudio+ffmpeg_o:-c:a pcm_s16le -ar 48000 -rf64 auto";
            self.add(["--postprocessor-args", args]);
            self.add(["--postprocessor-args", "Metadata+ffmpeg_o:-rf64 auto"]);
        } else {
            // A WAV has no place for a picture.
            self.add(["--embed-thumbnail"]);
        }
        // Both would hold the full address of the page, which can be signed.
        self.add(["--parse-metadata", ":(?P<meta_purl>)"]);
        self.add(["--parse-metadata", ":(?P<meta_comment>)"]);
    }

    fn subtitles(&mut self, subs: &[SubChoice]) {
        // The live chat is listed among the subtitles, but it is a file of messages.
        let subs = || subs.iter().filter(|sub| sub.lang != "live_chat");
        if subs().next().is_none() {
            return;
        }
        if subs().any(|sub| !sub.auto) {
            self.add(["--write-subs"]);
        }
        if subs().any(|sub| sub.auto) {
            self.add(["--write-auto-subs"]);
        }
        let langs: Vec<String> = subs().map(|sub| exactly(&sub.lang)).collect();
        self.add(["--sub-langs", &langs.join(",")]);
        self.add(["--convert-subs", "srt"]);
    }

    fn finish(mut self, url: &str) -> Vec<OsString> {
        self.add(["--", url]);
        self.0
    }
}

/// `res` is the smaller side in yt-dlp too. It is always named: without it the codec would come
/// first, and a small H.264 picture would beat a large one.
///
/// For editing, a picture in SDR comes before one of the same size in HDR, which would have to be
/// changed into it.
fn resolution(job: &DownloadSpec) -> String {
    let height = job.choice.height;
    let res = height.map_or_else(|| "res".into(), |height| format!("res:{}", room(height).1));
    if job.for_editing {
        res + ",hdr:SDR"
    } else {
        res
    }
}

/// Asks for the format of the earlier run first. An id that the format language would read as
/// something else is left out; the same choice then finds the same format by its order.
fn resuming(format_id: Option<&str>, formats: &str) -> String {
    let plain = |id: &&str| {
        !id.is_empty()
            && id.len() <= LONGEST_TEXT
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-_.".contains(c))
    };
    match format_id.filter(plain) {
        Some(id) => format!("{id}/{formats}"),
        None => formats.into(),
    }
}

/// yt-dlp reads languages as regular expressions, split at commas, with a leading `-` for "not".
fn exactly(lang: &str) -> String {
    let mut pattern = String::new();
    for c in lang.chars() {
        match c {
            ',' => pattern.push_str(r"\x2c"),
            c if c.is_ascii_punctuation() && c != '_' => pattern.extend(['\\', c]),
            c => pattern.push(c),
        }
    }
    pattern
}
