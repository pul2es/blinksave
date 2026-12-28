//! The files of the made-up history. They hold nothing, but are really there,
//! so that opening, deleting and `Undo` can be tried.

use std::{
    fs,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use async_channel::Sender;
use blinksave_engine::{
    api::{Deleted, Update},
    paths::Paths,
};
use windows::{
    Win32::{
        System::Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx},
        UI::Shell::{
            FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FileOperation,
            IFileOperation, IShellItem, SHCreateItemFromParsingName,
        },
    },
    core::HSTRING,
};

/// Only in the folder for trials, never where the user keeps things.
pub fn make(name: &str) -> Option<PathBuf> {
    std::env::var_os("BLINKSAVE_DATA")?;
    let folder = folder();
    fs::create_dir_all(&folder).ok()?;
    let file = folder.join(name.replace([':', '?', '/', '"'], ""));
    fs::write(&file, "").ok()?;
    Some(file)
}

/// Deletes a file that `make` has made, on a thread of its own, and tells how
/// it went. `BLINKSAVE_DELETE` can be `slow` or `for-good`.
pub fn delete(id: u64, file: PathBuf, tell: Sender<Update>) {
    let how = std::env::var("BLINKSAVE_DELETE").unwrap_or_default();
    thread::spawn(move || {
        if how == "slow" {
            thread::sleep(Duration::from_secs(3));
        }
        let ours = file.starts_with(folder());
        let outcome = if !ours {
            Deleted::Not("it is not a file for trials".into())
        } else if how == "for-good" {
            match fs::remove_file(&file) {
                Ok(()) => Deleted::ForGood,
                Err(error) => Deleted::Not(error.to_string()),
            }
        } else {
            match recycle(&file) {
                Ok(()) if !file.exists() => Deleted::InBin,
                _ => Deleted::Not("another program is using it".into()),
            }
        };
        let _ = tell.try_send(Update::FileDeleted { id, outcome });
    });
}

fn recycle(file: &Path) -> windows::core::Result<()> {
    // SAFETY: COM runs on this thread until the thread ends.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let work: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        work.SetOperationFlags(FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT)?;
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(file), None)?;
        work.DeleteItem(&item, None)?;
        work.PerformOperations()
    }
}

fn folder() -> PathBuf {
    Paths::from_env().local.join("videos")
}
