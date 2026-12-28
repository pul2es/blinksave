//! `active.json`: which version of each tool is used.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use super::{Tool, install};
use crate::store;

/// Bad versions that are remembered for each tool. A maker replaces one soon.
const REMEMBERED: usize = 8;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Active {
    ytdlp: Version,
    ffmpeg: Version,
    deno: Version,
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
    /// Reads the file, its backup, or the folders themselves.
    pub fn load(tools: &Path) -> Active {
        let (active, _) = store::read_or_backup::<Active>(&file(tools));
        let mut active = active.unwrap_or_default();
        for tool in Tool::ALL {
            active.of_mut(tool).mend(tool, tools);
        }
        active
    }

    pub fn save(&self, tools: &Path) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self)?;
        store::write_atomic(&file(tools), &bytes)
    }

    pub fn of(&self, tool: Tool) -> &Version {
        match tool {
            Tool::YtDlp => &self.ytdlp,
            Tool::Ffmpeg => &self.ffmpeg,
            Tool::Deno => &self.deno,
        }
    }

    pub fn of_mut(&mut self, tool: Tool) -> &mut Version {
        match tool {
            Tool::YtDlp => &mut self.ytdlp,
            Tool::Ffmpeg => &mut self.ffmpeg,
            Tool::Deno => &mut self.deno,
        }
    }
}

impl Version {
    /// The folder of the active version, if the program is in it.
    pub fn folder(&self, tool: Tool, tools: &Path) -> Option<PathBuf> {
        let folder = tools.join(tool.folder()).join(self.active.as_ref()?);
        tool.is_whole(&folder).then_some(folder)
    }

    /// If the active version is gone, the last good one takes its place, or else the newest that
    /// is there. Every folder with the name of a version was whole and started once.
    pub fn mend(&mut self, tool: Tool, tools: &Path) {
        if self.folder(tool, tools).is_some() {
            return;
        }
        let folder = tools.join(tool.folder());
        self.active = self
            .good
            .take()
            .into_iter()
            .chain(install::versions(&folder))
            .find(|name| tool.is_whole(&folder.join(name)));
    }

    pub fn checked(&self) -> Option<SystemTime> {
        let since = Duration::from_secs(self.checked);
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
