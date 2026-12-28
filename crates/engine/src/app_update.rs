//! The app's own updates: they are found on GitHub, checked against the signed manifest, kept
//! ready and put in the place of the running program.
//!
//! `updates\staged.json` names the update that is ready. It holds the manifest with its signature,
//! so that everything can be checked again before the program is replaced.

mod manifest;
mod swap;
mod watch;
mod way_back;

use std::error::Error;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek};
use std::os::windows::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

use crate::net::{Net, NetError, file_reason};
use crate::paths::Paths;
use crate::settings::Settings;
use crate::store::{while_held, write_atomic};
use swap::Prepared;
use watch::Watch;
use way_back::Home;

pub use manifest::{Manifest, verify};
pub use swap::{Started, how_started};
pub use way_back::{Next, settle};

const RELEASES: &str = "https://github.com/pul2es/blinksave/releases";
const KEY: &str = include_str!("../keys/update.pub");
const STAGED: &str = "staged.json";

/// An update that is on this computer and checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppUpdate {
    pub version: String,
    pub notes: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppUpdateState {
    Same,
    /// There is a newer version, this one. It did not start here before, so only the user can
    /// bring it back.
    DidNotStart(String),
    Downloading {
        done: u64,
        total: u64,
    },
    Ready(AppUpdate),
    /// A whole sentence for the user.
    Failed(String),
}

#[derive(Debug)]
pub enum UpdateError {
    /// The public key cannot be read.
    Key,
    Signature,
    Manifest(&'static str),
    /// The same version as the present one, or an older one.
    NotNewer,
    /// The size or the checksum is wrong.
    Mismatch,
    Archive,
    NothingReady,
    /// This program is the spare copy of the version before.
    NotInPlace,
    /// The update is being put in already, here or by another copy of the app.
    Busy,
    /// The new version did not start, and the present one was put back.
    DidNotStart,
    Net(NetError),
    File(io::Error),
}

/// The reason only, to be put behind "Couldn't update Blinksave: ".
impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UpdateError::Key => f.write_str("this copy has no key to check updates with"),
            UpdateError::Signature => f.write_str("the update is not signed by its maker"),
            UpdateError::Manifest(what) => f.write_str(what),
            UpdateError::NotNewer => f.write_str("there is no newer version"),
            UpdateError::Mismatch => f.write_str("the download does not match its checksum"),
            UpdateError::Archive => f.write_str("its archive cannot be read"),
            UpdateError::NothingReady => f.write_str("no update is ready"),
            UpdateError::NotInPlace => f.write_str(
                "the last update is not undone yet, so close Blinksave and open it again",
            ),
            UpdateError::Busy => f.write_str("it is being updated already"),
            UpdateError::DidNotStart => f.write_str("the new version did not start"),
            UpdateError::Net(error) => error.fmt(f),
            UpdateError::File(error) => f.write_str(&file_reason(error)),
        }
    }
}

impl Error for UpdateError {}

impl From<NetError> for UpdateError {
    fn from(error: NetError) -> UpdateError {
        UpdateError::Net(error)
    }
}

impl From<io::Error> for UpdateError {
    fn from(error: io::Error) -> UpdateError {
        UpdateError::File(error)
    }
}

/// What tests set differently.
#[derive(Clone, Debug)]
pub struct Setup {
    /// The address of the releases, without a slash at the end.
    pub releases: String,
    /// The content of a minisign public key file.
    pub key: String,
    /// The version that is running.
    pub present: String,
    /// How long a new version may take to its first frame, as long as it runs.
    pub start: Duration,
    /// How long another program, such as an antivirus, may hold a file.
    pub held: Duration,
}

impl Default for Setup {
    fn default() -> Setup {
        #[cfg_attr(not(debug_assertions), expect(unused_mut, reason = "for trials only"))]
        let mut setup = Setup {
            releases: RELEASES.into(),
            key: KEY.into(),
            present: env!("CARGO_PKG_VERSION").into(),
            // An antivirus looks through the new program at its first start.
            start: Duration::from_secs(90),
            held: Duration::from_secs(15),
        };
        // Never in a released program: whoever sets the environment could bring in another key.
        #[cfg(debug_assertions)]
        {
            if let Ok(releases) = std::env::var("BLINKSAVE_UPDATE_URL") {
                setup.releases = releases.trim_end_matches('/').into();
            }
            if let Some(key) = std::env::var_os("BLINKSAVE_UPDATE_KEY") {
                setup.key = fs::read_to_string(key).unwrap_or_default();
            }
        }
        setup
    }
}

pub struct AppUpdater {
    net: Arc<Net>,
    setup: Setup,
    home: Home,
    /// A version that did not start before. It comes again only if the user asks.
    bad: Option<String>,
    /// Held during a check, so that there is one at a time.
    checking: Mutex<()>,
    prepared: Mutex<Option<Prepared>>,
    watch: Watch,
    stop: AtomicBool,
}

#[derive(Serialize, Deserialize)]
struct Staged {
    manifest: String,
    signature: String,
}

