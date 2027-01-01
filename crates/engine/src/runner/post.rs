//! Posts with pictures: asking what is in one, and fetching one of its files.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::check::Promise;
use super::pace::Pace;
use super::work_dir::{self, Finished};
use super::{Checked, End, Exit, HELD, NOT_MEDIA, News, PROGRESS, Run, Target, keep, problem};
use crate::net::{Net, NetError};
use crate::place::picture_ending;
use crate::post::{self, Answer};
use crate::store::while_held;
use crate::ytdlp::{Barrier, Choice, Media, Problem, SignIn};

/// The download, until it is known what it is.
const RAW: &str = "post.file";
/// Enough to tell one kind of picture from the other.
const HEAD: u64 = 16;

pub(crate) struct FileSpec {
    /// The address of the post.
    pub page: String,
    /// As in `Entry::item`.
    pub item: Option<u32>,
    /// Where the file lies. None: the post has to be read for it.
    pub address: Option<String>,
    pub sign_in: SignIn,
    pub choice: Choice,
    pub work_dir: PathBuf,
}

/// What came of a question to gallery-dl.
pub(super) enum Asked {
    Post(Box<Media>),
    NoPictures,
    Failed(Problem),
    Ended(End),
}

impl Run<'_> {
    pub(super) fn ask_post(
        &self,
        url: &str,
        sign_in: &SignIn,
        dir: &Path,
    ) -> Result<Asked, Problem> {
        let Some(gallery) = &self.lease.gallery else {
            let why = "gallery-dl, the tool for pictures, is missing";
            return Ok(Asked::Failed(Problem::Other(why.into())));
        };
        let mut answer = String::new();
        let mut errors = Vec::new();
        let started = Instant::now();
        let exit = self.watch(gallery, &post::args(url, sign_in), dir, |line| {
            match line {
                Some(crate::process::Line::Out(text)) => {
                    answer.push_str(&text);
                    answer.push('\n');
                }
                Some(crate::process::Line::Err(text)) => keep(&mut errors, text),
                None => {}
            }
            (started.elapsed() > self.limits.reading).then_some(Exit::Silent)
        })?;
        Ok(match exit {
            Exit::Code(_) => match post::read(url, answer, &errors) {
                Answer::Post(media) => Asked::Post(media),
                Answer::NoPictures => Asked::NoPictures,
                Answer::Failed(Problem::Network) => Asked::Ended(End::Unreachable(Barrier::Line)),
                Answer::Failed(problem) => Asked::Failed(problem),
            },
            Exit::Stopped => Asked::Ended(End::Stopped),
            Exit::DiskFull => Asked::Failed(Problem::DiskFull),
            _ => Asked::Failed(Problem::Stuck),
        })
    }

    /// Fetches one file of a post and puts it in its place.
    pub(super) fn take_file(
        &self,
        spec: FileSpec,
        net: &Net,
        target: &Target,
    ) -> Result<End, Problem> {
        let dir = &spec.work_dir;
        if let Some(file) = Finished::placed(dir, &spec.choice) {
            return Ok(End::Saved(file));
        }
        if let Some(finished) = Finished::read(dir, &spec.choice) {
            return self.save(dir, finished, &[], target);
        }
        work_dir::prepare(dir, false).map_err(problem)?;
        fs::create_dir_all(&target.folder).map_err(|_| Problem::NoAccess)?;
        let job = dir.file_name().unwrap_or_default().to_string_lossy();
        work_dir::try_folder(&target.folder, &job).map_err(problem)?;
        if self.is_full(dir, 0) || self.is_full(&target.folder, 0) {
            return Err(Problem::DiskFull);
        }

        let raw = dir.join(RAW);
        let mut known = spec.address.clone();
        loop {
            let is_old = known.is_some();
            let address = match known.take() {
                Some(address) => address,
                None => match self.ask_post(&spec.page, &spec.sign_in, dir)? {
                    Asked::Post(media) => {
                        let address = media.address_of(spec.item).map(str::to_owned);
                        (self.tell)(News::Post(media));
                        address.ok_or(Problem::Gone)?
                    }
                    Asked::NoPictures => return Err(Problem::Gone),
                    Asked::Failed(problem) => return Err(problem),
                    Asked::Ended(end) => return Ok(end),
                },
            };
            (self.tell)(News::Formats {
                title: String::new(),
                format_id: "file".into(),
                is_new: false,
            });
            match self.fetch_file(net, &address, &raw) {
                Ok(()) => break,
                // Addresses hold for some hours or days. Then the post tells new ones.
                Err(NetError::Status(401 | 403 | 404 | 410)) if is_old => {
                    let _ = fs::remove_file(raw.with_extension("file.partial"));
                }
                Err(error) => return ended(error),
            }
        }

        let (name, height) = match self.name_file(dir, &raw)? {
            Named::Picture(name) => (name, None),
            Named::Clip(name) => {
                let promise = Promise {
                    bytes: None,
                    seconds: None,
                    // A moving picture without sound is whole too.
                    whole: false,
                    converted: false,
                    in_pieces: false,
                    broken: false,
                    own_gaps: false,
                };
                match self.check(dir, &name, &promise, false, target.refused)? {
                    Checked::Good(height) => (name, height),
                    Checked::Stopped => return Ok(End::Stopped),
                    Checked::Bad(reason, seen) => {
                        let _ = fs::remove_file(dir.join(&name));
                        return Ok(End::Refused(Problem::Other(reason.into()), seen));
                    }
                }
            }
            Named::Stopped => return Ok(End::Stopped),
        };
        let finished = Finished {
            file: name,
            title: target.title.clone(),
            id: target.id.clone(),
            choice: spec.choice.clone(),
            placing: None,
            height,
            for_editing: target.for_editing,
            prepared: None,
            prepared_height: None,
            unprepared: None,
        };
        finished.write(dir).map_err(problem)?;
        self.save(dir, finished, &[], target)
    }

    fn fetch_file(&self, net: &Net, address: &str, to: &Path) -> Result<(), NetError> {
        let started = Instant::now();
        let mut pace = Pace::default();
        let mut first = None;
        let mut told: Option<Instant> = None;
        let seen = |done: u64, total: Option<u64>| {
            let begun = *first.get_or_insert(done);
            let is_whole = total == Some(done);
            if !is_whole && told.is_some_and(|told| told.elapsed() < PROGRESS) {
                return;
            }
            let now = Instant::now();
            told = Some(now);
            let passed = now.duration_since(started).max(Duration::from_millis(1));
            let speed = done.saturating_sub(begun) as f64 / passed.as_secs_f64();
            (self.tell)(News::Progress {
                done,
                total,
                speed: pace.take(RAW, Some(speed), now),
            });
        };
        net.file(address, to, seen, &self.stop.wanted)
    }

    /// Gives the download an ending that fits what is in it. The site's word for it is not enough.
    fn name_file(&self, dir: &Path, raw: &Path) -> Result<Named, Problem> {
        let mut head = Vec::new();
        let file = while_held(HELD, || File::open(raw)).map_err(problem)?;
        file.take(HEAD).read_to_end(&mut head).map_err(problem)?;
        if let Some(ending) = picture_ending(&head) {
            let name = format!("media.1.{ending}");
            while_held(HELD, || fs::rename(raw, dir.join(&name))).map_err(problem)?;
            return Ok(Named::Picture(name));
        }
        let clip = "media.1.bin";
        while_held(HELD, || fs::rename(raw, dir.join(clip))).map_err(problem)?;
        match self.name_by_content(dir, clip)? {
            Some(name) => Ok(Named::Clip(name)),
            None if self.stop.is_wanted() => Ok(Named::Stopped),
            None => {
                let _ = fs::remove_file(dir.join(clip));
                Err(Problem::Other(NOT_MEDIA.into()))
            }
        }
    }
}

enum Named {
    Picture(String),
    Clip(String),
    Stopped,
}

fn ended(error: NetError) -> Result<End, Problem> {
    let barrier = match error {
        NetError::Stopped => return Ok(End::Stopped),
        NetError::File(error) => return Err(problem(error)),
        NetError::Status(404 | 410) => return Err(Problem::Gone),
        NetError::Status(429) => return Err(Problem::RateLimited),
        NetError::Status(code) if code >= 500 => Barrier::Server,
        NetError::Status(_) => return Err(Problem::SiteChanged),
        NetError::Insecure { .. } => Barrier::Certificate,
        NetError::NoConnection { .. } | NetError::Proxy { .. } => Barrier::Line,
        error @ (NetError::Unexpected(_) | NetError::TooLarge) => {
            return Err(Problem::Other(error.to_string()));
        }
    };
    Ok(End::Unreachable(barrier))
}

/// What is told of a link that looks like a post but gave no pictures, after yt-dlp has tried it.
pub(super) fn clearer(gallery: Problem, video: Problem) -> Problem {
    match video {
        Problem::Unsupported
        | Problem::NoVideo
        | Problem::SiteChanged
        | Problem::Gone
        | Problem::Other(_) => gallery,
        video => video,
    }
}
