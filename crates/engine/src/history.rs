//! What was saved, one line of JSON for each file.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};

use crate::queue::SavedFile;
use crate::store::{while_held, write_atomic};
use crate::ytdlp::Choice;

const TRY_AGAIN: Duration = Duration::from_secs(5);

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

/// A change holds even if it cannot be written, such as on a full disk. `problem` tells it, and
/// `save_if_due` tries again.
pub struct History {
    path: PathBuf,
    /// The oldest first, so the ids rise.
    entries: Vec<HistoryEntry>,
    /// Whole lines this version cannot read, perhaps from a newer one. They are kept.
    unread: Vec<Vec<u8>>,
    next: u64,
    /// The file ends in the middle of a line.
    cut: bool,
    /// The file is there, but Windows did not hand it out, so it must not be replaced.
    unknown: bool,
    tried: Instant,
    problem: Option<io::Error>,
}

impl History {
    pub fn open(dir: &Path) -> History {
        let path = dir.join("history.jsonl");
        let (bytes, problem) = match while_held(Duration::from_secs(2), || fs::read(&path)) {
            Ok(bytes) => (bytes, None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (Vec::new(), None),
            Err(error) => (Vec::new(), Some(error)),
        };
        let mut entries = Vec::new();
        let mut unread = Vec::new();
        for line in bytes.split(|byte| *byte == b'\n') {
            if let Ok(entry) = serde_json::from_slice::<HistoryEntry>(line) {
                entries.push(entry);
            } else if serde_json::from_slice::<IgnoredAny>(line).is_ok() {
                unread.push(line.to_vec());
            }
            // Anything else is empty, or was cut by a power loss.
        }
        entries.sort_by_key(|entry| entry.when);
        let mut next = 1;
        for entry in &mut entries {
            entry.id = next;
            next += 1;
        }
        History {
            path,
            entries,
            unread,
            next,
            cut: bytes.last().is_some_and(|byte| *byte != b'\n'),
            unknown: problem.is_some(),
            tried: Instant::now(),
            problem,
        }
    }

    /// The oldest first.
    pub fn entries(&self) -> &[HistoryEntry] {
        &self.entries
    }

    /// Writes the entry down and gives it its id.
    pub fn add(&mut self, mut entry: HistoryEntry) -> u64 {
        let id = self.next;
        self.next += 1;
        entry.id = id;
        let written = self.append(&entry);
        self.entries.push(entry);
        if let Err(error) = written {
            // Half of the line may be there.
            self.cut = true;
            self.note(Err(error));
        }
        id
    }

    pub fn remove(&mut self, id: u64) -> Option<HistoryEntry> {
        let at = self.entries.iter().position(|entry| entry.id == id)?;
        let entry = self.entries.remove(at);
        self.save();
        Some(entry)
    }

    /// Takes back a `remove`.
    pub fn put_back(&mut self, entry: HistoryEntry) {
        let at = self.entries.partition_point(|other| other.id < entry.id);
        self.entries.insert(at, entry);
        self.save();
    }

    /// To be called every few seconds: writes what could not be written before.
    pub fn save_if_due(&mut self) {
        if self.problem.is_some() && !self.unknown && self.tried.elapsed() >= TRY_AGAIN {
            self.save();
        }
    }

    /// Why the file could not be read, or the last write failed.
    pub fn problem(&self) -> Option<&io::Error> {
        self.problem.as_ref()
    }

    fn append(&mut self, entry: &HistoryEntry) -> io::Result<()> {
        let mut line = Vec::new();
        if self.cut {
            line.push(b'\n');
        }
        serde_json::to_writer(&mut line, entry)?;
        line.push(b'\n');
        if let Some(folder) = self.path.parent() {
            fs::create_dir_all(folder)?;
        }
        let mut file = while_held(Duration::from_secs(2), || {
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
        })?;
        file.write_all(&line)?;
        file.sync_all()?;
        self.cut = false;
        Ok(())
    }

    fn save(&mut self) {
        let written = self.rewrite();
        self.cut &= written.is_err();
        self.note(written);
    }

    fn rewrite(&self) -> io::Result<()> {
        if self.unknown {
            return Err(io::Error::other(
                "the history could not be read at the start",
            ));
        }
        let mut bytes = Vec::new();
        for line in &self.unread {
            bytes.extend_from_slice(line);
            bytes.push(b'\n');
        }
        for entry in &self.entries {
            serde_json::to_writer(&mut bytes, entry)?;
            bytes.push(b'\n');
        }
        write_atomic(&self.path, &bytes)
    }

    fn note(&mut self, written: io::Result<()>) {
        self.problem = written.err();
        self.tried = Instant::now();
    }
}
