//! What the user has set, and what the app remembers for itself.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{FOLDERID_Downloads, KF_FLAG_DEFAULT, SHGetKnownFolderPath};

use crate::store::{
    Recovered, Saving, Waits, held_by_another, move_unreadable, read_within, write_within,
};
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
    /// Files come in kinds and with names that programs for cutting video can open.
    pub prepare_for_editing: bool,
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
            prepare_for_editing: false,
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
        let (settings, recovered) = Settings::read(&file(dir), Waits::default().held);
        (settings.unwrap_or_default(), recovered)
    }

    fn read(path: &Path, held: Duration) -> (Option<Settings>, Recovered) {
        let (stored, recovered) = read_within::<Map<String, Value>>(path, held);
        let settings = stored.map(|stored| {
            let mut settings = Settings::default();
            settings.take(stored);
            settings.tidy();
            settings
        });
        (settings, recovered)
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
            Container::M4a
                | Container::Mp3
                | Container::Opus
                | Container::Wav
                | Container::Original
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

    fn changes_since(&self, before: &Settings) -> Map<String, Value> {
        let values = |settings: &Settings| match serde_json::to_value(settings) {
            Ok(Value::Object(values)) => values,
            _ => Map::new(),
        };
        let before = values(before);
        let mut changes = values(self);
        changes.retain(|name, value| before.get(name) != Some(value));
        changes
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

/// The settings together with their file.
///
/// A change holds even if it cannot be written. `problem` tells it, and `save_if_due` tries again.
pub struct SettingsFile {
    path: PathBuf,
    now: Settings,
    /// The settings as they were read, while another program holds the true file.
    held: Option<Settings>,
    reread: bool,
    saving: Saving,
}

impl SettingsFile {
    pub fn open(dir: &Path) -> (SettingsFile, Recovered) {
        SettingsFile::open_with(dir, Waits::default())
    }

    /// The start opens several files, and waits for all of them together no longer than for one.
    pub(crate) fn open_quickly(dir: &Path, held: Duration) -> (SettingsFile, Recovered) {
        let waits = Waits::default();
        let (mut file, found) = SettingsFile::open_with(dir, Waits { held, ..waits });
        file.saving.waits = waits;
        (file, found)
    }

    /// `save` for the end of the app, which has little time left. Does nothing if all is in the file.
    pub(crate) fn save_within(&mut self, held: Duration) {
        if self.saving.unsaved {
            self.saving.waits.held = held;
            self.save();
        }
    }

    pub fn open_with(dir: &Path, waits: Waits) -> (SettingsFile, Recovered) {
        let path = file(dir);
        let (settings, recovered) = Settings::read(&path, waits.held);
        let now = settings.unwrap_or_default();
        let is_held = recovered == Recovered::Unreadable;
        let file = SettingsFile {
            path,
            held: is_held.then(|| now.clone()),
            now,
            reread: false,
            saving: Saving::new(waits, is_held.then(held_by_another)),
        };
        (file, recovered)
    }

    pub fn get(&self) -> &Settings {
        &self.now
    }

    /// Brings the values into their range and writes them, unless a write failed just before.
    pub fn set(&mut self, settings: Settings) {
        self.now = settings;
        self.now.tidy();
        if self.saving.must_rest() {
            self.saving.unsaved = true;
        } else {
            self.save();
        }
    }

    /// Once true after a file that another program held at the start could be read: the window
    /// needs the settings again, or its next `Command::Set` takes them back.
    pub fn reread(&mut self) -> bool {
        std::mem::take(&mut self.reread)
    }

    /// To be called every few seconds: writes what could not be written before, and reads the file
    /// again if it was held at the start.
    pub fn save_if_due(&mut self) {
        if !self.saving.is_due() {
            return;
        }
        if self.saving.unsaved {
            self.save();
        } else if self.held.is_some() {
            let still_held = !self.read_again(Duration::ZERO);
            self.saving.note_reading(still_held.then(held_by_another));
        }
    }

    /// Writes now, even if a write failed just before.
    pub fn save(&mut self) {
        let written = self.write();
        self.saving.note(written);
    }

    /// Why the last write failed, or that the file is held.
    pub fn problem(&self) -> Option<&io::Error> {
        self.saving.problem.as_ref()
    }

    /// Gives false if another program still holds the file.
    fn read_again(&mut self, limit: Duration) -> bool {
        let Some(before) = &self.held else {
            return true;
        };
        let (stored, recovered) = Settings::read(&self.path, limit);
        if recovered == Recovered::Unreadable {
            return false;
        }
        if let Some(mut settings) = stored {
            settings.take(self.now.changes_since(before));
            self.now = settings;
            self.reread = true;
        }
        self.held = None;
        true
    }

    fn write(&mut self) -> io::Result<()> {
        if !self.read_again(self.saving.reading()) {
            move_unreadable(&self.path)?;
            // It may have been let go of just now, and then it was not moved.
            if !self.read_again(Duration::ZERO) {
                return Err(held_by_another());
            }
        }
        let bytes = serde_json::to_vec_pretty(&self.now)?;
        write_within(&self.path, &bytes, self.saving.patience())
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
