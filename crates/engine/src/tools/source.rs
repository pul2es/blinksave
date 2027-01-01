//! Where the tools come from: the releases of their makers on GitHub and Codeberg.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use super::{Channel, Tool, Trouble};
use crate::net::{Net, NetError};

/// The addresses everything is fetched from. Tests give their own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sources {
    /// Without a slash at the end.
    pub github: String,
    /// The same. Has gallery-dl.
    pub codeberg: String,
    /// Tells titles.
    pub youtube: String,
    /// Has the pictures of YouTube.
    pub pictures: String,
}

impl Default for Sources {
    fn default() -> Sources {
        Sources {
            github: "https://github.com".into(),
            codeberg: "https://codeberg.org".into(),
            youtube: "https://www.youtube.com".into(),
            pictures: "https://i.ytimg.com".into(),
        }
    }
}

const OLDEST_DENO: [u32; 3] = [2, 3, 0];

/// The newest version on offer.
pub(super) struct Release {
    /// Also the name of its folder, so it holds only letters, digits, dots, dashes and underscores.
    pub version: String,
    /// The folder of the release's files.
    files: String,
    archive: &'static str,
    /// In lower case. None: not asked for yet.
    sha256: Option<String>,
}

impl Release {
    /// Costs one short request, and one more for ffmpeg.
    pub fn latest(
        net: &Net,
        sources: &Sources,
        tool: Tool,
        channel: Channel,
    ) -> Result<Release, Trouble> {
        let (repository, archive) = match (tool, channel) {
            (Tool::YtDlp, Channel::Stable) => ("yt-dlp/yt-dlp", "yt-dlp_win.zip"),
            (Tool::YtDlp, Channel::Nightly) => ("yt-dlp/yt-dlp-nightly-builds", "yt-dlp_win.zip"),
            (Tool::Ffmpeg, _) => (
                "yt-dlp/FFmpeg-Builds",
                "ffmpeg-master-latest-win64-gpl-shared.zip",
            ),
            (Tool::Deno, _) => ("denoland/deno", "deno-x86_64-pc-windows-msvc.zip"),
            // Not an archive but the program itself.
            (Tool::GalleryDl, _) => ("mikf/gallery-dl", "gallery-dl.exe"),
        };
        let server = match tool {
            Tool::GalleryDl => &sources.codeberg,
            Tool::YtDlp | Tool::Ffmpeg | Tool::Deno => &sources.github,
        };
        let releases = format!("{server}/{repository}/releases");
        // The redirect tells the tag without GitHub's API, which allows few questions an hour.
        let location = net.redirect(&format!("{releases}/latest"))?;
        let tag = location
            .split_once("/releases/tag/")
            .map(|(_, tag)| tag)
            .filter(|tag| is_plain(tag))
            .ok_or_else(|| Trouble::Later("the server did not name a release".into()))?;
        let mut release = Release {
            version: tag.into(),
            files: format!("{releases}/download/{tag}"),
            archive,
            sha256: None,
        };
        match tool {
            Tool::YtDlp => {}
            Tool::GalleryDl => release.version = tag.trim_start_matches('v').into(),
            Tool::Deno => {
                release.version = tag.trim_start_matches('v').into();
                if numbers(&release.version) < Some(OLDEST_DENO) {
                    let reason = format!("version {} is too old for yt-dlp", release.version);
                    return Err(Trouble::Later(reason));
                }
            }
            // It is built anew each day under the same tag, so only its content names it.
            Tool::Ffmpeg => release.version = release.checksum(net, tool)?[..12].into(),
        }
        Ok(release)
    }

    /// What the publisher says the archive's SHA-256 is. Without it nothing is installed.
    pub fn checksum(&mut self, net: &Net, tool: Tool) -> Result<String, Trouble> {
        if let Some(sum) = &self.sha256 {
            return Ok(sum.clone());
        }
        let file = match tool {
            Tool::YtDlp => "SHA2-256SUMS".into(),
            Tool::Ffmpeg => "checksums.sha256".into(),
            Tool::Deno => format!("{}.sha256sum", self.archive),
            Tool::GalleryDl => "SHA256SUMS".into(),
        };
        let text = match net.text(&format!("{}/{file}", self.files)) {
            Err(NetError::Status(404)) => None,
            text => Some(text?),
        };
        let sum = text.and_then(|text| match tool {
            Tool::Deno => only_sum(&text),
            Tool::YtDlp | Tool::Ffmpeg | Tool::GalleryDl => sum_of(&text, self.archive),
        });
        let sum = sum.ok_or_else(|| Trouble::Later("its checksum is missing".into()))?;
        self.sha256 = Some(sum.clone());
        Ok(sum)
    }

    pub fn size(&self, net: &Net) -> Option<u64> {
        net.size(&format!("{}/{}", self.files, self.archive))
    }

    pub fn fetch(
        &self,
        net: &Net,
        to: &Path,
        seen: impl FnMut(u64, Option<u64>),
        stop: &AtomicBool,
    ) -> Result<(), NetError> {
        net.file(&format!("{}/{}", self.files, self.archive), to, seen, stop)
    }
}

/// Fit to be the name of a folder. A dot at the start is kept for folders that are not versions.
fn is_plain(tag: &str) -> bool {
    (1..=64).contains(&tag.len())
        && !tag.starts_with('.')
        && !tag.ends_with('.')
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// "2.9.10" as numbers, so that 2.10 is more than 2.9.
fn numbers(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.split(['.', '-']).map(|part| part.parse().ok());
    Some([parts.next()??, parts.next()??, parts.next()??])
}

fn is_sum(text: &str) -> bool {
    text.len() == 64 && text.chars().all(|c| c.is_ascii_hexdigit())
}

/// From lines such as "<64 hex digits>  <file name>".
fn sum_of(text: &str, file: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (sum, name) = line.trim().split_once(char::is_whitespace)?;
        // `sha256sum` puts a star before the name of a file it has read as it is.
        let name = name.trim_start().trim_start_matches('*');
        (is_sum(sum) && name == file).then(|| sum.to_ascii_lowercase())
    })
}

/// Deno's file is a listing made by PowerShell. The only checksum in it is the one.
fn only_sum(text: &str) -> Option<String> {
    let mut sums = text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| is_sum(word));
    let sum = sums.next()?;
    sums.next().is_none().then(|| sum.to_ascii_lowercase())
}
