//! The command lines. Each is a list of arguments, never a line for a shell.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use super::output::{DONE, META, POST, PROGRESS};
use super::{Choice, Container, Kind, SignIn, SubChoice, ToolSet};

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
    /// Pauses between requests, for sites that watch an account.
    pub gentle: bool,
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

/// Asks what is behind an address. The answer is one line of JSON for `Media::read`.
pub fn probe_args(tools: &ToolSet, url: &str, sign_in: &SignIn, playlist: bool) -> Vec<OsString> {
    let mut args = base(tools);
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
    if let Some(item) = job.item {
        args.add(["--playlist-items", &item.to_string()]);
        // Without this, a page that now gives one video, or a list in another shape, would save
        // that instead. With it nothing is saved, and the job fails.
        args.add(["--match-filters", &format!("playlist_index={item}")]);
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
        args.add(["-f", "b[protocol^=m3u8]/b"]);
        args.add(["-S", &resolution(job.choice.height)]);
    } else {
        match job.choice.kind {
            Kind::Video => args.video(&job.choice, job.format_id.as_deref()),
            Kind::Audio => args.audio(job.choice.container, job.format_id.as_deref()),
        }
        args.subtitles(&job.choice.subs);
    }
    args.finish(&job.url)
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
        self.add([
            "--print",
            &format!(
                "before_dl:{META} [%(.{{id,title,format_id,filesize,filesize_approx,is_live}})j,\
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

    fn video(&mut self, choice: &Choice, format_id: Option<&str>) {
        let res = resolution(choice.height);
        let (formats, sort, merge) = match choice.container {
            Container::Mp4 => (
                "bv*+ba/b",
                format!("{res},vcodec:h264,acodec:aac"),
                Some("mp4/mkv"),
            ),
            Container::Mkv => ("bv*+ba/b", format!("{res},fps"), Some("mkv")),
            Container::Webm => (
                "bv*[ext=webm]+ba[ext=webm]/b[ext=webm]/bv*+ba/b",
                format!("{res},fps"),
                Some("webm/mkv"),
            ),
            // The sound containers belong to `Kind::Audio`; here they ask for nothing special.
            Container::M4a | Container::Mp3 | Container::Opus | Container::Original => {
                ("bv*+ba/b", format!("{res},fps"), None)
            }
        };
        self.add(["-f", &resuming(format_id, formats)]);
        self.add(["-S", &sort]);
        if let Some(merge) = merge {
            self.add(["--merge-output-format", merge]);
        }
    }

    fn audio(&mut self, container: Container, format_id: Option<&str>) {
        // A site that has the wanted kind of sound gives it, so that nothing is lost by changing it.
        let (format, wanted) = match container {
            Container::M4a => ("m4a", "ba[acodec^=mp4a]/ba/b"),
            Container::Mp3 => ("mp3", "ba/b"),
            Container::Opus => ("opus", "ba[acodec^=opus]/ba/b"),
            Container::Original | Container::Mp4 | Container::Mkv | Container::Webm => {
                ("best", "ba/b")
            }
        };
        self.add(["-f", &resuming(format_id, wanted), "-x"]);
        self.add(["--audio-format", format, "--audio-quality", "0"]);
        self.add(["--embed-metadata", "--embed-thumbnail"]);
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
fn resolution(height: Option<u32>) -> String {
    height.map_or_else(|| "res".into(), |height| format!("res:{height}"))
}

/// Asks for the format of the earlier run first. An id that the format language would read as
/// something else is left out; the same choice then finds the same format by its order.
fn resuming(format_id: Option<&str>, formats: &str) -> String {
    let plain = |id: &&str| {
        !id.is_empty()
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
