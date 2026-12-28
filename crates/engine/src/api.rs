//! What the window and the engine say to each other.

use std::sync::Arc;

use async_channel::{Receiver, Sender};

use crate::app_update::AppUpdateState;
use crate::history::HistoryEntry;
use crate::queue::{Job, JobId};
use crate::settings::Settings;
use crate::tools::ToolStatus;
use crate::ytdlp::Choice;

/// From the window to the engine.
#[derive(Clone, Debug)]
pub enum Command {
    /// Links as they were pasted.
    Add(Vec<String>),
    /// The link names a playlist too, but only its video was read.
    TakeWholePlaylist(JobId),
    Choose(JobId, Choice),
    /// Of this playlist, only these videos.
    Pick(JobId, Vec<JobId>),
    Start(JobId),
    Pause(JobId),
    /// Ends a live recording and saves what is there.
    StopAndKeep(JobId),
    Resume(JobId),
    /// Saves the download as it is, without preparing it for editing.
    SkipPreparing(JobId),
    Retry(JobId),
    /// Hides the job. Its files stay until `Forget`.
    Remove(JobId),
    UndoRemove(JobId),
    /// Drops a job that was removed or saved. The saved file stays.
    Forget(JobId),
    /// Drops all saved jobs without a group and all wholly saved playlists. The files stay.
    ClearSaved,
    /// To this place in the list.
    Move(JobId, usize),
    PauseAll,
    Set(Settings),
    CheckTools,
    RepairTools,
    CheckApp,
    TryNightly(JobId),
    History(HistoryCommand),
    /// Everything is stopped and written down when the answer comes.
    Shutdown(Sender<()>),
}

/// Each names an entry by `HistoryEntry::id`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoryCommand {
    Remove(u64),
    UndoRemove(u64),
    /// The saved file goes to the Recycle Bin.
    DeleteFile(u64),
    /// Download it again.
    Again(u64),
}

/// From the engine to the window.
#[derive(Clone, Debug, PartialEq)]
#[expect(
    clippy::large_enum_variant,
    reason = "a few of them a second, moved once"
)]
pub enum Update {
    /// The job is new or has changed.
    Job(Job),
    Order(Vec<JobId>),
    Gone(JobId),
    /// All of it, the oldest first.
    History(Vec<HistoryEntry>),
    Tools(Vec<ToolStatus>),
    /// A new version of Blinksave itself.
    App(AppUpdateState),
    Firefox(FirefoxStatus),
    Settings(Settings),
    /// The file of the settings was held by another program at the start and could be read now. The
    /// window takes all of it, or it would write its defaults over what the user has set.
    SettingsRead(Settings),
    /// The answer to `HistoryCommand::DeleteFile`, one for each. After `InBin` and `ForGood` the
    /// engine has taken the entry out of the history itself, and keeps it for `UndoRemove` with
    /// the same id, for a window that brings the file back. A `Remove` for it then does nothing.
    FileDeleted {
        /// As in `HistoryEntry::id`.
        id: u64,
        outcome: Deleted,
    },
    Note(Note),
}

/// What became of a saved file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Deleted {
    InBin,
    /// There is no Recycle Bin at its place, and the user has agreed.
    ForGood,
    /// A short reason, such as "another program is using it".
    Not(String),
}

/// Something to tell the user once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    UsedFirefox(JobId),
    /// The link is on the list already, as this job.
    AlreadyThere(JobId),
    NotALink,
    /// The queue file was damaged. An older one was used, or a part could not be read.
    QueueRecovered,
    /// The queue, the history or the settings could not be written for a while, such as on a full
    /// disk. It comes again only if all was well in between.
    NotWritten,
    /// So many downloads have ended, and nothing is left to do.
    AllDone(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FirefoxStatus {
    /// Not installed.
    Missing,
    NoProfile,
    Found(Vec<Profile>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    /// To show.
    pub name: String,
    /// The bare folder name, as in `Settings::firefox_profile`.
    pub folder: String,
    /// It holds cookies.
    pub store: bool,
}

/// The engine, or something that plays it.
pub trait Backend: Send {
    fn send(&self, command: Command);
    /// All updates from now on. One reader only: each update is given out once.
    fn updates(&self) -> Receiver<Update>;
}

/// For a window that is not the last to need the engine.
impl<B: Backend + Sync> Backend for Arc<B> {
    fn send(&self, command: Command) {
        self.as_ref().send(command);
    }

    fn updates(&self) -> Receiver<Update> {
        self.as_ref().updates()
    }
}
