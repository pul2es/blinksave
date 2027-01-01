//! What was saved, one line of JSON for each file.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};

use crate::queue::{JobId, SavedFile};
use crate::store::{
    Saving, Waits, beside, dated, held_by_another, make_writable, while_held, write_within,
};
use crate::ytdlp::Choice;

/// While the file is held, ids start here, so that the older entries fit in below them.
const ABOVE_ALL: u64 = 1 << 32;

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
    /// All files of a post with pictures, if it has several. Then `file` has the path of the first
    /// and the bytes of all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<SavedFile>,
    /// The job of that post, by which its next file finds this entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post: Option<JobId>,
}

impl HistoryEntry {
    /// Everything that was saved for it.
    pub fn paths(&self) -> Vec<&Path> {
        if self.files.is_empty() {
            vec![&self.file.path]
        } else {
            self.files.iter().map(|file| file.path.as_path()).collect()
        }
    }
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
    /// Another program held the file at the start. It must be read before it is replaced.
    held: bool,
    reread: bool,
    saving: Saving,
}

impl History {
    pub fn open(dir: &Path) -> History {
        History::open_with(dir, Waits::default())
    }

    /// The start opens several files, and waits for all of them together no longer than for one.
    pub(crate) fn open_quickly(dir: &Path, held: Duration) -> History {
        let waits = Waits::default();
        let mut file = History::open_with(dir, Waits { held, ..waits });
        file.saving.waits = waits;
        file
    }

    /// `save` for the end of the app, which has little time left. Does nothing if all is in the file.
    pub(crate) fn save_within(&mut self, held: Duration) {
        if self.saving.unsaved {
            self.saving.waits.held = held;
            self.save();
        }
    }

    pub fn open_with(dir: &Path, waits: Waits) -> History {
        let mut history = History {
            path: dir.join("history.jsonl"),
            entries: Vec::new(),
            unread: Vec::new(),
            next: 1,
            cut: false,
            held: true,
            reread: false,
            saving: Saving::new(waits, None),
        };
        let read = history.read(waits.held);
        if read.is_err() {
            history.next = ABOVE_ALL;
        }
        history.saving.note_reading(read.err());
        history
    }

    /// Reads the file and puts its entries before those that are here.
    fn read(&mut self, limit: Duration) -> io::Result<()> {
        let bytes = match while_held(limit, || fs::read(&self.path)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(_) => return Err(held_by_another()),
            Ok(bytes) => bytes,
        };
        let mut entries = Vec::new();
        for line in bytes.split(|byte| *byte == b'\n') {
            if let Ok(entry) = serde_json::from_slice::<HistoryEntry>(line) {
                entries.push(entry);
            } else if serde_json::from_slice::<IgnoredAny>(line).is_ok() {
                self.unread.push(line.to_vec());
            }
            // Anything else is empty, or was cut by a power loss.
        }
        entries.sort_by_key(|entry| entry.when);
        for (id, entry) in (1..).zip(&mut entries) {
            entry.id = id;
        }
        self.next = self.next.max(entries.len() as u64 + 1);
        entries.append(&mut self.entries);
        self.entries = entries;
        self.cut = bytes.last().is_some_and(|byte| *byte != b'\n');
        self.held = false;
        Ok(())
    }

    /// Whether the file was emptied or deleted by something else than this app. That can be told only
    /// if there is an earlier copy. It gets a dated name, so that it stays and is told once.
    pub(crate) fn was_emptied(&self) -> bool {
        let size = |path: &Path| fs::metadata(path).ok().map(|about| about.len());
        let copy = beside(&self.path, ".bak");
        let is_lost = !self.held
            && size(&self.path).unwrap_or(0) == 0
            && size(&copy).is_some_and(|size| size > 1);
        is_lost && fs::rename(&copy, dated(&self.path)).is_ok()
    }

