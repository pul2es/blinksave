//! What a row says about its download, in words.

use std::time::SystemTime;

use blinksave_engine::{
    queue::{Job, State, Step},
    ytdlp::{Choice, Container, Kind, Problem},
};

use super::words::{
    DOT, container, format_of, host, quality, size, size_of, speed, time_left, what_file,
};

/// Of a saved file.
pub const MISSING: &str = "File was moved or deleted";

/// The second line of a row.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub text: String,
    /// It tells why something went wrong.
    pub bad: bool,
    /// It has numbers that move.
    pub figures: bool,
    /// A check stands before it.
    pub check: bool,
    /// All that there is to say, if the text says less.
    pub whole: Option<String>,
}

impl Line {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }

    fn figures(text: impl Into<String>) -> Self {
        Self {
            figures: true,
            ..Self::plain(text)
        }
    }

    pub fn checked(text: impl Into<String>) -> Self {
        Self {
            check: true,
            ..Self::plain(text)
        }
    }

    pub fn bad(text: impl Into<String>) -> Self {
        Self {
            bad: true,
            ..Self::plain(text)
        }
    }

    fn but_whole(self, whole: String) -> Self {
        let whole = Some(whole).filter(|whole| *whole != self.text);
        Self { whole, ..self }
    }
}

/// How far the videos of a playlist are.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Together {
    pub all: usize,
    pub saved: usize,
    pub failed: usize,
    /// How many bytes are still to come, as far as one can guess.
    pub left: Option<f64>,
}

/// What the line depends on besides the job.
pub struct Around {
    /// For the header of a playlist.
    pub videos: Option<Together>,
    /// Bytes a second, without the quick ups and downs.
    pub speed: Option<f64>,
    /// There is little room, and even less.
    pub tiny: bool,
    pub slim: bool,
    /// The choices of a ready row that no button beside it shows.
    pub hidden: Option<String>,
    /// The state has lasted long enough to be told.
    pub slow: bool,
    /// It has gone on for so long that its length would be known by now.
    pub settled: bool,
    /// The saved file is not where it was.
    pub missing: bool,
    /// Nothing can begin before the tools are there.
    pub no_tools: bool,
}

fn joined<const N: usize>(parts: [Option<String>; N]) -> String {
    let parts: Vec<_> = parts.into_iter().flatten().collect();
    parts.join(DOT)
}

const AGAIN: &str = "Trying again";

/// None: the state is too young to be told.
pub fn line(job: &Job, around: &Around) -> Option<Line> {
    let tiny = around.tiny;
    let wide = |text: String| (!tiny).then_some(text);
    let what = || what(job);
    // The file came whole but wrong, so the bar begins once more. That takes
    // room, so the speed gives way, and in a tiny row the time.
    let again = job.refused.is_some();
    let beside = |text: String| (!tiny && !again).then_some(text);
    let starting = if again {
        "Trying again..."
    } else {
        "Starting..."
    };
    Some(match &job.state {
        State::Reading | State::Waiting if around.no_tools => Line::plain("Waiting for the tools"),
        State::Reading if around.slow => Line::plain("Reading the link..."),
        State::Starting if around.slow => Line::plain(starting),
        State::Pausing if around.slow => Line::plain("Pausing..."),
        State::Reading | State::Starting | State::Pausing => return None,
        State::Running if around.videos.is_none() && !begun(job, around.settled) => {
            return around.slow.then(|| Line::plain(starting));
        }
        // The choices stand there, or in a small window below it.
        State::Ready if around.slim && around.hidden.is_some() => {
            Line::plain(around.hidden.clone().unwrap_or_default())
        }
        State::Ready => Line::plain(joined([Some(site(job)), around.hidden.clone()])),
        State::Waiting => {
            let size = wanted(job).filter(|_| around.videos.is_none());
            let size = size.map(self::size).and_then(wide);
            Line::plain(joined([Some("Waiting".into()), Some(what()), size]))
        }
        State::Running => Line::figures(match (&around.videos, job.total) {
            (Some(videos), _) => joined([
                Some(format!("{} of {}", videos.saved, videos.all)),
                wide(what()),
                around.speed.map(speed).and_then(wide),
                time(videos.left, around.speed),
            ]),
            (None, Some(total)) => joined([
                again.then(|| AGAIN.into()),
                Some(format!("{}%", percent(job))),
                wide(size_of(job.done, total)),
                around.speed.map(speed).and_then(beside),
                time(Some(total.saturating_sub(job.done) as f64), around.speed)
                    .filter(|_| !(again && tiny)),
            ]),
            (None, None) => joined([
                again.then(|| AGAIN.into()),
                Some(format!("{} so far", size(job.done))),
                around.speed.map(speed).and_then(beside),
            ]),
        }),
        State::Paused => Line::plain(joined([
            Some("Paused".into()),
            match (&around.videos, job.total) {
                (Some(videos), _) => Some(format!("{} of {}", videos.saved, videos.all)),
                (None, Some(total)) if job.done > 0 => Some(size_of(job.done, total)),
                (None, None) if job.done > 0 => Some(size(job.done)),
                _ => None,
            },
        ])),
        State::Live => Line::figures(joined([
            Some("Recording live".into()),
            Some(size(job.done)),
        ])),
        State::Finishing(step) => Line::plain(match step {
            _ if job.is_live() && *step != Step::Preparing => "Closing the recording...",
            _ if tiny => "Finishing...",
            Step::Joining => "Putting video and sound together...",
            // The site has all others itself, as a rule. Then they are not changed.
            Step::Converting if job.choice.container == Container::Mp3 => "Changing to MP3...",
            Step::Converting if job.choice.container == Container::Wav => "Changing to WAV...",
            Step::Converting => "Finishing the sound...",
            Step::Subtitles => "Adding subtitles...",
            Step::Preparing => "Preparing for editing...",
        }),
        State::Offline { again_at } => {
            let left = again_at
                .duration_since(SystemTime::now())
                .unwrap_or_default();
            let left = left.as_secs_f64().ceil();
            let again = if tiny { "Retry" } else { "Trying again" };
            Line::figures(match around.slim {
                true => format!("Offline. {again} in {left} s"),
                false => format!("No connection. {again} in {left} s"),
            })
        }
        State::Saved(_) if around.missing => Line::plain(MISSING),
        State::Saved(file) => {
            let what = match around.videos {
                // It names the folder of its videos.
                Some(_) => what(),
                None => what_file(job.choice.kind, file, height(job)),
            };
            let what = Some(what).filter(|what| !what.is_empty());
            Line::checked(if file.without_subs {
                let words = Some("Saved without subtitles".into());
                joined([words, what.and_then(wide), wide(size(file.bytes))])
            } else {
                joined([Some("Saved".into()), what, wide(size(file.bytes))])
            })
        }
        State::Failed(problem) => match around.videos {
            Some(videos) if videos.saved > 0 => {
                Line::bad(format!("{} saved, {} failed", videos.saved, videos.failed))
            }
            Some(videos) if videos.failed > 1 => Line::bad(format!("{} failed", videos.failed)),
            _ => {
                let (long, short) = reason(job, problem);
                let long = format!("Couldn't download: {long}");
                Line::bad(if tiny { short } else { long }).but_whole(whole(job, problem))
            }
        },
    })
}

