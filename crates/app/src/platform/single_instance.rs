//! One running app per data folder.

use std::path::Path;

pub enum Instance {
    First(InstanceGuard),
    /// `called`: the first one has already been asked to come forward. It cannot
    /// be asked if it runs with other rights.
    Second {
        called: bool,
    },
}

pub use imp::{InstanceGuard, leaving};

pub fn claim_instance(data_dir: &Path) -> Instance {
    imp::claim(&lock_name(data_dir))
}

/// For when the first one cannot be asked to come forward.
pub fn say_already_running() {
    use windows::{
        Win32::UI::WindowsAndMessaging::{
            MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MessageBoxW,
        },
        core::HSTRING,
    };

    let text = "Blinksave is already running, but it doesn't answer. It may still be stopping \
                your downloads, or it runs as administrator. Close it if it has a \
                window, and open it again in a moment.";
    // SAFETY: both strings live until the call returns.
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            &HSTRING::from(crate::NAME),
            MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND,
        );
    }
}

/// The installer looks for `Local\Blinksave` to see whether the app runs, so
/// the usual folder has this exact name.
fn lock_name(data_dir: &Path) -> String {
    use std::hash::{DefaultHasher, Hash as _, Hasher as _};

    let usual = std::env::var_os("APPDATA").map(|folder| Path::new(&folder).join(crate::NAME));
    if Some(data_dir) == usual.as_deref() {
        return format!("Local\\{}", crate::NAME);
    }
    let full = std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    let mut hasher = DefaultHasher::new();
    full.to_string_lossy().to_lowercase().hash(&mut hasher);
    format!("Local\\{}-{:016x}", crate::NAME, hasher.finish())
}

