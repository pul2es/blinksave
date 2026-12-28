//! What the user has set, and what the app remembers for itself.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{FOLDERID_Downloads, KF_FLAG_DEFAULT, SHGetKnownFolderPath};

use crate::store::{Recovered, read_or_backup, write_atomic};
use crate::tools::Channel;
use crate::ytdlp::{Choice, Container, Kind};

pub const AT_ONCE: std::ops::RangeInclusive<u32> = 1..=5;
/// In percent.
pub const ZOOM: std::ops::RangeInclusive<u32> = 70..=200;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// Where files go.
    pub folder: PathBuf,
    /// The short side of the picture, as in `Choice::height`. None: the best.
    pub quality: Option<u32>,
    pub video_container: Container,
    pub audio_container: Container,
    pub kind: Kind,
    /// Downloads at the same time.
    pub at_once: u32,
    pub start_at_once: bool,
    pub firefox: FirefoxMode,
    /// The name of the profile folder, never a path. None: the profile used last.
    pub firefox_profile: Option<String>,
    /// None: the usual one of the app.
    pub theme: Option<String>,
    /// In percent.
    pub zoom: u32,
    pub app_updates: bool,
    pub tool_updates: bool,
    /// Which builds of yt-dlp are used.
    pub channel: Channel,
    /// What was chosen for the last link.
    pub last: Option<Choice>,
    /// The user has been told once that the Firefox sign-in was used.
    pub firefox_told: bool,
    /// This version of the app did not start, so it is not put in again.
    pub bad_app_version: Option<String>,
    /// Written and read by the window alone.
    pub window_place: Option<String>,
    pub tab: Tab,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FirefoxMode {
    #[default]
    WhenNeeded,
    Always,
    Never,
}

/// The tab that was open last.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tab {
    #[default]
    Downloads,
    History,
    Settings,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            folder: downloads_folder(),
            quality: None,
            video_container: Container::Mp4,
            audio_container: Container::M4a,
            kind: Kind::Video,
            at_once: 3,
            start_at_once: false,
            firefox: FirefoxMode::WhenNeeded,
            firefox_profile: None,
            theme: None,
            zoom: 100,
            app_updates: true,
            tool_updates: true,
            channel: Channel::Stable,
            last: None,
            firefox_told: false,
            bad_app_version: None,
            window_place: None,
            tab: Tab::Downloads,
        }
    }
}

impl Settings {
    /// A value that is missing, of the wrong type or out of range costs only itself.
    pub fn open(dir: &Path) -> (Settings, Recovered) {
        let (stored, recovered) = read_or_backup::<Map<String, Value>>(&file(dir));
        let mut settings = Settings::default();
        settings.take(stored.unwrap_or_default());
        settings.tidy();
        (settings, recovered)
    }

    /// To be called on each change.
    pub fn save(&self, dir: &Path) -> io::Result<()> {
        write_atomic(&file(dir), &serde_json::to_vec_pretty(self)?)
    }

    /// Brings values into their range.
    pub fn tidy(&mut self) {
        self.at_once = self.at_once.clamp(*AT_ONCE.start(), *AT_ONCE.end());
        self.zoom = self.zoom.clamp(*ZOOM.start(), *ZOOM.end());
        self.quality = self.quality.filter(|side| *side > 0);
        if !matches!(
            self.video_container,
            Container::Mp4 | Container::Mkv | Container::Webm
        ) {
            self.video_container = Container::Mp4;
        }
        if !matches!(
            self.audio_container,
            Container::M4a | Container::Mp3 | Container::Opus | Container::Original
        ) {
            self.audio_container = Container::M4a;
        }
        if !self.folder.is_absolute() {
            self.folder = downloads_folder();
        }
        // yt-dlp would take anything with a slash for a path.
        self.firefox_profile = self
            .firefox_profile
            .take()
            .filter(|name| !name.is_empty() && !name.contains(['/', '\\', ':']));
    }

    /// Tries the values one by one, each together with those that are good already.
    fn take(&mut self, stored: Map<String, Value>) {
        let Ok(Value::Object(mut good)) = serde_json::to_value(&*self) else {
            return;
        };
        for (name, value) in stored {
            let Some(place) = good.get_mut(&name) else {
                continue;
            };
            let before = std::mem::replace(place, value);
            match Settings::deserialize(&good) {
                Ok(settings) => *self = settings,
                Err(_) => {
                    good.insert(name, before);
                }
            }
        }
    }
}

fn file(dir: &Path) -> PathBuf {
    dir.join("settings.json")
}

/// The user may have moved it, so Windows is asked.
fn downloads_folder() -> PathBuf {
    // SAFETY: the text is read before it is freed, and it is freed once.
    let known = unsafe {
        SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None)
            .ok()
            .and_then(|text| {
                let folder = text.to_string().ok();
                CoTaskMemFree(Some(text.as_ptr().cast()));
                folder
            })
    };
    known.map(PathBuf::from).unwrap_or_else(|| {
        std::env::var_os("USERPROFILE").map_or_else(std::env::temp_dir, |home| {
            Path::new(&home).join("Downloads")
        })
    })
}
