//! What a row says about its download, in words.

use std::time::SystemTime;

use blinksave_engine::{
    queue::{Job, SavedFile, State, Step, Unprepared},
    ytdlp::{Container, Kind, Problem},
};

use super::tile::{counted, is_picture};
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
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Together {
    pub all: usize,
    pub saved: usize,
    pub failed: usize,
    /// How many of the saved ones are not prepared for editing.
    pub unprepared: usize,
    /// Some are being prepared, and none is on its way here.
    pub prepares: bool,
    /// Nothing will be on its way here after that either.
    pub only_prepares: bool,
    /// The format that all saved files have.
    pub format: Option<String>,
    /// Of a post: how many are pictures, how many clips, and how much of them is here.
    pub pictures: usize,
    pub clips: usize,
    pub bytes: u64,
    /// How many bytes are still to come, as far as one can guess.
    pub left: Option<f64>,
}

/// What the line depends on besides the job.
#[derive(Default)]
pub struct Around {
    /// For the header of a playlist.
    pub videos: Option<Together>,
    /// Bytes a second, without the quick ups and downs.
    pub speed: Option<f64>,
    /// There is little room, and even less.
    pub tiny: bool,
    pub slim: bool,
    /// So little that the longest words do not fit beside their button.
    pub tight: bool,
    /// The longest words have no room for more after them.
    pub narrow: bool,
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
    /// Another post of its site comes before it.
    pub one_by_one: bool,
    /// Files are prepared for editing.
    pub editing: bool,
    /// It is paused, and only its preparing is left.
    pub prepares: bool,
}

fn joined<const N: usize>(parts: [Option<String>; N]) -> String {
    let parts: Vec<_> = parts.into_iter().flatten().collect();
    parts.join(DOT)
}

/// Only Instagram is as strict.
const ONE_BY_ONE: &str = "Instagram posts go one by one";
const AGAIN: &str = "Trying again";
const PREPARING: &str = "Preparing for editing";
/// Where there is little room.
const PREPARING_SHORT: &str = "Preparing";