/// The word at the right end of a video of a playlist.
pub fn video_line(job: &Job, tiny: bool, missing: bool) -> Line {
    match &job.state {
        State::Ready => {
            let seconds = job.media.as_ref().and_then(|media| media.seconds);
            Line::plain(seconds.map_or_else(String::new, super::words::length))
        }
        State::Running | State::Starting if job.refused.is_some() && job.done == 0 => {
            Line::plain(AGAIN)
        }
        State::Running if job.done == 0 => Line::plain("Starting"),
        State::Running if job.total.is_some() => Line::figures(format!("{}%", percent(job))),
        State::Running | State::Live => Line::figures(size(job.done)),
        State::Reading | State::Starting => Line::plain("Starting"),
        State::Waiting => Line::plain("Waiting"),
        State::Pausing | State::Paused => Line::plain("Paused"),
        State::Finishing(_) => Line::plain("Finishing"),
        State::Offline { .. } => Line::plain("No connection"),
        State::Saved(_) if missing => Line::plain(MISSING),
        State::Saved(file) if file.without_subs && !tiny => Line::plain("Saved without subtitles"),
        State::Saved(_) => Line::plain("Saved"),
        State::Failed(problem) => {
            let (_, short) = reason(job, problem);
            let text = if tiny { "Failed".into() } else { short };
            Line::bad(text).but_whole(whole(job, problem))
        }
    }
}

/// Whether there is something to tell of its way: some of it has come, and one
/// knows of how much, or that one will not know.
pub fn begun(job: &Job, settled: bool) -> bool {
    job.done > 0 && (job.total.is_some() || settled)
}

/// Its address names a playlist and no video, and it could not be read.
fn is_list(job: &Job) -> bool {
    let has = |part| job.url.contains(part);
    job.media.is_none() && (has("/playlist") || has("list=") && !has("v="))
}

fn time(left: Option<f64>, speed: Option<f64>) -> Option<String> {
    // Without any speed it would be for ever.
    let speed = speed.filter(|speed| *speed > 1000.)?;
    left.map(|left| time_left(left / speed))
}

/// How far it is, from 0 to 1.
pub fn progress(job: &Job) -> f32 {
    match job.total {
        Some(total) if total > 0 => (job.done as f64 / total as f64).min(1.) as f32,
        _ => 0.,
    }
}

/// It is not done before it is done.
fn percent(job: &Job) -> u32 {
    let percent = (f64::from(progress(job)) * 100. + 1e-3).floor();
    (percent as u32).min(99)
}

pub fn site(job: &Job) -> String {
    let site = job.media.as_ref().map(|media| media.site.clone());
    site.filter(|site| !site.is_empty())
        .unwrap_or_else(|| host(&job.url).into())
}

