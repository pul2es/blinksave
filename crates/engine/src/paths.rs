//! Where Blinksave keeps its files.

use std::path::PathBuf;

/// The two folders of the app. Neither has to exist yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    /// Small things that belong to the user: settings, queue, history, themes.
    pub roaming: PathBuf,
    /// Big things that can be fetched again: tools, thumbnails, jobs, updates.
    pub local: PathBuf,
}

impl Paths {
    /// `BLINKSAVE_DATA` moves both folders, for trials.
    pub fn from_env() -> Paths {
        // Programs are started from here by their full path, so a relative folder is made whole.
        let folder = |name: &str| {
            let value = std::env::var_os(name).filter(|value| !value.is_empty())?;
            std::path::absolute(value).ok()
        };
        if let Some(data) = folder("BLINKSAVE_DATA") {
            return Paths {
                roaming: data.join("roaming"),
                local: data.join("local"),
            };
        }
        // Windows always sets both. Should they be missing, the temporary folder can be written to.
        let own = |name| {
            folder(name)
                .unwrap_or_else(std::env::temp_dir)
                .join("Blinksave")
        };
        Paths {
            roaming: own("APPDATA"),
            local: own("LOCALAPPDATA"),
        }
    }

    pub fn tools(&self) -> PathBuf {
        self.local.join("tools")
    }
}
