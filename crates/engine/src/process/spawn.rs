//! Starts a program inside a job object. The standard library can only put a running program into
//! one, and if the app is killed between the two steps, nothing ends the program any more.

use std::ffi::{OsStr, OsString, c_void};
use std::fs::File;
use std::io::{self, PipeReader, PipeWriter};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;

use windows::Win32::Foundation::{HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation};
use windows::Win32::System::Threading::{
    BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, InitializeProcThreadAttributeList,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW,
    UpdateProcThreadAttribute,
};
use windows::core::{PCWSTR, PWSTR};

use super::Priority;

pub(super) struct Spawned {
    pub(super) process: OwnedHandle,
    /// Only if it was asked for.
    pub(super) input: Option<PipeWriter>,
    pub(super) out: PipeReader,
    pub(super) err: PipeReader,
}

/// `env` is set on top of the app's own variables. The program has no window.
/// `with_input`: it can be given something to read.
pub(super) fn spawn(
    exe: &Path,
    args: &[OsString],
    env: &[(&str, &OsStr)],
    dir: &Path,
    job: HANDLE,
    priority: Priority,
    with_input: bool,
) -> io::Result<Spawned> {
    let program = wide(exe.as_os_str())?;
    let mut line = command_line(exe, args)?;
    let variables = environment(env)?;
    let dir = wide(dir.as_os_str())?;

    let (in_end, input) = if with_input {
        let (end, input) = io::pipe()?;
        (OwnedHandle::from(end), Some(input))
    } else {
        (File::open("NUL")?.into(), None)
    };
    let (out, out_end) = io::pipe()?;
    let (err, err_end) = io::pipe()?;
    let ends = [
        HANDLE(in_end.as_raw_handle()),
        HANDLE(out_end.as_raw_handle()),
        HANDLE(err_end.as_raw_handle()),
    ];
    for end in ends {
        // SAFETY: the handle is open.
        unsafe { SetHandleInformation(end, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT)? };
    }

    // Only these handles pass on, not the pipes of a program that starts at the same time.
    let mut attributes = Attributes::new(2)?;
    let jobs = [job];
    // SAFETY: both arrays outlive the start of the process.
    unsafe {
        attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &ends)?;
        attributes.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;
    }
    let mut start = STARTUPINFOEXW::default();
    start.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    start.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    [
        start.StartupInfo.hStdInput,
        start.StartupInfo.hStdOutput,
        start.StartupInfo.hStdError,
    ] = ends;
    start.lpAttributeList = attributes.list();

    let mut flags = CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT;
    if priority == Priority::Low {
        flags |= BELOW_NORMAL_PRIORITY_CLASS;
    }
    let mut started = PROCESS_INFORMATION::default();
    // SAFETY: all texts end with a zero and, like the attributes, outlive the call. The size in
    // `start` and the flag say that it is the extended structure.
    unsafe {
        CreateProcessW(
            PCWSTR(program.as_ptr()),
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            true,
            flags,
            Some(variables.as_ptr().cast()),
            PCWSTR(dir.as_ptr()),
            &raw const start.StartupInfo,
            &mut started,
        )
    }
    // Keeps the plain Windows code, which tells a missing program from a blocked one.
    .map_err(|_| io::Error::last_os_error())?;
    // SAFETY: both handles are new and have no other owner.
    let process = unsafe {
        drop(OwnedHandle::from_raw_handle(started.hThread.0));
        OwnedHandle::from_raw_handle(started.hProcess.0)
    };
    Ok(Spawned {
        process,
        input,
        out,
        err,
    })
}

/// Room for a list of settings that only the extended start takes.
struct Attributes(Vec<usize>);

impl Attributes {
    fn new(count: u32) -> io::Result<Attributes> {
        let mut size = 0;
        // SAFETY: the first call only tells the size and fails by design; the second one gets a
        // buffer that is at least that large.
        unsafe {
            let _ = InitializeProcThreadAttributeList(None, count, None, &mut size);
            let mut buffer = vec![0; size.div_ceil(size_of::<usize>())];
            let list = LPPROC_THREAD_ATTRIBUTE_LIST(buffer.as_mut_ptr().cast());
            InitializeProcThreadAttributeList(Some(list), count, None, &mut size)?;
            Ok(Attributes(buffer))
        }
    }

    fn list(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        LPPROC_THREAD_ATTRIBUTE_LIST(self.0.as_mut_ptr().cast())
    }

    /// # Safety
    /// Windows keeps the address of `handles`, so they must live until the process has started.
    unsafe fn set(&mut self, attribute: u32, handles: &[HANDLE]) -> io::Result<()> {
        let value: *const c_void = handles.as_ptr().cast();
        let size = size_of_val(handles);
        // SAFETY: the list is initialized, and `value` points at `size` bytes.
        unsafe {
            UpdateProcThreadAttribute(
                self.list(),
                0,
                attribute as usize,
                Some(value),
                size,
                None,
                None,
            )?;
        }
        Ok(())
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: `new` initialized the list.
        unsafe { DeleteProcThreadAttributeList(self.list()) };
    }
}

/// Quoted the way that C programs, and so all of ours, take a command line apart.
fn command_line(exe: &Path, args: &[OsString]) -> io::Result<Vec<u16>> {
    const QUOTE: u16 = b'"' as u16;
    const BACKSLASH: u16 = b'\\' as u16;
    // A path holds no quotes.
    let mut line = vec![QUOTE];
    line.extend(checked(exe.as_os_str())?);
    line.push(QUOTE);
    for arg in args {
        let arg = checked(arg)?;
        let quoted = arg.is_empty()
            || arg
                .iter()
                .any(|c| *c == u16::from(b' ') || *c == u16::from(b'\t'));
        line.push(b' '.into());
        if quoted {
            line.push(QUOTE);
        }
        // Backslashes mean themselves unless a quote follows.
        let mut backslashes = 0;
        for unit in arg {
            if unit == QUOTE {
                line.extend(std::iter::repeat_n(BACKSLASH, backslashes + 1));
            }
            backslashes = if unit == BACKSLASH {
                backslashes + 1
            } else {
                0
            };
            line.push(unit);
        }
        if quoted {
            line.extend(std::iter::repeat_n(BACKSLASH, backslashes));
            line.push(QUOTE);
        }
    }
    line.push(0);
    Ok(line)
}

/// The app's own variables with `changes` in their place, whatever the case of the names.
fn environment(changes: &[(&str, &OsStr)]) -> io::Result<Vec<u16>> {
    let is_changed = |name: &OsStr| {
        let mut names = changes.iter();
        names.any(|(change, _)| name.eq_ignore_ascii_case(change))
    };
    let mut all: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(name, _)| !is_changed(name))
        .collect();
    all.extend(
        changes
            .iter()
            .map(|(name, value)| ((*name).into(), (*value).into())),
    );
    // Windows wants them in this order.
    all.sort_by_key(|(name, _)| name.to_ascii_uppercase());
    let mut block = Vec::new();
    for (name, value) in all {
        block.extend(checked(&name)?);
        block.push(b'='.into());
        block.extend(checked(&value)?);
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

fn wide(text: &OsStr) -> io::Result<Vec<u16>> {
    let mut text = checked(text)?;
    text.push(0);
    Ok(text)
}

/// A zero would cut the text off there.
fn checked(text: &OsStr) -> io::Result<Vec<u16>> {
    let text: Vec<u16> = text.encode_wide().collect();
    if text.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a zero in an argument",
        ));
    }
    Ok(text)
}
