//! Opens saved files, and shows them in their folder. Windows can take its
//! time for that, and a drive in the network longer, so each has a thread of
//! its own. The path is given to the shell as it is, never as a command line.

use std::{
    io,
    path::{Path, PathBuf},
    thread,
};

use async_channel::Receiver;
use blinksave_engine::place::{is_media_ending, is_picture_ending};
use windows::{
    Win32::{
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
        UI::{
            Shell::{
                SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SHOpenFolderAndSelectItems,
                SHParseDisplayName, ShellExecuteExW,
            },
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
    core::{HSTRING, PCWSTR},
};

/// Tells once how it went, or why it did not: "it was moved or deleted".
pub type Outcome<T = ()> = Receiver<Result<T, String>>;

/// Opens the file in the program that Windows has for it. The list may name a file that is neither
/// video nor picture, such as a program, which must not start: it is only shown in its folder.
pub fn open_file(paths: Vec<PathBuf>) -> Outcome {
    with_shell("open file", move || {
        let path = first(&paths)?;
        match is_media_ending(path) || is_picture_ending(path) {
            true => open(path),
            false => select(path),
        }
    })
}

pub fn open_folder(path: PathBuf) -> Outcome {
    with_shell("open folder", move || match path.is_dir() {
        true => open(&path),
        false => Err("it was moved or deleted".into()),
    })
}

/// Opens the folder of the file, with the file selected.
pub fn show_in_folder(paths: Vec<PathBuf>) -> Outcome {
    with_shell("show in folder", move || select(first(&paths)?))
}

/// The first that is there, or the first of all, to say what is wrong with it.
fn first(paths: &[PathBuf]) -> Result<&Path, String> {
    let there = paths.iter().find(|path| path.is_file());
    let path = there.or(paths.first()).ok_or("nothing was saved")?;
    Ok(path)
}

/// Runs `work` on a new thread, on which COM is running.
pub(super) fn with_shell<T: Send + 'static>(
    name: &str,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Outcome<T> {
    let (tell, outcome) = async_channel::bounded(1);
    let failed = tell.clone();
    let run = move || {
        // SAFETY: COM is started and ended on this thread, and `work` keeps
        // nothing of it.
        let done = unsafe {
            let started = CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok();
            started.map_err(reason).and_then(|()| {
                let done = work();
                CoUninitialize();
                done
            })
        };
        // The window may be gone by now.
        let _ = tell.try_send(done);
    };
    if let Err(error) = thread::Builder::new().name(name.into()).spawn(run) {
        let _ = failed.try_send(Err(error.to_string()));
    }
    outcome
}

/// What Windows says, to stand after a colon.
pub(super) fn reason(error: windows::core::Error) -> String {
    error.message().trim_end_matches(['.', ' ']).to_owned()
}

/// Windows would show a message of its own for a file that is not there.
fn is_there(path: &Path) -> Result<(), String> {
    match path.metadata() {
        Ok(_) if path.is_absolute() => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            Err("Windows does not allow it".into())
        }
        _ => Err("it was moved or deleted".into()),
    }
}

fn open(path: &Path) -> Result<(), String> {
    is_there(path)?;
    let file = HSTRING::from(path);
    let mut what = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // The thread ends right after this.
        fMask: SEE_MASK_NOASYNC,
        lpFile: PCWSTR(file.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: the struct is whole, and the text lives longer than the call.
    unsafe { ShellExecuteExW(&mut what) }.map_err(reason)
}

fn select(path: &Path) -> Result<(), String> {
    is_there(path)?;
    let mut item = std::ptr::null_mut();
    // SAFETY: the item is made by the first call, used by the second and freed
    // once. COM is running on this thread.
    unsafe {
        SHParseDisplayName(&HSTRING::from(path), None, &mut item, 0, None).map_err(reason)?;
        // Without a list of items it selects this one in its folder.
        let shown = SHOpenFolderAndSelectItems(item, None, 0);
        CoTaskMemFree(Some(item.cast()));
        shown.map_err(reason)
    }
}
