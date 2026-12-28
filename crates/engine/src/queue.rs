//! The jobs on the list.

use std::path::PathBuf;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::ytdlp::{Choice, Media, Problem, SignIn};

/// Never given to another job, also after a restart: the job's work folder has this name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct JobId(pub u64);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum State {
    /// The link is being looked up.
    Reading,
    /// It is known what the link holds; the user chooses.
    Ready,
    /// For its turn, or for the tools.
    Waiting,
    Starting,
    Running,
    Pausing,
    Paused,
    /// Recording what is on air.
    Live,
    Finishing(Step),
    /// No connection.
    Offline {
        again_at: SystemTime,
    },
    Saved(SavedFile),
    Failed(Problem),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    Joining,
    Converting,
    Subtitles,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedFile {
    pub path: PathBuf,
    pub bytes: u64,
    /// Chosen subtitles are missing, because the site refused them.
    #[serde(default)]
    pub without_subs: bool,
}

/// One link: a video, or the header of a playlist, whose videos are jobs with its id as `group`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub id: JobId,
    pub url: String,
    /// Which video of the page, as in `Entry::item`.
    #[serde(default)]
    pub item: Option<u32>,
    /// None until the link is read.
    #[serde(default)]
    pub media: Option<Media>,
    #[serde(default)]
    pub choice: Choice,
    #[serde(default)]
    pub sign_in: SignIn,
    #[serde(default)]
    pub group: Option<JobId>,
    pub state: State,
    /// The format the first run began with, so that its part files are used again.
    #[serde(default)]
    pub format_id: Option<String>,
    /// In bytes, like `total`.
    #[serde(default)]
    pub done: u64,
    #[serde(default)]
    pub total: Option<u64>,
    /// Bytes a second. It means nothing after a restart.
    #[serde(skip)]
    pub speed: Option<f64>,
    /// Where the file goes in the end.
    pub folder: PathBuf,
    /// A local file the engine has fetched.
    #[serde(default)]
    pub thumb: Option<PathBuf>,
}

impl Job {
    /// A link that has not been read yet.
    pub fn new(id: JobId, url: String, choice: Choice, folder: PathBuf) -> Job {
        Job {
            id,
            url,
            item: None,
            media: None,
            choice,
            sign_in: SignIn::None,
            group: None,
            state: State::Reading,
            format_id: None,
            done: 0,
            total: None,
            speed: None,
            folder,
            thumb: None,
        }
    }

    pub fn is_live(&self) -> bool {
        self.media.as_ref().is_some_and(|media| media.live)
    }
}
