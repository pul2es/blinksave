//! Makes a file for editing of a finished download. Whatever goes wrong here, the download itself
//! is saved.

use std::ffi::OsString;
use std::path::Path;
use std::time::{Duration, Instant};

use super::edit::{Found, Need, PACKETS, QUESTION};
use super::encoder::Encoder;
use super::work_dir::{self, Finished};
use super::{CHECKING, Exit, LOOK, News, Run, Target, keep};
use crate::process::{Line, Priority};
use crate::queue::{Step, Unprepared};
use crate::ytdlp::{Problem, classify};

/// Before the time that is left can be told.
const SETTLING: Duration = Duration::from_secs(3);

/// Why there is no prepared file.
pub(super) enum Halt {
    Stopped,
    Skipped,
    /// A short phrase for the user.
    Failed(&'static str),
}

const DISK_FULL: Halt = Halt::Failed("the disk is full");

impl Run<'_> {
    /// Notes in `finished` what came of it. False: it was told to stop, and the next run begins
    /// anew.
    pub(super) fn prepare(&self, dir: &Path, finished: &mut Finished, target: &Target) -> bool {
        if !finished.is_to_prepare() {
            return true;
        }
        // From an earlier try, whose file could not be put in its place.
        finished.unprepared = None;
        let made = self.make(dir, finished, target).and_then(|made| {
            if let Some((name, height)) = made {
                let before = finished.height;
                finished.prepared = Some(name);
                finished.height = height.or(before);
                if finished.write(dir).is_err() {
                    finished.prepared = None;
                    finished.height = before;
                    return Err(DISK_FULL);
                }
            }
            Ok(())
        });
        let Err(halt) = made else {
            return true;
        };
        // What is left goes with the folder. On a full disk the download needs its room.
        let _ = work_dir::drop_prepared(dir);
        match halt {
            Halt::Stopped => return false,
            Halt::Skipped => {
                finished.unprepared = Some(Unprepared::Skipped);
                // Without it only a file that cannot be placed now is prepared the next time.
                let _ = finished.write(dir);
            }
            Halt::Failed(why) => finished.unprepared = Some(Unprepared::Failed(why.into())),
        }
        true
    }

    /// Gives the name of the new file, which is whole, and the height of its picture. None: the
    /// download is good as it is.
    fn make(
        &self,
        dir: &Path,
        finished: &Finished,
        target: &Target,
    ) -> Result<Option<(String, Option<u32>)>, Halt> {
        const UNREADABLE: Halt = Halt::Failed("it could not be looked into");
        let _ = work_dir::drop_prepared(dir);
        let file = dir.join(&finished.file);
        let found = self.look_into(&file, dir)?.ok_or(UNREADABLE)?;
        let ending = file.extension().unwrap_or_default().to_string_lossy();
        let wav = finished.is_sound_for_wav();
        let Some(need) = found.need(&ending, wav) else {
            return Ok(None);
        };
        (self.tell)(News::Step(if finished.for_editing {
            Step::Preparing
        } else {
            Step::Converting
        }));

        let name = work_dir::prepared(need.ending);
        let new = dir.join(&name);
        let mut encoder = match &need.picture {
            Some(picture) => self.encoder(dir, picture)?,
            None => Encoder::X264,
        };
        loop {
            let args = found.args(&need, encoder, &file, &new);
            let failed = match self.change(&args, dir, &new, found.length()) {
                Ok(()) => match self.look_into(&new, dir)? {
                    Some(made) if is_good(&made, &found, &need, wav) => {
                        let other = work_dir::is_elsewhere(dir, &target.folder);
                        let bytes = work_dir::size(&new).unwrap_or(0);
                        if other && self.is_full(&target.folder, bytes) {
                            return Err(DISK_FULL);
                        }
                        return Ok(Some((name, made.height())));
                    }
                    _ => Halt::Failed("what was made of it was not whole"),
                },
                Err(Some(halt)) => return Err(halt),
                Err(None) => Halt::Failed("ffmpeg could not change it"),
            };
            match &need.picture {
                Some(picture) if encoder != Encoder::X264 => {
                    encoder = Encoder::X264;
                    self.remember(picture, encoder);
                }
                _ => return Err(failed),
            }
        }
    }

