//! What the window and the engine say to each other.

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
    Note(Note),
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
