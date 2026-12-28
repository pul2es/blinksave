//! Which encoder makes the picture. A graphics card is several times as fast as the processor, but
//! whether it can do it, only a trial tells.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::edit::Picture;
use super::prepare::Halt;
use super::{Exit, Run};

/// For all trials together. After it the processor does the work.
const TRIALS: Duration = Duration::from_secs(5);

/// All at about the same quality, which is hard to tell from the source by eye.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Encoder {
    /// NVIDIA.
    Nvenc,
    /// Intel.
    Qsv,
    /// AMD.
    Amf,
    /// The processor. It is always there and takes any size.
    X264,
}

type Known = BTreeMap<(PathBuf, (u32, u32)), Encoder>;
/// What the trials have shown, by the folder of ffmpeg and the size of the picture.
static KNOWN: Mutex<Known> = Mutex::new(BTreeMap::new());

impl Encoder {
    pub fn args(self) -> &'static [&'static str] {
        match self {
            // Its other modes save where there is much noise, and it is seen.
            Encoder::Nvenc => &[
                "-c:v",
                "h264_nvenc",
                "-preset",
                "p5",
                "-tune",
                "hq",
                "-rc",
                "constqp",
                "-qp",
                "17",
            ],
            Encoder::Qsv => &[
                "-c:v",
                "h264_qsv",
                "-preset",
                "medium",
                "-global_quality",
                "18",
            ],
            Encoder::Amf => &[
                "-c:v", "h264_amf", "-quality", "quality", "-rc", "cqp", "-qp_i", "17", "-qp_p",
                "19", "-qp_b", "21",
            ],
            Encoder::X264 => &["-c:v", "libx264", "-preset", "fast", "-crf", "17"],
        }
    }

    pub fn pixels(self) -> &'static str {
        match self {
            Encoder::Qsv => "nv12",
            Encoder::Nvenc | Encoder::Amf | Encoder::X264 => "yuv420p",
        }
    }
}

impl Run<'_> {
    /// The first one that makes a few frames of this size.
    pub(super) fn encoder(&self, dir: &Path, picture: &Picture) -> Result<Encoder, Halt> {
        let key = (self.lease.ffmpeg_dir.clone(), picture.size);
        if let Some(known) = known().get(&key) {
            return Ok(*known);
        }
        let started = Instant::now();
        for encoder in [Encoder::Nvenc, Encoder::Qsv, Encoder::Amf] {
            let ((width, height), rate) = (picture.size, &picture.rate);
            let source = format!("color=gray:s={width}x{height}:r={rate}");
            let mut args: Vec<OsString> = ["-nostdin", "-v", "error", "-f", "lavfi", "-i"]
                .map(Into::into)
                .into();
            args.push(source.into());
            args.extend(["-frames:v", "5", "-pix_fmt", encoder.pixels()].map(Into::into));
            args.extend(encoder.args().iter().map(Into::into));
            args.extend(["-profile:v", "high", "-f", "null", "-"].map(Into::into));
            let exit = self.change_with(&args, dir, |_| {
                (started.elapsed() > TRIALS).then_some(Exit::Silent)
            });
            match exit {
                Ok(Exit::Code(0)) => {
                    self.remember(picture, encoder);
                    return Ok(encoder);
                }
                Ok(Exit::Stopped) => return Err(Halt::Stopped),
                Ok(Exit::Skipped) => return Err(Halt::Skipped),
                _ => {}
            }
        }
        // Not remembered: the card may only be busy now, and a trial is short.
        Ok(Encoder::X264)
    }

    pub(super) fn remember(&self, picture: &Picture, encoder: Encoder) {
        known().insert((self.lease.ffmpeg_dir.clone(), picture.size), encoder);
    }
}

/// Whether a line of ffmpeg's errors is about the encoder of a graphics card. That one could not be
/// opened before the end is said after any other error too.
pub(super) fn is_by_card(line: &str) -> bool {
    [
        "[h264_nvenc @",
        "[h264_qsv @",
        "[h264_amf @",
        "Error while opening encoder",
        " frame to the encoder",
        "Error encoding a frame",
    ]
    .iter()
    .any(|sign| line.contains(sign))
}

fn known() -> std::sync::MutexGuard<'static, Known> {
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner)
}
