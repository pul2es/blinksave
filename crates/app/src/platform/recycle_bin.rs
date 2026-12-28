//! Brings a file back from the Recycle Bin, for `Undo`.

use std::{
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use windows::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, PROPERTYKEY},
        Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW},
        System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree},
        UI::Shell::{
            BHID_EnumItems, FMTID_Displaced, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
            FOLDERID_RecycleBinFolder, FileOperation, IEnumShellItems, IFileOperation, IShellItem,
            IShellItem2, KF_FLAG_DEFAULT, SHCreateItemFromParsingName, SHGetKnownFolderItem, SIGDN,
            SIGDN_FILESYSPATH, SIGDN_NORMALDISPLAY,
        },
    },
    core::{HSTRING, Interface as _, PWSTR},
};

use super::open::{Outcome, reason, with_shell};

/// How long the file may be held by another program.
const HELD: Duration = Duration::from_secs(5);

/// What the Recycle Bin knows of its files.
const DELETED_FROM: PROPERTYKEY = PROPERTYKEY {
    fmtid: FMTID_Displaced,
    pid: 2,
};
const DATE_DELETED: PROPERTYKEY = PROPERTYKEY {
    fmtid: FMTID_Displaced,
    pid: 3,
};

/// Puts the file that was deleted last from `path` back there. It never
/// replaces a file that has come there in the meantime.
pub fn restore_file(path: PathBuf) -> Outcome {
    with_shell("restore file", move || {
        if path.exists() {
            return Err("another file has its name now".into());
        }
        // SAFETY: COM is running on this thread.
        let deleted = unsafe { find(&path) }.map_err(reason)?;
        let deleted = deleted.ok_or("it is not in the Recycle Bin")?;
        let parked = parked_name(&path);
        // SAFETY: as above.
        unsafe { move_out(&deleted, &parked) }.map_err(reason)?;
        if !parked.exists() {
            return Err("Windows did not put it back".into());
        }
        match rename_held(&parked, &path) {
            Ok(()) => Ok(()),
            // It stays beside the other one, under a name that tells its own.
            Err(error) => Err(format!(
                "{}. It is in the folder as {}",
                if is_taken(&error) {
                    "another file has its name now".into()
                } else {
                    reason(error)
                },
                parked.file_name().unwrap_or_default().display()
            )),
        }
    })
}

/// # Safety
/// COM must be running on this thread.
unsafe fn find(path: &Path) -> windows::core::Result<Option<IShellItem2>> {
    let mut newest: Option<(u64, IShellItem2)> = None;
    // SAFETY: the caller has started COM, and `next` lives longer than each
    // call.
    unsafe {
        let bin: IShellItem =
            SHGetKnownFolderItem(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None)?;
        let all: IEnumShellItems = bin.BindToHandler(None, &BHID_EnumItems)?;
        loop {
            let mut next = [None];
            // At the end it is no error, but gives nothing.
            all.Next(&mut next, None)?;
            let [Some(item)] = next else { break };
            let item: IShellItem2 = item.cast()?;
            if !came_from(&item, path) {
                continue;
            }
            let when = item.GetFileTime(&DATE_DELETED);
            let when = when.map_or(0, |time| {
                u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime)
            });
            if newest.as_ref().is_none_or(|(before, _)| when >= *before) {
                newest = Some((when, item));
            }
        }
    }
    Ok(newest.map(|(_, item)| item))
}

/// # Safety
/// COM must be running on this thread.
unsafe fn came_from(item: &IShellItem2, path: &Path) -> bool {
    // SAFETY: the caller has started COM.
    let (folder, name, now) = unsafe {
        (
            item.GetString(&DELETED_FROM)
                .ok()
                .and_then(|text| take(text)),
            name_of(item, SIGDN_NORMALDISPLAY),
            name_of(item, SIGDN_FILESYSPATH),
        )
    };
    let same = |a: Option<&str>, b: Option<&std::ffi::OsStr>| {
        a.map(str::to_lowercase) == b.map(|b| b.to_string_lossy().to_lowercase())
    };
    // The name can come with the whole path that it had. Windows may be set to
    // hide the ending; in the bin the file has another name, but the same
    // ending.
    let name = name.as_deref().map(Path::new);
    let name = name.and_then(|name| name.file_name()?.to_str());
    same(folder.as_deref(), path.parent().map(Path::as_os_str))
        && (same(name, path.file_name()) || same(name, path.file_stem()))
        && now.is_some_and(|now| {
            same(
                path.extension().and_then(|ending| ending.to_str()),
                Path::new(&now).extension(),
            )
        })
}

/// # Safety
/// COM must be running on this thread.
unsafe fn name_of(item: &IShellItem2, form: SIGDN) -> Option<String> {
    // SAFETY: the caller has started COM, and the text is this one's to free.
    unsafe { item.GetDisplayName(form).ok().and_then(|text| take(text)) }
}

/// # Safety
/// The text must come from Windows, which leaves it to the caller to free it.
unsafe fn take(text: PWSTR) -> Option<String> {
    // SAFETY: it is read before it is freed, and freed once.
    unsafe {
        let read = text.to_string().ok();
        CoTaskMemFree(Some(text.as_ptr().cast()));
        read
    }
}

/// A name beside `path` that no file has. The time makes it one of its kind.
fn parked_name(path: &Path) -> PathBuf {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    let number = since.map_or(0, |since| since.as_millis());
    let mut name = path.file_stem().unwrap_or_default().to_os_string();
    name.push(format!(" (restored {number})"));
    if let Some(ending) = path.extension() {
        name.push(".");
        name.push(ending);
    }
    path.with_file_name(name)
}

/// # Safety
/// COM must be running on this thread.
unsafe fn move_out(deleted: &IShellItem2, to: &Path) -> windows::core::Result<()> {
    let folder = to.parent().unwrap_or(to);
    let name = HSTRING::from(to.file_name().unwrap_or_default());
    // SAFETY: the caller has started COM.
    unsafe {
        let folder: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(folder), None)?;
        let work: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        work.SetOperationFlags(FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT)?;
        work.MoveItem(deleted, &folder, &name, None)?;
        work.PerformOperations()
    }
}

/// Never replaces a file, unlike `fs::rename`. An antivirus may hold a file
/// that has just come.
fn rename_held(from: &Path, to: &Path) -> windows::core::Result<()> {
    let (old, new) = (HSTRING::from(from), HSTRING::from(to));
    let end = Instant::now() + HELD;
    loop {
        // SAFETY: both names live longer than the call.
        let done = unsafe { MoveFileExW(&old, &new, MOVEFILE_WRITE_THROUGH) };
        match done {
            Err(error) if !is_taken(&error) && Instant::now() < end => {
                thread::sleep(Duration::from_millis(100));
            }
            done => return done,
        }
    }
}

fn is_taken(error: &windows::core::Error) -> bool {
    [ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS]
        .iter()
        .any(|code| error.code() == code.to_hresult())
}