pub fn title(job: &Job) -> String {
    let title = job.media.as_ref().map(|media| media.title.clone());
    title
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| host(&job.url).into())
}

/// The picture that this choice brings: the largest on offer that is not
/// larger than wanted.
fn offer(job: &Job, choice: &Choice) -> Option<(u32, Option<u64>)> {
    let heights = &job.media.as_ref()?.heights;
    let fits = |(height, _): &&(u32, _)| choice.height.is_none_or(|most| *height <= most);
    heights.iter().find(fits).or(heights.last()).copied()
}

/// The height that the video will have.
pub fn height(job: &Job) -> Option<u32> {
    let offer = offer(job, &job.choice).map(|(height, _)| height);
    offer.or(job.choice.height)
}

/// The ending that the site has for this height instead of the wanted MP4.
pub fn other_ending(job: &Job, height: Option<u32>) -> Option<String> {
    let mp4 = job.choice.kind == Kind::Video && job.choice.container == Container::Mp4;
    let others = &job.media.as_ref().filter(|_| mp4)?.other_endings;
    let other = others.iter().find(|(other, _)| Some(*other) == height)?;
    Some(format_of(&other.1))
}

/// The format that the file will have.
pub fn format(job: &Job) -> String {
    let other = other_ending(job, height(job));
    other.unwrap_or_else(|| container(job.choice.container).into())
}

/// "1080p MP4", or "M4A" for sound only.
pub fn what(job: &Job) -> String {
    match job.choice.kind {
        Kind::Audio => format(job),
        Kind::Video => format!("{} {}", quality(height(job)), format(job)),
    }
}

/// How large the file will be, as far as it is known before.
fn wanted(job: &Job) -> Option<u64> {
    job.total.or_else(|| {
        let video = job.choice.kind == Kind::Video;
        offer(job, &job.choice).filter(|_| video)?.1
    })
}

/// How large it is or will be, to add it up.
pub fn weight(job: &Job) -> Option<u64> {
    match &job.state {
        State::Saved(file) => Some(file.bytes),
        _ => wanted(job),
    }
}

/// All that is known of why it failed.
fn whole(job: &Job, problem: &Problem) -> String {
    let why = match problem {
        Problem::Other(message) if !message.trim().is_empty() => {
            // A program can say a lot.
            message.trim().chars().take(600).collect()
        }
        _ => reason(job, problem).0,
    };
    format!("Couldn't download: {why}")
}

/// Why it failed, after a colon, and alone where there is little room.
fn reason(job: &Job, problem: &Problem) -> (String, String) {
    let (long, short) = match problem {
        // YouTube says the same of both.
        Problem::Gone if is_list(job) => (
            "this playlist is private or not there any more",
            "Private or deleted playlist",
        ),
        Problem::NeedsSignIn => (
            "the site wants a sign-in. Sign in with Firefox, then retry",
            "Sign in with Firefox",
        ),
        Problem::Restricted => (
            "only some people may see this video. Sign in with Firefox to an account that may, \
             then retry",
            "Only some people may see it",
        ),
        Problem::CookiesStale => (
            "the sign-in has ended. Sign in again with Firefox, then retry",
            "Sign in again with Firefox",
        ),
        Problem::FirefoxMissing => (
            "the site wants a sign-in, and Firefox was not found",
            "Firefox was not found",
        ),
        Problem::FirefoxBlocked => (
            "the sign-in in Firefox could not be read. Close Firefox, then retry",
            "Close Firefox, then retry",
        ),
        Problem::AgeCheck => (
            "the site wants your account to prove its age",
            "Your age is not proven",
        ),
        Problem::Private => ("this video is private", "This video is private"),
        Problem::Gone => (
            "this video is not available any more",
            "Not available any more",
        ),
        Problem::Region => (
            "this video is not available in your country",
            "Not in your country",
        ),
        Problem::Unsupported => ("this site is not supported", "This site is not supported"),
        Problem::NoVideo => ("there is no video at this link", "No video at this link"),
        Problem::Drm => ("this video is copy-protected", "Copy-protected video"),
        Problem::RateLimited => (
            "the site has had too many requests. Wait a while, then retry",
            "Too many requests",
        ),
        Problem::Network => ("the site did not answer", "The site did not answer"),
        Problem::DiskFull => ("there is no room on the disk", "No room on the disk"),
        Problem::NoAccess => (
            "the folder cannot be written to",
            "Can't write to the folder",
        ),
        Problem::SiteChanged => ("the site has changed", "The site has changed"),
        Problem::Stuck => ("nothing arrived for a long time", "Nothing arrived"),
        Problem::Other(message) => {
            let first = message.lines().next().unwrap_or_default().trim();
            let first = first.trim_end_matches('.');
            return match first {
                "" => ("something went wrong".into(), "Something went wrong".into()),
                first => (first.into(), first.into()),
            };
        }
    };
    (long.into(), short.into())
}
