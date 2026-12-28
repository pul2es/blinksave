//! Deletes files on a thread of its own, since that may take a while.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    FILEOPERATION_FLAGS, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
    FOF_WANTNUKEWARNING, FOFX_RECYCLEONDELETE, FileOperation, IFileOperation, IShellItem,
    SHCreateItemFromParsingName,
};
use windows::core::HSTRING;

use crate::store::while_held;

/// How long a program that was just ended may still hold its files.
const HELD: Duration = Duration::from_secs(5);

pub(crate) enum Task {
    /// The work folder of a job that is over.
    Discard(PathBuf),
    /// A saved file goes to the Recycle Bin.
    Recycle(PathBuf),
}

/// Starts the thread. It ends when the sender is gone. `recycled` is called after each `Recycle`.
pub(crate) fn start(recycled: impl Fn() + Send + 'static) -> io::Result<mpsc::Sender<Task>> {
    let (send, tasks) = mpsc::channel();
    let work = move || {
        for task in tasks {
            match task {
                // What cannot be deleted now is found at the next start.
                Task::Discard(folder) => {
                    let _ = while_held(HELD, || fs::remove_dir_all(&folder));
                }
                Task::Recycle(file) => {
                    // The window looks for the file itself, so it sees if this has failed.
                    let _ = recycle(&file);
                    recycled();
                }
            }
        }
    };
    thread::Builder::new().name("files".into()).spawn(work)?;
    Ok(send)
}

fn recycle(file: &Path) -> windows::core::Result<()> {
    // SAFETY: COM is started and ended on this thread, and its objects are gone before the end.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let done = move_to_bin(file);
        CoUninitialize();
        done
    }
}

/// # Safety
/// COM must be running on this thread.
unsafe fn move_to_bin(file: &Path) -> windows::core::Result<()> {
    // Where there is no Recycle Bin, as on a network drive, Windows asks before it deletes.
    let quiet = FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT;
    let flags = FILEOPERATION_FLAGS(quiet.0 | FOF_WANTNUKEWARNING.0 | FOFX_RECYCLEONDELETE.0);
    // SAFETY: the caller has started COM.
    unsafe {
        let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        operation.SetOperationFlags(flags)?;
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(file), None)?;
        operation.DeleteItem(&item, None)?;
        operation.PerformOperations()
    }
}