impl AppUpdater {
    pub fn open(paths: &Paths, net: Arc<Net>) -> AppUpdater {
        AppUpdater::with(paths, net, Setup::default())
    }

    pub fn with(paths: &Paths, net: Arc<Net>, setup: Setup) -> AppUpdater {
        AppUpdater {
            net,
            setup,
            home: Home::of(paths),
            bad: Settings::open(&paths.roaming).0.bad_app_version,
            checking: Mutex::default(),
            prepared: Mutex::default(),
            watch: Watch::default(),
            stop: AtomicBool::new(false),
        }
    }

    /// Looks for a newer version and downloads it, unless it did not start before. It blocks, also
    /// while another check runs.
    pub fn check(&self) -> Result<Option<AppUpdate>, UpdateError> {
        self.check_and_tell(false, |_, _| {})
            .map(|state| match state {
                AppUpdateState::Ready(update) => Some(update),
                _ => None,
            })
    }

    /// `asked`: the user wants it, also a version that did not start before. `seen` gets the
    /// bytes so far and all of them.
    fn check_and_tell(
        &self,
        asked: bool,
        mut seen: impl FnMut(u64, u64),
    ) -> Result<AppUpdateState, UpdateError> {
        let ready_or = |other| self.ready().map_or(other, AppUpdateState::Ready);
        let _one = lock(&self.checking);
        let latest = format!("{}/latest/download/latest.json", self.setup.releases);
        let manifest = match self.net.text(&latest) {
            // Nothing has been released yet.
            Err(NetError::Status(404)) => return Ok(ready_or(AppUpdateState::Same)),
            text => text?,
        };
        let signature = self.net.text(&format!("{latest}.minisig"))?;
        let found = match self.verify(&manifest, &signature) {
            Err(UpdateError::NotNewer) => {
                // An update that waits here was withdrawn, or it is the present version by now.
                self.home.forget(None);
                return Ok(AppUpdateState::Same);
            }
            found => found?,
        };
        if !asked && self.bad.as_ref() == Some(&found.version) {
            return Ok(ready_or(AppUpdateState::DidNotStart(found.version)));
        }

        let zip = self.zip(&found);
        if self.open_checked(&found).is_err() {
            let _ = fs::remove_file(&zip);
            // By the version and not "latest", which can be another one a moment later.
            let url = format!(
                "{}/download/v{}/{}",
                self.setup.releases, found.version, found.asset
            );
            let seen = |done, _| seen(done, found.size);
            if let Err(error) = self.net.file(&url, &zip, seen, &self.stop) {
                if let NetError::File(_) = error {
                    // On a full disk the user needs the room more than this does.
                    let _ = fs::remove_file(zip.with_extension("zip.partial"));
                }
                return Err(error.into());
            }
            if let Err(error) = self.open_checked(&found) {
                let _ = fs::remove_file(&zip);
                return Err(error);
            }
        }
        let staged = Staged {
            manifest,
            signature,
        };
        let staged = serde_json::to_vec(&staged).map_err(io::Error::from)?;
        write_atomic(&self.home.updates.join(STAGED), &staged)?;
        self.home.forget(Some(&found));
        Ok(AppUpdateState::Ready(found.into()))
    }

    /// The update that waits to be put in. Its file is checked in full by `prepare`.
    pub fn ready(&self) -> Option<AppUpdate> {
        let found = self.staged().ok()?;
        let size = fs::metadata(self.zip(&found)).ok()?.len();
        (size == found.size).then(|| found.into())
    }

    fn staged(&self) -> Result<Manifest, UpdateError> {
        let staged =
            fs::read(self.home.updates.join(STAGED)).map_err(|_| UpdateError::NothingReady)?;
        let staged: Staged =
            serde_json::from_slice(&staged).map_err(|_| UpdateError::NothingReady)?;
        self.verify(&staged.manifest, &staged.signature)
    }

    fn verify(&self, manifest: &str, signature: &str) -> Result<Manifest, UpdateError> {
        let setup = &self.setup;
        verify(manifest.as_bytes(), signature, &setup.key, &setup.present)
    }

    /// Named by its checksum, so a download never goes on from a part of another file.
    fn zip(&self, found: &Manifest) -> PathBuf {
        self.home.updates.join(format!("{}.zip", found.sha256))
    }

    /// The downloaded file, if it is the one the manifest names. Nobody can change it while it is
    /// open.
    fn open_checked(&self, found: &Manifest) -> Result<File, UpdateError> {
        let mut options = OpenOptions::new();
        options.read(true).share_mode(FILE_SHARE_READ.0);
        let mut file = while_held(self.setup.held, || options.open(self.zip(found)))?;
        if file.metadata()?.len() != found.size || sha256(&mut file)? != found.sha256 {
            return Err(UpdateError::Mismatch);
        }
        file.rewind()?;
        Ok(file)
    }

    fn is_closed(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

fn sha256(file: &mut File) -> io::Result<String> {
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 128 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