/// None: the state is too young to be told.
pub fn line(job: &Job, around: &Around) -> Option<Line> {
    let tiny = around.tiny;
    let wide = |text: String| (!tiny).then_some(text);
    let what = || what(job, around.editing);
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
        State::Ready if job.is_post() => {
            let author = job.media.as_ref().and_then(|media| media.author.clone());
            Line::plain(joined([
                author.and_then(wide),
                Some(files(job, around.videos.as_ref())),
            ]))
        }
        State::Ready => Line::plain(joined([Some(site(job)), around.hidden.clone()])),
        State::Waiting if job.is_post() => Line::plain(joined([
            Some("Waiting".into()),
            Some(files(job, around.videos.as_ref())),
            (around.one_by_one && !around.narrow).then(|| ONE_BY_ONE.into()),
        ])),
        State::Waiting => {
            let size = wanted(job, around.editing).filter(|_| around.videos.is_none());
            let size = size.map(self::size).and_then(wide);
            Line::plain(joined([Some("Waiting".into()), Some(what()), size]))
        }
        State::Running if around.videos.as_ref().is_some_and(|v| v.prepares) => {
            let videos = around.videos.as_ref();
            Line::plain(joined([
                videos.map(|videos| format!("{} of {}", videos.saved, videos.all)),
                Some(if tiny { PREPARING_SHORT } else { PREPARING }.into()),
            ]))
        }
        State::Running => Line::figures(match (&around.videos, job.total) {
            (Some(videos), _) if job.is_post() => joined([
                Some(format!("{} of {}", videos.saved, videos.all)),
                (videos.bytes > 0).then(|| size(videos.bytes)),
            ]),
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
        State::Paused if around.prepares => Line::plain(joined([
            Some("Paused".into()),
            Some(if tiny { PREPARING_SHORT } else { PREPARING }.into()),
        ])),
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
        State::Finishing(Step::Preparing) => Line::figures(joined([
            Some(match around.tight {
                true => PREPARING_SHORT.into(),
                false => PREPARING.into(),
            }),
            job.prepared
                .map(|share| format!("{}%", whole_percent(share))),
            job.left
                .map(|left| time_left(left.as_secs_f64()))
                .and_then(wide),
        ])),
        State::Finishing(step) => Line::plain(match step {
            Step::Converting if job.is_live() && to_wav(job) => "Changing to WAV...",
            _ if job.is_live() => "Closing the recording...",
            _ if tiny => "Finishing...",
            Step::Joining => "Putting video and sound together...",
            // The site has all others itself, as a rule. Then they are not changed.
            Step::Converting if job.choice.container == Container::Mp3 => "Changing to MP3...",
            Step::Converting if to_wav(job) => "Changing to WAV...",
            Step::Converting => "Finishing the sound...",
            Step::Subtitles => "Adding subtitles...",
            Step::Preparing => PREPARING,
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
            let what = match &around.videos {
                Some(videos) if job.is_post() => match videos.saved {
                    1 => "1 file".into(),
                    many => format!("{many} files"),
                },
                // It names the folder of its videos.
                Some(videos) => match &videos.format {
                    Some(format) => what_of(job, format),
                    None => what(),
                },
                None => what_file(job.choice.kind, file, height(job)),
            };
            let what = Some(what).filter(|what| !what.is_empty());
            if let Some(why) = &file.unprepared {
                // Those of a playlist can differ.
                let what = what.filter(|_| around.videos.is_none());
                let words = unprepared(job, file, around.videos.as_ref(), tiny);
                let mut whole = why_unprepared(job, file, why);
                let rest = joined([what, Some(size(file.bytes))]);
                // With the subtitles it is so long that the end can be cut.
                if around.narrow || file.without_subs {
                    whole = format!("{whole}\n{rest}");
                }
                let words = match around.narrow {
                    true => words,
                    false => joined([Some(words), Some(rest)]),
                };
                return Some(Line::checked(words).but_whole(whole));
            }
            Line::checked(if file.without_subs {
                let words = Some("Saved without subtitles".into());
                joined([words, what.and_then(wide), wide(size(file.bytes))])
            } else {
                joined([Some("Saved".into()), what, wide(size(file.bytes))])
            })
        }
        State::Failed(problem) => match &around.videos {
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

/// "6 pictures, 1 video".
fn files(job: &Job, videos: Option<&Together>) -> String {
    match videos {
        Some(videos) => counted(videos.pictures, videos.clips),
        None if is_picture(job) => counted(1, 0),
        None => counted(0, 1),
    }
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
        State::Finishing(Step::Preparing) => match job.prepared {
            Some(share) if !tiny => {
                Line::figures(format!("{PREPARING_SHORT}{DOT}{}%", whole_percent(share)))
            }
            _ => Line::plain(PREPARING_SHORT),
        },
        State::Finishing(_) => Line::plain("Finishing"),
        State::Offline { .. } => Line::plain("No connection"),
        State::Saved(_) if missing => Line::plain(MISSING),
        State::Saved(file) => match &file.unprepared {
            Some(why) => Line::plain(match tiny {
                true => "Not prepared",
                false => "Saved, not prepared",
            })
            .but_whole(why_unprepared(job, file, why)),
            None if file.without_subs && !tiny => Line::plain("Saved without subtitles"),
            None => Line::plain("Saved"),
        },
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

fn percent(job: &Job) -> u32 {
    whole_percent(progress(job).into())
}

/// It is not done before it is done.
fn whole_percent(share: f64) -> u32 {
    ((share * 100. + 1e-3).floor() as u32).min(99)
}

/// It rests, and when it goes on, its bar begins from the beginning: it `was`
/// being prepared, or all of it is here and it will be. `editing`: files are
/// prepared for that.
pub fn prepares_anew(job: &Job, was: bool, editing: bool) -> bool {
    // Other sound than this may be left as it is.
    let changes = job.choice.kind == Kind::Video || job.choice.container == Container::Opus;
    let rests = matches!(job.state, State::Paused | State::Waiting | State::Starting);
    let will = editing && changes && job.done > 0 && job.total == Some(job.done);
    rests && (was || will)
}

pub fn site(job: &Job) -> String {
    let site = job.media.as_ref().map(|media| media.site.clone());
    site.filter(|site| !site.is_empty())
        .unwrap_or_else(|| host(&job.url).into())
}

pub fn title(job: &Job) -> String {
    let title = job.media.as_ref().map(|media| media.title.clone());
    let early = || job.early_title.clone();
    title
        .or_else(early)
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| host(&job.url).into())
}

/// The heights on offer, the largest first, with the sizes of what will come.
/// `editing`: files are prepared for that.
pub fn heights(job: &Job, editing: bool) -> Vec<(u32, Option<u64>)> {
    let Some(media) = &job.media else {
        return Vec::new();
    };
    let size = |(height, usual): &(u32, Option<u64>)| {
        let mut others = media.sizes_for_editing.iter().filter(|_| editing);
        let other = others.find(|(other, _)| other == height);
        (*height, other.map_or(*usual, |(_, size)| *size))
    };
    media.heights.iter().map(size).collect()
}

/// The picture that the choice brings: the largest on offer that is not
/// larger than wanted.
fn offer(job: &Job, editing: bool) -> Option<(u32, Option<u64>)> {
    let heights = heights(job, editing);
    let wanted = job.choice.height;
    let fits = |(height, _): &&(u32, _)| wanted.is_none_or(|most| *height <= most);
    heights.iter().find(fits).or(heights.last()).copied()
}

/// The height that the video will have.
pub fn height(job: &Job) -> Option<u32> {
    let offer = offer(job, false).map(|(height, _)| height);
    offer.or(job.choice.height)
}

/// The ending that the site has for this height instead of the wanted MP4. What
/// is prepared for `editing` is an MP4 in the end.
pub fn other_ending(job: &Job, height: Option<u32>, editing: bool) -> Option<String> {
    let mp4 = !editing && job.choice.kind == Kind::Video && job.choice.container == Container::Mp4;
    let others = &job.media.as_ref().filter(|_| mp4)?.other_endings;
    let other = others.iter().find(|(other, _)| Some(*other) == height)?;
    Some(format_of(&other.1))
}

/// The format that the file will have.
pub fn format(job: &Job, editing: bool) -> String {
    let wanted = match (job.choice.kind, job.choice.container) {
        (Kind::Video, _) if editing => Container::Mp4,
        // The programs for that do not open it.
        (Kind::Audio, Container::Opus) if editing => Container::Wav,
        (_, wanted) => wanted,
    };
    let other = other_ending(job, height(job), editing);
    other.unwrap_or_else(|| container(wanted).into())
}

/// "1080p MP4", or "M4A" for sound only.
pub fn what(job: &Job, editing: bool) -> String {
    what_of(job, &format(job, editing))
}

fn what_of(job: &Job, format: &str) -> String {
    match job.choice.kind {
        Kind::Audio => format.into(),
        Kind::Video => format!("{} {format}", quality(height(job))),
    }
}

fn to_wav(job: &Job) -> bool {
    job.choice.kind == Kind::Audio && job.choice.container == Container::Wav
}

/// Of a file that is saved as it was downloaded.
fn unprepared(job: &Job, file: &SavedFile, videos: Option<&Together>, tiny: bool) -> String {
    if let Some(videos) = videos.filter(|videos| videos.unprepared < videos.all) {
        let some = format!("Saved, {} not prepared", videos.unprepared);
        return if tiny { some } else { some + " for editing" };
    }
    match (to_wav(job), file.without_subs) {
        // Only the sound of a recording is made into one by Blinksave.
        (true, _) if tiny => "Saved, not as WAV",
        (true, _) => "Saved, but not changed to WAV",
        (false, _) if tiny => "Saved, not prepared",
        (false, true) => "Saved without subtitles, not prepared for editing",
        (false, false) => "Saved, but not prepared for editing",
    }
    .into()
}

fn why_unprepared(job: &Job, file: &SavedFile, why: &Unprepared) -> String {
    let what = match to_wav(job) {
        true => "Not changed to WAV",
        false => "Not prepared for editing",
    };
    let why = match why {
        Unprepared::Skipped => "it was skipped",
        Unprepared::Failed(why) => why,
    };
    let subs = match file.without_subs {
        true => ". The subtitles are missing.",
        false => "",
    };
    format!("{what}: {why}{subs}")
}

/// How large the file will be, as far as it is known before.
fn wanted(job: &Job, editing: bool) -> Option<u64> {
    job.total.or_else(|| {
        let video = job.choice.kind == Kind::Video;
        offer(job, editing).filter(|_| video)?.1
    })
}

/// How large it is or will be, to add it up.
pub fn weight(job: &Job, editing: bool) -> Option<u64> {
    match &job.state {
        State::Saved(file) => Some(file.bytes),
        _ => wanted(job, editing),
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
    if job.may_be_post() {
        let of_post = |text: &str| text.replace("his video", "his post");
        return match problem {
            Problem::NoVideo => (
                "there are no pictures and no video at this link".into(),
                "Nothing at this link".into(),
            ),
            _ => (of_post(long), of_post(short)),
        };
    }
    (long.into(), short.into())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use blinksave_engine::{
        queue::JobId,
        ytdlp::{Choice, Media},
    };

    use super::*;

    fn job(kind: Kind, container: Container) -> Job {
        let choice = Choice {
            kind,
            height: None,
            container,
            subs: Vec::new(),
        };
        let mut job = Job::new(JobId(1), "https://a.example/1".into(), choice, "C:/".into());
        job.media = Some(Media {
            heights: vec![(2160, Some(4_000_000_000)), (1080, Some(1_000_000_000))],
            other_endings: vec![(2160, "webm".into())],
            sizes_for_editing: vec![(2160, Some(3_000_000_000))],
            ..Media::default()
        });
        job
    }

    fn text(job: &Job, around: &Around) -> String {
        line(job, around).unwrap().text.to_string()
    }

    #[test]
    fn what_comes_for_editing_is_an_mp4_with_the_size_in_sdr() {
        let video = job(Kind::Video, Container::Mp4);
        assert_eq!(what(&video, false), "2160p WebM");
        assert_eq!(weight(&video, false), Some(4_000_000_000));
        assert_eq!(what(&video, true), "2160p MP4");
        assert_eq!(weight(&video, true), Some(3_000_000_000));
        // A chosen format holds only while files are not prepared.
        assert_eq!(what(&job(Kind::Video, Container::Mkv), true), "2160p MP4");
        assert_eq!(what(&job(Kind::Audio, Container::Opus), true), "WAV");
        assert_eq!(what(&job(Kind::Audio, Container::Mp3), true), "MP3");
    }

    #[test]
    fn preparing_tells_only_what_is_known() {
        let mut video = job(Kind::Video, Container::Mp4);
        video.state = State::Finishing(Step::Preparing);
        let (wide, tiny) = (
            Around::default(),
            Around {
                tiny: true,
                ..Around::default()
            },
        );
        assert_eq!(text(&video, &wide), "Preparing for editing");
        video.prepared = Some(0.999);
        assert_eq!(text(&video, &wide), "Preparing for editing  ·  99%");
        video.prepared = Some(0.43);
        video.left = Some(Duration::from_secs(120));
        let whole = "Preparing for editing  ·  43%  ·  2 min left";
        assert_eq!(text(&video, &wide), whole);
        assert_eq!(text(&video, &tiny), "Preparing for editing  ·  43%");
    }

    #[test]
    fn only_what_is_changed_is_prepared_anew() {
        let mut video = job(Kind::Video, Container::Mp4);
        (video.done, video.total, video.state) = (5, Some(5), State::Paused);
        assert!(prepares_anew(&video, false, true));
        assert!(!prepares_anew(&video, false, false));
        video.done = 4;
        assert!(!prepares_anew(&video, false, true));
        let mut sound = job(Kind::Audio, Container::Mp3);
        (sound.done, sound.total, sound.state) = (5, Some(5), State::Paused);
        assert!(!prepares_anew(&sound, false, true));
        // Whatever is set now, its bar was already on the second way.
        assert!(prepares_anew(&sound, true, false));
        sound.state = State::Running;
        assert!(!prepares_anew(&sound, true, false));
    }

    #[test]
    fn a_file_that_is_not_prepared_says_so_and_why() {
        let mut video = job(Kind::Video, Container::Mp4);
        let file = |ending: &str, why| SavedFile {
            path: format!("C:/a.{ending}").into(),
            bytes: 1_900_000_000,
            without_subs: false,
            height: Some(2160),
            unprepared: Some(why),
        };
        video.state = State::Saved(file("webm", Unprepared::Skipped));
        let said = line(&video, &Around::default()).unwrap();
        let words = "Saved, but not prepared for editing  ·  2160p WebM  ·  1.9 GB";
        assert_eq!(said.text, words);
        let why = "Not prepared for editing: it was skipped";
        assert_eq!(said.whole.as_deref(), Some(why));
        let narrow = Around {
            narrow: true,
            ..Around::default()
        };
        let whole = line(&video, &narrow).unwrap().whole.unwrap();
        assert!(whole.ends_with("2160p WebM  ·  1.9 GB"));

        // A recording of which only the sound was wanted.
        let mut sound = job(Kind::Audio, Container::Wav);
        let full = Unprepared::Failed("the disk is full".into());
        sound.state = State::Saved(file("mkv", full));
        let said = line(&sound, &Around::default()).unwrap();
        assert!(said.text.starts_with("Saved, but not changed to WAV"));
        let why = "Not changed to WAV: the disk is full";
        assert_eq!(said.whole.as_deref(), Some(why));
    }
}
