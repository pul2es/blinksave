//! What was saved, one line of JSON for each file.

use std::path::PathBuf;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::queue::SavedFile;
use crate::ytdlp::Choice;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// Given by the history. It holds only until the app closes, so it is not written down.
    #[serde(skip)]
    pub id: u64,
    pub page: String,
    /// Which video of the page, as in `Entry::item`.
    #[serde(default)]
    pub item: Option<u32>,
    pub title: String,
    #[serde(default)]
    pub site: String,
    #[serde(default)]
    pub choice: Choice,
    pub file: SavedFile,
    pub when: SystemTime,
    #[serde(default)]
    pub thumbnail: Option<PathBuf>,
}