mod imp {
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        thread::JoinHandle,
        time::{Duration, Instant},
    };

    use windows::{
        Win32::{
            Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0},
            System::Threading::{
                CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, ResetEvent,
                SetEvent, WaitForMultipleObjects, WaitForSingleObject,
            },
            UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow},
        },
        core::HSTRING,
    };

    use super::Instance;

    /// How long a new start waits for one that only has to finish its work.
    const PATIENCE: Duration = Duration::from_secs(10);

    /// Set while the first instance has no window any more. The handle as a
    /// number, 0 if this is not the first one.
    static LEAVING: AtomicUsize = AtomicUsize::new(0);

    /// The window is gone and the process ends as soon as its work is done.
    /// Whoever starts the app now has to wait for that.
    pub fn leaving() {
        let event = LEAVING.load(Ordering::SeqCst);
        if event != 0 {
            // SAFETY: `release` takes the handle out of here before it closes it, and both are
            // called on the thread of the window.
            let _ = unsafe { SetEvent(HANDLE(event as *mut _)) };
        }
    }

    /// Windows frees the names when the process ends, however it ends. Dropping this frees
    /// nothing, as the engine may still be writing then; only `release` does.
    pub struct InstanceGuard {
        mutex: HANDLE,
        show: Option<HANDLE>,
        leaving: Option<HANDLE>,
        /// The thread that waits for `show`, and the event that ends it.
        listener: Option<(HANDLE, JoinHandle<()>)>,
    }

    pub fn claim(name: &str) -> Instance {
        // SAFETY: plain calls with valid names. The handles are closed by `release` or live
        // until the end of the process.
        unsafe {
            // The event comes first: whoever finds the mutex taken also finds
            // the event, and a signal waits until the first one listens.
            let show_name = HSTRING::from(format!("{name}-show"));
            let show = CreateEventW(None, false, false, &show_name)
                .or_else(|_| OpenEventW(EVENT_MODIFY_STATE, false, &show_name))
                .ok();
            let leaving_name = HSTRING::from(format!("{name}-leaving"));
            let leaving = CreateEventW(None, true, false, &leaving_name).ok();
            let end = Instant::now() + PATIENCE;
            // An error is no proof that this is the first one: Windows refuses
            // the mutex of a copy that runs as administrator. Two copies must
            // never write the same queue.
            loop {
                let mutex = CreateMutexW(None, false, &HSTRING::from(name));
                let taken = GetLastError() == ERROR_ALREADY_EXISTS;
                if let Ok(mutex) = mutex {
                    if !taken {
                        if let Some(leaving) = leaving {
                            // Set by the one before.
                            let _ = ResetEvent(leaving);
                            LEAVING.store(leaving.0 as usize, Ordering::SeqCst);
                        }
                        return Instance::First(InstanceGuard {
                            mutex,
                            show,
                            leaving,
                            listener: None,
                        });
                    }
                    // Else this handle would keep the name when the other is gone.
                    let _ = CloseHandle(mutex);
                }
                if !leaving.is_some_and(|event| WaitForSingleObject(event, 0) == WAIT_OBJECT_0) {
                    break;
                }
                // It has no window to bring to the front.
                if Instant::now() > end {
                    return Instance::Second { called: false };
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            // Only the process the user has just started may hand over the
            // right to come to the front.
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            let called = show.is_some_and(|show| SetEvent(show).is_ok());
            Instance::Second { called }
        }
    }

    impl InstanceGuard {
        /// Calls `f` on a thread of its own each time the app is started again.
        pub fn on_signal(&mut self, f: impl Fn() + Send + 'static) {
            let Some(show) = self.show.filter(|_| self.listener.is_none()) else {
                return;
            };
            // SAFETY: a plain call; `release` closes the handle.
            let Ok(stop) = (unsafe { CreateEventW(None, true, false, None) }) else {
                return;
            };
            let (first, second) = (stop.0 as usize, show.0 as usize);
            let thread = std::thread::spawn(move || {
                let events = [HANDLE(first as *mut _), HANDLE(second as *mut _)];
                // SAFETY: `release` closes the handles only after this thread has ended.
                // The lower number wins if both are set.
                while unsafe { WaitForMultipleObjects(&events, false, INFINITE) }.0
                    == WAIT_OBJECT_0.0 + 1
                {
                    f();
                }
            });
            self.listener = Some((stop, thread));
        }

        /// Gives the name up while the process goes on, so that the next version can start.
        /// Call it on the thread of the window.
        pub fn release(self) {
            LEAVING.store(0, Ordering::SeqCst);
            // SAFETY: each handle is closed once, and nothing waits for one any more.
            unsafe {
                if let Some((stop, thread)) = self.listener {
                    let _ = SetEvent(stop);
                    let _ = thread.join();
                    let _ = CloseHandle(stop);
                }
                for handle in [self.show, self.leaving].into_iter().flatten() {
                    let _ = CloseHandle(handle);
                }
                let _ = CloseHandle(self.mutex);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{process::Command, sync::mpsc, time::Duration};

    use super::*;

    /// Set for a second process: the folder that it shall claim.
    const DIR: &str = "BLINKSAVE_TEST_INSTANCE";

    /// What another process gets that starts now.
    fn another_start(dir: &Path) -> String {
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["a_released_name_is_free", "--nocapture"])
            .env(DIR, dir)
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&out.stdout).into_owned();
        let says = out.lines().find(|line| line.starts_with("got "));
        says.unwrap_or_else(|| panic!("no answer in {out}")).into()
    }

    #[test]
    fn a_released_name_is_free() {
        if let Some(dir) = std::env::var_os(DIR) {
            let got = match claim_instance(Path::new(&dir)) {
                Instance::First(_) => "first",
                Instance::Second { called: true } => "second, called the first",
                Instance::Second { called: false } => "second",
            };
            return println!("\ngot {got}");
        }
        let dir = std::env::temp_dir().join(format!("blinksave-{}", std::process::id()));
        let Instance::First(mut guard) = claim_instance(&dir) else {
            panic!("nobody else has this name");
        };
        let (send, called) = mpsc::channel();
        guard.on_signal(move || send.send(()).unwrap());
        assert_eq!(another_start(&dir), "got second, called the first");
        called.recv_timeout(Duration::from_secs(10)).unwrap();

        guard.release();
        assert_eq!(another_start(&dir), "got first");
    }
}
