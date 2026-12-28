//! The files of the made-up history. They hold nothing, but are really there,
//! so that opening, deleting and `Undo` can be tried.

use std::{fs, path::PathBuf};

use blinksave_engine::paths::Paths;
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
    let folder = Paths::from_env().local.join("videos");
    fs::create_dir_all(&folder).ok()?;
    let file = folder.join(name.replace([':', '?', '/', '"'], ""));
    fs::write(&file, "").ok()?;
    Some(file)
}

/// Moves a file that `make` has made to the Recycle Bin.
pub fn recycle(file: PathBuf) {
    let work = move || -> windows::core::Result<()> {
        // SAFETY: COM runs on this thread until the thread ends.
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let work: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            work.SetOperationFlags(
                FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT,
            )?;
            let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(&*file), None)?;
            work.DeleteItem(&item, None)?;
            work.PerformOperations()
        }
    };
    // The window looks for itself whether it worked.
    let _ = std::thread::spawn(work).join();
}
