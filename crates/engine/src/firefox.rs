//! Finds Firefox by its folders. Its cookies are never opened here; yt-dlp reads them.

use std::fs;
use std::path::{Path, PathBuf};

use crate::api::{FirefoxStatus, Profile};

/// The two places yt-dlp searches: the ordinary Firefox and the one from the Microsoft Store.
pub fn places() -> Vec<PathBuf> {
    let below = |name: &str, rest: &str| Some(Path::new(&std::env::var_os(name)?).join(rest));
    let store = r"Packages\Mozilla.Firefox_n80bbvh6b1yt2\LocalCache\Roaming\Mozilla\Firefox";
    [
        below("APPDATA", r"Mozilla\Firefox"),
        below("LOCALAPPDATA", store),
    ]
    .into_iter()
    .flatten()
    .collect()
}

pub fn find_firefox() -> FirefoxStatus {
    find_in(&places())
}

pub fn find_in(places: &[PathBuf]) -> FirefoxStatus {
    if !places.iter().any(|place| place.is_dir()) {
        return FirefoxStatus::Missing;
    }
    let mut found: Vec<Profile> = places.iter().flat_map(|place| profiles(place)).collect();
    if found.is_empty() {
        return FirefoxStatus::NoProfile;
    }
    found.sort_by_key(|profile| (!profile.store, profile.name.to_lowercase()));
    FirefoxStatus::Found(found)
}

impl FirefoxStatus {
    /// Whether yt-dlp would find cookies, in this profile or in any.
    pub(crate) fn has_cookies(&self, wanted: Option<&str>) -> bool {
        let FirefoxStatus::Found(profiles) = self else {
            return false;
        };
        profiles
            .iter()
            .any(|profile| profile.store && wanted.is_none_or(|folder| folder == profile.folder))
    }
}

/// Only folders right below `Profiles`: yt-dlp finds no others by their bare name.
fn profiles(place: &Path) -> Vec<Profile> {
    let names = display_names(place);
    let profile = |entry: fs::DirEntry| {
        let bare = entry.file_name().into_string().ok()?;
        let path = entry.path();
        let known = names.iter().find(|(at, _)| *at == path);
        Some(Profile {
            name: known.map_or_else(|| bare.clone(), |(_, name)| name.clone()),
            store: path.join("cookies.sqlite").is_file(),
            folder: bare,
        })
    };
    let entries = fs::read_dir(place.join("Profiles"));
    entries
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .filter_map(profile)
        .collect()
}

/// The folders in `profiles.ini` with the names the user gave them.
fn display_names(place: &Path) -> Vec<(PathBuf, String)> {
    let bytes = fs::read(place.join("profiles.ini")).unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    let sections = text.split("\n[").filter_map(|section| {
        let value = |wanted: &str| {
            section.lines().find_map(|line| {
                let (key, value) = line.split_once('=')?;
                (key.trim() == wanted).then(|| value.trim().to_owned())
            })
        };
        let path = value("Path")?.replace('/', "\\");
        // `join` leaves a full path as it is.
        Some((place.join(path), value("Name")?))
    });
    sections.collect()
}
