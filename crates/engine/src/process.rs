//! A child process that cannot leave anything behind: it and everything it starts live in a
//! Windows job object that ends with it.

mod spawn;

use std::ffi::{OsStr, OsString};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::JobObjects::{
    CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicProcessIdList,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject,
};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    WaitForSingleObject,
};
use windows::core::{BOOL, PCWSTR};

use self::spawn::{Spawned, spawn};

/// How long a leftover child may hold a pipe after the process itself has ended.
const LEFTOVER: Duration = Duration::from_secs(2);
/// How long `stop` waits for Windows to finish ending the tree.
const ENDING: Duration = Duration::from_secs(2);

/// One line of output, without its line break. It has no `Debug`: a `-J` line holds cookies.
pub enum Line {
    Out(String),
    Err(String),
}

/// How much of the processor a program gets while others want it too.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    Normal,
    /// Less than the programs that the user works with.
    Low,
}

/// A running program. Dropping it ends the program and everything it started.
pub struct Child {
    process: OwnedHandle,
    job: Job,
    pipes: Arc<Pipes>,
}

impl Child {
    /// `lines` is called from two threads, one for each pipe. `env` holds variables that the
    /// program gets besides those of the app.
    pub fn start(
        exe: &Path,
        args: &[OsString],
        env: &[(&str, &OsStr)],
        lines: impl Fn(Line) + Send + Sync + 'static,
    ) -> io::Result<Child> {
        Child::start_at(Priority::Normal, exe, args, env, None, lines)
    }

    /// `input` is what the program can read. Without one it finds nothing there.
    pub fn start_at(
        priority: Priority,
        exe: &Path,
        args: &[OsString],
        env: &[(&str, &OsStr)],
        input: Option<Arc<str>>,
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
        // Windows looks for a bare name in both. yt-dlp asks for helpers such as rtmpdump, and would
        // find a program that lies there by chance or by intent.
        let mut env = env.to_vec();
        env.push(("PATH", system.as_os_str()));
        let Spawned {
            process,
            input: to,
            out,
            err,
        } = spawn(
            exe,
            args,
            &env,
            &system,
            raw(&job.0),
            priority,
            input.is_some(),
        )?;

        // From here on an early return drops the job, which ends the process.
        if let Some((mut to, text)) = to.zip(input) {
            // Fails when the program ends before it has read all, which is its own matter.
            let write = move || drop(to.write_all(text.as_bytes()));
            thread::Builder::new()
                .name("child-in".into())
                .spawn(write)?;
        }
        let pipes = Arc::new(Pipes::default());
        let lines = Arc::new(lines);
        let out_lines = lines.clone();
        read_pipe("child-out", out, pipes.hold(), move |text| {
            out_lines(Line::Out(text))
        })?;
        read_pipe("child-err", err, pipes.hold(), move |text| {
            lines(Line::Err(text))
        })?;
        Ok(Child {
            process,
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
