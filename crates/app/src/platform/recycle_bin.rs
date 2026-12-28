//! Brings a file back from the Recycle Bin, for `Undo`.

use std::path::{Path, PathBuf};

use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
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

/// What the Recycle Bin knows of its files.
const DELETED_FROM: PROPERTYKEY = PROPERTYKEY {
    fmtid: FMTID_Displaced,
    pid: 2,
};
const DATE_DELETED: PROPERTYKEY = PROPERTYKEY {
    fmtid: FMTID_Displaced,
    pid: 3,
};

/// Puts the file that was deleted last from `path` back there.
pub fn restore_file(path: PathBuf) -> Outcome {
    with_shell("restore file", move || {
        if path.exists() {
            return Err("another file has its name now".into());
        }
        // SAFETY: COM is running on this thread.
        let deleted = unsafe { find(&path) }.map_err(reason)?;
        let deleted = deleted.ok_or("it is not in the Recycle Bin")?;
        // SAFETY: as above.
        unsafe { put_back(&deleted, &path) }.map_err(reason)?;
        match path.exists() {
            true => Ok(()),
            false => Err("Windows did not put it back".into()),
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

/// # Safety
/// COM must be running on this thread.
unsafe fn put_back(deleted: &IShellItem2, path: &Path) -> windows::core::Result<()> {
    let folder = path.parent().unwrap_or(path);
    let name = HSTRING::from(path.file_name().unwrap_or_default());
    // SAFETY: the caller has started COM.
    unsafe {
        let folder: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(folder), None)?;
        let work: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        work.SetOperationFlags(FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT)?;
        work.MoveItem(deleted, &folder, &name, None)?;
        work.PerformOperations()
    }
}
