//! What Windows shows about the app under "Installed apps".

use std::{fs, io, path::Path};

use windows::{
    Win32::{
        Foundation::{ERROR_SUCCESS, WIN32_ERROR},
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, RRF_RT_REG_SZ,
            RegCloseKey, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
        },
    },
    core::{HSTRING, PCWSTR, w},
};

/// Made by `installer/blinksave.iss`, with its `AppId`.
const ENTRY: PCWSTR = w!(
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{E77D3EBD-402F-4627-BD20-E23A66E1D9B8}_is1"
);

/// The app replaces itself without the installer, which wrote the version of its own time there.
/// Nothing happens for a copy that was not installed.
pub fn tell_version(exe: &Path, version: &str) {
    // Windows then shows an older number, and nothing else depends on it.
    let _ = try_tell(exe, version);
}

fn try_tell(exe: &Path, version: &str) -> io::Result<()> {
    let entry = Entry::open()?;
    let here = exe
        .parent()
        .and_then(|folder| fs::canonicalize(folder).ok());
    let installed = fs::canonicalize(entry.text(w!("InstallLocation"))?).ok();
    if here.is_none() || here != installed || entry.text(w!("DisplayVersion"))? == version {
        return Ok(());
    }
    entry.set(w!("DisplayVersion"), version)
}

struct Entry(HKEY);

impl Entry {
    fn open() -> io::Result<Entry> {
        let mut key = HKEY::default();
        let access = KEY_QUERY_VALUE | KEY_SET_VALUE;
        // SAFETY: `key` outlives the call, and `Entry` closes it.
        done(unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, ENTRY, None, access, &mut key) })?;
        Ok(Entry(key))
    }

    fn text(&self, name: PCWSTR) -> io::Result<String> {
        let mut text = [0u16; 1024];
        let mut bytes = size_of_val(&text) as u32;
        // SAFETY: the call writes no more than `bytes` says, and ends the text with a zero.
        done(unsafe {
            let to = Some(text.as_mut_ptr().cast());
            RegGetValueW(
                self.0,
                None,
                name,
                RRF_RT_REG_SZ,
                None,
                to,
                Some(&mut bytes),
            )
        })?;
        let length = (bytes as usize / 2).saturating_sub(1);
        Ok(String::from_utf16_lossy(&text[..length]))
    }

    fn set(&self, name: PCWSTR, text: &str) -> io::Result<()> {
        let text = HSTRING::from(text);
        let with_zero: Vec<u8> = (text.iter().chain(&[0]))
            .flat_map(|unit| unit.to_le_bytes())
            .collect();
        // SAFETY: the slice lives until the call returns.
        done(unsafe { RegSetValueExW(self.0, name, None, REG_SZ, Some(&with_zero)) })
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        // SAFETY: the key is ours and closed once.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

fn done(code: WIN32_ERROR) -> io::Result<()> {
    match code {
        ERROR_SUCCESS => Ok(()),
        code => Err(io::Error::from_raw_os_error(code.0.cast_signed())),
    }
}