    /// Asks ffprobe about a file and all its packets. None: it cannot be read.
    fn look_into(&self, file: &Path, dir: &Path) -> Result<Option<Found>, Halt> {
        let (exit, answer, _) = self.ask(&QUESTION, file, dir, CHECKING);
        let Some(mut found) = Found::read(&answer).filter(|_| is_through(&exit)) else {
            return halted(exit).map(|()| None);
        };
        let limit = self.limits.finishing;
        let (exit, _) = self.ask_lines(&PACKETS, file, dir, limit, |line| found.take(line));
        let is_whole = is_through(&exit) && found.close();
        halted(exit)?;
        Ok(is_whole.then_some(found))
    }

    /// One run of ffmpeg to its good end. `Err(None)`: it has failed, perhaps by the encoder.
    fn change(
        &self,
        args: &[OsString],
        dir: &Path,
        new: &Path,
        length: f64,
    ) -> Result<(), Option<Halt>> {
        let mut errors = Vec::new();
        let started = Instant::now();
        let (mut last_sign, mut looked) = (started, started);
        let (mut done, mut bytes) = (0.0, 0);
        let exit = self.change_with(args, dir, |line| {
            match line {
                Some(Line::Out(text)) => {
                    let at = text.strip_prefix("out_time_us=");
                    let at = at.and_then(|at| at.trim().parse::<f64>().ok());
                    if let Some(at) = at.map(|at| at / 1e6).filter(|at| *at > done) {
                        done = at;
                        last_sign = Instant::now();
                        let share = (at / length).clamp(0.0, 1.0);
                        let since = started.elapsed();
                        let left = (since >= SETTLING && share > 0.0)
                            .then(|| since.mul_f64((1.0 - share) / share));
                        (self.tell)(News::Prepared { share, left });
                    }
                }
                Some(Line::Err(text)) => keep(&mut errors, text),
                None => {}
            }
            if looked.elapsed() >= LOOK.min(self.limits.finishing / 2) {
                looked = Instant::now();
                let now = work_dir::size(new).unwrap_or(0);
                if now != bytes {
                    bytes = now;
                    last_sign = Instant::now();
                }
                if self.is_full(dir, 0) {
                    return Some(Exit::DiskFull);
                }
            }
            (last_sign.elapsed() > self.limits.finishing).then_some(Exit::Silent)
        });
        match exit {
            Ok(Exit::Code(0)) => Ok(()),
            Ok(Exit::Stopped) => Err(Some(Halt::Stopped)),
            Ok(Exit::Skipped) => Err(Some(Halt::Skipped)),
            Ok(Exit::DiskFull) => Err(Some(DISK_FULL)),
            Ok(Exit::Code(_)) if classify(&errors) == Problem::DiskFull => Err(Some(DISK_FULL)),
            Ok(Exit::Silent | Exit::Code(_) | Exit::Live | Exit::Bad) | Err(_) => Err(None),
        }
    }

    /// Runs ffmpeg so that the computer stays usable, and ends it if the user skips it.
    pub(super) fn change_with(
        &self,
        args: &[OsString],
        dir: &Path,
        mut step: impl FnMut(Option<Line>) -> Option<Exit>,
    ) -> Result<Exit, Problem> {
        let ffmpeg = self.lease.ffmpeg_dir.join("ffmpeg.exe");
        self.watch_at(Priority::Low, &ffmpeg, args, dir, |line| {
            if self.stop.is_skipped() {
                return Some(Exit::Skipped);
            }
            step(line)
        })
    }
}

fn is_good(made: &Found, source: &Found, need: &Need, wav: bool) -> bool {
    made.need(need.ending, wav).is_none() && made.is_all_of(source)
}

fn is_through(exit: &Result<Exit, Problem>) -> bool {
    matches!(exit, Ok(Exit::Code(0)))
}

/// Whether the user has ended it.
fn halted(exit: Result<Exit, Problem>) -> Result<(), Halt> {
    match exit {
        Ok(Exit::Stopped) => Err(Halt::Stopped),
        Ok(Exit::Skipped) => Err(Halt::Skipped),
        _ => Ok(()),
    }
}
