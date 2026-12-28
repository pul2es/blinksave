//! A child process that cannot leave anything behind: it and everything it starts live in a
//! Windows job object that ends with it.

use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicProcessIdList,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject,
};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, GetExitCodeProcess, OpenProcess, OpenThread,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, ResumeThread, THREAD_SUSPEND_RESUME,
    WaitForSingleObject,
};
use windows::core::{BOOL, PCWSTR};

/// How long a leftover child may hold a pipe after the process itself has ended.
const LEFTOVER: Duration = Duration::from_secs(2);
/// How long `stop` waits for Windows to finish ending the tree.
const ENDING: Duration = Duration::from_secs(2);

/// One line of output, without its line break. It has no `Debug`: a `-J` line holds cookies.
pub enum Line {
    Out(String),
    Err(String),
}

/// A running program. Dropping it ends the program and everything it started.
pub struct Child {
    process: OwnedHandle,
    job: Job,
    pipes: Arc<Pipes>,
}

impl Child {
    /// `lines` is called from two threads, one for each pipe. `temp` is the folder for temporary
    /// files; without one it is the user's.
    pub fn start(
        exe: &Path,
        args: &[OsString],
        temp: Option<&Path>,
        lines: impl Fn(Line) + Send + Sync + 'static,
    ) -> io::Result<Child> {
        if !exe.is_absolute() {
            // A bare name would be searched for, and could find somebody else's program.
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the program needs its full path",
            ));
        }
        let job = Job::new()?;
        let system = system_folder()?;
        let mut command = Command::new(exe);
        if let Some(temp) = temp {
            // Python looks at `TMPDIR` first.
            for name in ["TMPDIR", "TEMP", "TMP"] {
                command.env(name, temp);
            }
        }
        // Suspended, so that it cannot start a child of its own before it is in the job.
        let mut child = command
            .args(args)
            // Windows looks for a bare name in both. yt-dlp asks for helpers such as rtmpdump, and
            // would find a program that lies there by chance or by intent.
            .env("PATH", &system)
            .current_dir(&system)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW.0 | CREATE_SUSPENDED.0)
            .spawn()?;
        if let Err(error) = job.take_in(&child) {
            // Not in the job yet, so nothing else would end it.
            let _ = child.kill();
            return Err(error);
        }

        // From here on an early return drops the job, which ends the process.
        let pipes = Arc::new(Pipes::default());
        let lines = Arc::new(lines);
        if let Some(out) = child.stdout.take() {
            let lines = lines.clone();
            read_pipe("child-out", out, pipes.hold(), move |text| {
                lines(Line::Out(text))
            })?;
        }
        if let Some(err) = child.stderr.take() {
            read_pipe("child-err", err, pipes.hold(), move |text| {
                lines(Line::Err(text))
            })?;
        }
        resume(child.id())?;
        Ok(Child {
            process: child.into(),
            job,
            pipes,
        })
    }

    /// Returns the code only after the process has ended and both pipes were read to the end,
    /// every line handed to `lines`. If a leftover child holds a pipe 2 s after that, the job
    /// object is ended. None: the limit passed.
    pub fn wait(&self, limit: Duration) -> Option<i32> {
        let started = Instant::now();
        if !ended_within(&self.process, limit) {
            return None;
        }
        if !self.pipes.closed_within(LEFTOVER) {
            self.job.end();
            let rest = limit.saturating_sub(started.elapsed()).max(LEFTOVER);
            if !self.pipes.closed_within(rest) {
                return None;
            }
        }
        let mut code = 0;
        // SAFETY: the handle is ours and open, `code` outlives the call.
        unsafe { GetExitCodeProcess(raw(&self.process), &mut code) }.ok()?;
        Some(code.cast_signed())
    }

    /// Ends the whole tree and returns when it is gone, so that its files are free.
    pub fn stop(&self) {
        // Windows ends processes in the background, and the job counts them as gone too early.
        let members = self.job.members();
        self.job.end();
        let started = Instant::now();
        for process in members {
            ended_within(&process, ENDING.saturating_sub(started.elapsed()));
        }
    }
}

struct Job(OwnedHandle);

impl Job {
    fn new() -> io::Result<Job> {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: the new handle has no other owner; `limits` has the size passed with it.
        unsafe {
            let job = Job(OwnedHandle::from_raw_handle(
                CreateJobObjectW(None, PCWSTR::null())?.0,
            ));
            SetInformationJobObject(
                raw(&job.0),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )?;
            Ok(job)
        }
    }

    fn take_in(&self, child: &std::process::Child) -> io::Result<()> {
        // SAFETY: both handles are open for the length of the call.
        unsafe { AssignProcessToJobObject(raw(&self.0), HANDLE(child.as_raw_handle()))? };
        Ok(())
    }

    fn end(&self) {
        // Fails only when there is nothing left to end.
        // SAFETY: the handle is ours and open.
        let _ = unsafe { TerminateJobObject(raw(&self.0), 1) };
    }

