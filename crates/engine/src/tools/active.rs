//! `active.json`: which version of each tool is used.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use super::{Tool, install};
use crate::store::{self, Recovered};

/// Bad versions that are remembered for each tool. A maker replaces one soon.
const REMEMBERED: usize = 8;
/// The year 2300. Only a damaged file says something later.
const LATEST: Duration = Duration::from_secs(10_413_792_000);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Active {
    ytdlp: Version,
    ffmpeg: Version,
    deno: Version,
    gallery: Version,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Version {
    /// The name of a folder, as is `good`.
    pub active: Option<String>,
    /// The one before it, which worked too.
    pub good: Option<String>,
    /// Versions that did not start on this computer.
    pub bad: Vec<String>,
    /// The last check that worked, in seconds since 1970.
    checked: u64,
}

impl Active {
    /// From the file or its backup. None: there is nothing to read. `Recovered::Unreadable`: the
    /// file may be newer than what is returned, and must not be written over.
    pub fn read(tools: &Path, held: Duration) -> (Option<Active>, Recovered) {
        store::read_within(&file(tools), held)
    }

    /// Puts a file that cannot be read out of the way.
    pub fn move_unreadable(tools: &Path) -> io::Result<()> {
        store::move_unreadable(&file(tools))
    }

    pub fn write(&self, tools: &Path, held: Duration) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self)?;
        store::write_within(&file(tools), &bytes, held)
    }

    pub fn of(&self, tool: Tool) -> &Version {
        match tool {
            Tool::YtDlp => &self.ytdlp,
            Tool::Ffmpeg => &self.ffmpeg,
            Tool::Deno => &self.deno,
            Tool::GalleryDl => &self.gallery,
        }
    }

    pub fn of_mut(&mut self, tool: Tool) -> &mut Version {
        match tool {
            Tool::YtDlp => &mut self.ytdlp,
            Tool::Ffmpeg => &mut self.ffmpeg,
            Tool::Deno => &mut self.deno,
            Tool::GalleryDl => &mut self.gallery,
        }
    }
}

impl Version {
    /// If the active version is not whole any more, the last good one takes its place, or else the
    /// newest that is. Each of them has started once. Returns whether there is one.
    pub fn mend(&mut self, tool: Tool, tools: &Path) -> bool {
        let folder = tools.join(tool.folder());
        let is_whole = |name: &String| install::is_whole(tool, &folder.join(name));
        if !self.active.as_ref().is_some_and(is_whole) {
            self.active = self
                .good
                .take()
                .into_iter()
                .chain(install::versions(&folder))
                .find(is_whole);
        }
        self.active.is_some()
    }

    pub fn checked(&self) -> Option<SystemTime> {
        // Windows cannot count to every number that a damaged file can hold.
        let since = Duration::from_secs(self.checked).min(LATEST);
        (self.checked > 0).then(|| SystemTime::UNIX_EPOCH + since)
    }

    pub fn set_checked(&mut self, now: SystemTime) {
        self.checked = now
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
    }

    pub fn add_bad(&mut self, version: &str) {
        if !self.bad.iter().any(|bad| bad == version) {
            self.bad.push(version.into());
        }
        let too_many = self.bad.len().saturating_sub(REMEMBERED);
        self.bad.drain(..too_many);
    }
}

fn file(tools: &Path) -> PathBuf {
    tools.join("active.json")
}
