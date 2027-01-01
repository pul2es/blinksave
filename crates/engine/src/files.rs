//! Deletes files on a thread of its own, since that may take a while.

use std::cell::RefCell;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_CANCELLED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    COPYENGINE_E_ACCESS_DENIED_SRC, COPYENGINE_E_SHARING_VIOLATION_SRC,
    COPYENGINE_E_USER_CANCELLED, FILEOPERATION_FLAGS, FOF_ALLOWUNDO, FOF_NOCONFIRMATION,
    FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FOFX_RECYCLEONDELETE, FileOperation,
    IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl, IShellItem,
    SHCreateItemFromParsingName,
};
use windows::core::{HRESULT, HSTRING, PCWSTR, Ref, Result, implement};

use crate::api::Deleted;
use crate::place::drop_copies;
use crate::store::while_held;

/// How long a program that was just ended may still hold its files.
const HELD: Duration = Duration::from_secs(5);

const NOT_REACHED: &str = "the folder can't be reached";

/// Moves a saved file to the Recycle Bin. Tests give another one.
pub type Recycle = Box<dyn Fn(&Path) -> Deleted + Send>;

pub(crate) enum Task {
    /// The work folder of a job that is over.
    Discard(PathBuf),
    /// The files of this entry of the history go to the Recycle Bin.
    Recycle(u64, Vec<PathBuf>),
}

/// Starts the thread. It ends when the sender is gone. `tell` is called after each `Recycle`.
pub(crate) fn start(
    recycle: Recycle,
    tell: impl Fn(u64, Deleted) + Send + 'static,
) -> io::Result<mpsc::Sender<Task>> {
    let (send, tasks) = mpsc::channel();
    let work = move || {
        for task in tasks {
            match task {
                // What cannot be deleted now is found at the next start.
                Task::Discard(folder) => {
                    drop_copies(&folder);
                    let _ = while_held(HELD, || fs::remove_dir_all(&folder));
                }
                Task::Recycle(id, files) => tell(id, recycle_all(&recycle, &files)),
            }
        }
    };
    thread::Builder::new().name("files".into()).spawn(work)?;
    Ok(send)
}

/// One that is gone already does not keep the others. It counts as done only if none is left.
fn recycle_all(recycle: &Recycle, files: &[PathBuf]) -> Deleted {
    let there: Vec<&PathBuf> = files.iter().filter(|file| file.exists()).collect();
    let Some((first, others)) = there.split_first() else {
        return files
            .first()
            .map_or_else(|| Deleted::Not(NOT_REACHED.into()), |file| recycle(file));
    };
    let mut outcome = recycle(first);
    for file in others {
        match (recycle(file), &outcome) {
            (Deleted::InBin, _) | (_, Deleted::Not(_)) => {}
            (worse, _) => outcome = worse,
        }
    }
    outcome
}

/// The true Recycle Bin. Where there is none, as on a network drive, Windows asks the user before
/// it deletes.
pub(crate) fn recycle(file: &Path) -> Deleted {
    let quiet = FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT;
    let flags = quiet.0 | FOF_WANTNUKEWARNING.0 | FOFX_RECYCLEONDELETE.0;
    delete(file, FILEOPERATION_FLAGS(flags))
}

fn delete(file: &Path, flags: FILEOPERATION_FLAGS) -> Deleted {
    if let Some(reason) = missing(file) {
        return Deleted::Not(reason.into());
    }
    let told = Rc::new(RefCell::new(None));
    // SAFETY: COM is started and ended on this thread, and its objects are gone before the end.
    let done = unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .and_then(|()| {
                let done = operate(file, flags, told.clone());
                CoUninitialize();
                done
            })
    };
    let told = told.take();
    // The word of Windows alone is not enough: it calls it a success too when nothing was done.
    match missing(file) {
        Some(NOT_REACHED) => Deleted::Not(NOT_REACHED.into()),
        Some(_) if matches!(told, Some(Told { in_bin: true, .. })) => Deleted::InBin,
        Some(_) => Deleted::ForGood,
        None => {
            let code = done.err().map(|error| error.code());
            let code = told
                .map(|told| told.code)
                .filter(|code| code.is_err())
                .or(code);
            Deleted::Not(reason(code).into())
        }
    }
}

/// Why there is no such file. None: it is there.
fn missing(file: &Path) -> Option<&'static str> {
    match file.symlink_metadata() {
        Ok(_) => None,
        Err(_) if file.parent().is_some_and(Path::is_dir) => Some("the file is not there any more"),
        Err(_) => Some(NOT_REACHED),
    }
}

fn reason(code: Option<HRESULT>) -> &'static str {
    let Some(code) = code else {
        // No error: the user said No.
        return "not deleted";
    };
    let is = |error: windows::Win32::Foundation::WIN32_ERROR| code == error.to_hresult();
    if code == COPYENGINE_E_USER_CANCELLED || is(ERROR_CANCELLED) {
        "not deleted"
    } else if code == COPYENGINE_E_SHARING_VIOLATION_SRC
        || is(ERROR_SHARING_VIOLATION)
        || is(ERROR_LOCK_VIOLATION)
    {
        "another program is using it"
    } else if code == COPYENGINE_E_ACCESS_DENIED_SRC || is(ERROR_ACCESS_DENIED) {
        "Windows does not allow it"
    } else {
        "Windows could not delete it"
    }
}

/// # Safety
/// COM must be running on this thread.
unsafe fn operate(
    file: &Path,
    flags: FILEOPERATION_FLAGS,
    told: Rc<RefCell<Option<Told>>>,
) -> Result<()> {
    let sink: IFileOperationProgressSink = Sink(told).into();
    // SAFETY: the caller has started COM.
    unsafe {
        let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        operation.SetOperationFlags(flags)?;
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(file), None)?;
        operation.DeleteItem(&item, &sink)?;
        operation.PerformOperations()
    }
}

/// What the shell says about the file it has deleted, or not.
struct Told {
    code: HRESULT,
    in_bin: bool,
}

#[implement(IFileOperationProgressSink)]
struct Sink(Rc<RefCell<Option<Told>>>);

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn PostDeleteItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        code: HRESULT,
        in_bin: Ref<IShellItem>,
    ) -> Result<()> {
        // Without an item in the bin it was deleted for good.
        let in_bin = in_bin.is_some();
        *self.0.borrow_mut() = Some(Told { code, in_bin });
        Ok(())
    }

    fn StartOperations(&self) -> Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreDeleteItem(&self, _: u32, _: Ref<IShellItem>) -> Result<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::os::windows::fs::OpenOptionsExt;

    use super::*;

    /// Past the Recycle Bin, which belongs to the user.
    #[test]
    fn a_file_counts_as_deleted_only_if_it_is_gone() {
        let flags = FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT;
        let dir = std::env::temp_dir().join(format!("blinksave-delete-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.mp4");
        fs::write(&file, "film").unwrap();
        let not = |reason: &str| Deleted::Not(reason.into());

        let holder = fs::OpenOptions::new().read(true).share_mode(0).open(&file);
        assert_eq!(delete(&file, flags), not("another program is using it"));
        assert!(file.exists());
        drop(holder);
        assert_eq!(delete(&file, flags), Deleted::ForGood);
        assert!(!file.exists());
        assert_eq!(recycle(&file), not("the file is not there any more"));
        assert_eq!(recycle(&dir.join("gone/a.mp4")), not(NOT_REACHED));
        fs::remove_dir_all(&dir).unwrap();
    }
}