    /// Handles to wait on, for the processes that are in the job now.
    fn members(&self) -> Vec<OwnedHandle> {
        let mut list = ProcessList::default();
        // Fails when there are more than fit, but fills the list all the same.
        // SAFETY: `list` has the layout Windows expects and the size passed with it.
        let _ = unsafe {
            QueryInformationJobObject(
                Some(raw(&self.0)),
                JobObjectBasicProcessIdList,
                (&raw mut list).cast(),
                size_of_val(&list) as u32,
                None,
            )
        };
        let ids = list.ids.iter().take(list.listed as usize);
        ids.filter_map(|id| self.member(*id as u32)).collect()
    }

    /// None if the process is gone, even if its number belongs to another one by now.
    fn member(&self, id: u32) -> Option<OwnedHandle> {
        let mut inside = BOOL::default();
        // SAFETY: the new handle has no other owner; `inside` outlives the call.
        unsafe {
            let access = PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION;
            let process = OwnedHandle::from_raw_handle(OpenProcess(access, false, id).ok()?.0);
            IsProcessInJob(raw(&process), Some(raw(&self.0)), &mut inside).ok()?;
            inside.as_bool().then_some(process)
        }
    }
}

/// `JOBOBJECT_BASIC_PROCESS_ID_LIST` with room for more than one process. yt-dlp has a handful.
#[repr(C)]
#[derive(Default)]
struct ProcessList {
    assigned: u32,
    listed: u32,
    ids: [usize; 32],
}

/// Counts the pipes that are still being read.
#[derive(Default)]
struct Pipes {
    open: Mutex<usize>,
    changed: Condvar,
}

impl Pipes {
    fn hold(self: &Arc<Self>) -> OpenPipe {
        *self.open.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        OpenPipe(self.clone())
    }

    fn closed_within(&self, limit: Duration) -> bool {
        let open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let (open, _) = self
            .changed
            .wait_timeout_while(open, limit, |open| *open > 0)
            .unwrap_or_else(PoisonError::into_inner);
        *open == 0
    }
}

/// Counts down on drop, so that a panic in `lines` does not leave `wait` waiting.
struct OpenPipe(Arc<Pipes>);

impl Drop for OpenPipe {
    fn drop(&mut self) {
        *self.0.open.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        self.0.changed.notify_all();
    }
}

fn read_pipe(
    name: &str,
    pipe: impl Read + Send + 'static,
    open: OpenPipe,
    line: impl Fn(String) + Send + 'static,
) -> io::Result<()> {
    thread::Builder::new().name(name.into()).spawn(move || {
        let _open = open;
        let mut pipe = BufReader::new(pipe);
        let mut bytes = Vec::new();
        // An error means that the other end is gone, the same as the end of the output.
        while pipe.read_until(b'\n', &mut bytes).is_ok_and(|n| n > 0) {
            let text = String::from_utf8_lossy(&bytes);
            line(text.trim_matches(['\r', '\n']).to_owned());
            bytes.clear();
        }
    })?;
    Ok(())
}

/// Lets a process that was created suspended run. The standard library does not hand out the
/// handle of its first thread, so the thread is looked up.
fn resume(process: u32) -> io::Result<()> {
    let mut entry = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    let mut resumed = false;
    // SAFETY: the handles are owned here, and `entry` carries its size.
    unsafe {
        let all = OwnedHandle::from_raw_handle(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)?.0);
        let mut more = Thread32First(raw(&all), &mut entry);
        while more.is_ok() {
            if entry.th32OwnerProcessID == process {
                let thread = OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID)?;
                let thread = OwnedHandle::from_raw_handle(thread.0);
                if ResumeThread(raw(&thread)) == u32::MAX {
                    return Err(io::Error::last_os_error());
                }
                resumed = true;
            }
            more = Thread32Next(raw(&all), &mut entry);
        }
    }
    if resumed {
        Ok(())
    } else {
        Err(io::Error::other("the new process has no thread"))
    }
}

/// Usually "C:\Windows\System32".
fn system_folder() -> io::Result<PathBuf> {
    let mut path = [0; 260];
    // SAFETY: the call writes no more than the slice holds.
    let length = unsafe { GetSystemDirectoryW(Some(&mut path)) } as usize;
    match path.get(..length) {
        Some(path) if length > 0 => Ok(OsString::from_wide(path).into()),
        _ => Err(io::Error::last_os_error()),
    }
}

fn ended_within(process: &OwnedHandle, limit: Duration) -> bool {
    // The largest value means "forever" to Windows.
    let limit = u32::try_from(limit.as_millis()).map_or(u32::MAX - 1, |ms| ms.min(u32::MAX - 1));
    // SAFETY: the handle is ours and open.
    unsafe { WaitForSingleObject(raw(process), limit) == WAIT_OBJECT_0 }
}

fn raw(handle: &OwnedHandle) -> HANDLE {
    HANDLE(handle.as_raw_handle())
}