    /// Once true after a file that another program held at the start could be read: the window
    /// needs all entries again. The ids it knows stay right.
    pub fn reread(&mut self) -> bool {
        std::mem::take(&mut self.reread)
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
        if self.held || self.saving.unsaved {
            self.entries.push(entry);
            self.changed();
            return id;
        }
        let written = self.append(&entry);
        self.entries.push(entry);
        // Half of the line may be there.
        self.cut = written.is_err();
        self.saving.note(written);
        id
    }

    /// Adds one more file to the entry of this post. False: there is none.
    pub fn grow(&mut self, post: JobId, file: &SavedFile) -> bool {
        let is_its = |entry: &&mut HistoryEntry| entry.post == Some(post);
        let Some(entry) = self.entries.iter_mut().rev().find(is_its) else {
            return false;
        };
        if !entry.files.iter().any(|old| old.path == file.path) {
            entry.file.bytes = entry.file.bytes.saturating_add(file.bytes);
            entry.files.push(file.clone());
            // They end in any order. Their names have their numbers, "title 2 [id]".
            entry.files.sort_by_key(|file| {
                let name = file.path.file_stem().unwrap_or_default().to_os_string();
                (name.len(), name)
            });
            entry.file.path.clone_from(&entry.files[0].path);
            self.changed();
        }
        true
    }

    pub fn remove(&mut self, id: u64) -> Option<HistoryEntry> {
        let at = self.entries.iter().position(|entry| entry.id == id)?;
        let entry = self.entries.remove(at);
        self.changed();
        Some(entry)
    }

    /// Takes back a `remove`.
    pub fn put_back(&mut self, entry: HistoryEntry) {
        let at = self.entries.partition_point(|other| other.id < entry.id);
        self.entries.insert(at, entry);
        self.changed();
    }

    /// To be called every few seconds: writes what could not be written before, and reads the file
    /// again if it was held at the start.
    pub fn save_if_due(&mut self) {
        if !self.saving.is_due() {
            return;
        }
        if self.saving.unsaved {
            self.save();
        } else if self.held {
            let read = self.read_again(Duration::ZERO);
            self.saving.note_reading(read.err());
        }
    }

    /// Writes all of it now, even if a write failed just before. Needed at the end of the app only
    /// if there is a `problem`.
    pub fn save(&mut self) {
        let written = self.rewrite();
        self.cut &= written.is_err();
        self.saving.note(written);
    }

    /// Why the last write failed, or that the file is held.
    pub fn problem(&self) -> Option<&io::Error> {
        self.saving.problem.as_ref()
    }

    fn changed(&mut self) {
        if self.saving.must_rest() {
            self.saving.unsaved = true;
        } else {
            self.save();
        }
    }

    fn read_again(&mut self, limit: Duration) -> io::Result<()> {
        if self.held {
            self.read(limit)?;
            self.reread = true;
        }
        Ok(())
    }

    fn append(&self, entry: &HistoryEntry) -> io::Result<()> {
        let mut line = Vec::new();
        if self.cut {
            line.push(b'\n');
        }
        serde_json::to_writer(&mut line, entry)?;
        line.push(b'\n');
        if let Some(folder) = self.path.parent() {
            fs::create_dir_all(folder)?;
        }
        make_writable(&self.path);
        let mut file = while_held(self.saving.patience(), || {
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
        })?;
        file.write_all(&line)?;
        file.sync_all()
    }

    fn rewrite(&mut self) -> io::Result<()> {
        self.read_again(self.saving.reading())?;
        let held = self.saving.patience();
        let mut bytes = Vec::new();
        for line in &self.unread {
            bytes.extend_from_slice(line);
            bytes.push(b'\n');
        }
        for entry in &self.entries {
            serde_json::to_writer(&mut bytes, entry)?;
            bytes.push(b'\n');
        }
        if bytes.is_empty() {
            // An empty file is one that something else has emptied, see `was_emptied`.
            bytes.push(b'\n');
        }
        write_within(&self.path, &bytes, held)
    }
}
