//! Lets the app sleep while nothing happens.
//!
//! On Windows a GPUI thread waits for every refresh of the screen in
//! `DwmFlush` and then has every window painted, also when there is nothing
//! to draw and also when the window is minimised. At 165 Hz that is 1 to 2 %
//! of a core. GPUI has no setting for it, so the program brings its own
//! `DwmFlush`, which holds that thread back until the window thread has done
//! something that can lead to a frame: handled a message, or drawn (which is
//! how animations go on). Its own `GetMessageW` tells when that is.

pub(super) use windows_only::next_refresh;
pub use windows_only::{frame_drawn, gesture_goes_on, rest_when_idle};

mod windows_only {
    use std::{
        sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError},
        time::{Duration, Instant},
    };

    use gpui::TouchPhase;
    use windows::{
        Win32::{
            Foundation::{HWND, LPARAM, LRESULT, WPARAM},
            System::{
                LibraryLoader::{GetProcAddress, LoadLibraryW},
                Threading::GetCurrentThreadId,
            },
            UI::WindowsAndMessaging::{
                CWPRETSTRUCT, CallNextHookEx, DM_POINTERHITTEST, MSG, SetWindowsHookExW,
                WH_CALLWNDPROCRET, WM_PAINT,
            },
        },
        core::{BOOL, HRESULT, PCSTR, PCWSTR, s, w},
    };

    use crate::platform::hands::{NEW_CURSOR, show_at_once};

    /// How long frames go on after the last sign of life. GPUI draws a window
    /// in the background every 33 ms, so an animation there has to fit in.
    const GRACE: Duration = Duration::from_millis(50);

    /// The longest sleep. If something ever changes unnoticed, it shows this
    /// much later.
    const LONGEST: Duration = Duration::from_millis(100);

    /// How long frames go on after the last movement of fingers on a touchpad.
    /// No message tells of these movements: GPUI asks for them when it paints.
    /// Fingers that lie still for longer are noticed after `LONGEST`.
    const GESTURE: Duration = Duration::from_secs(3);

    /// What the window thread is doing.
    struct Life {
        /// The thread of the windows. Without one, frames never stop.
        thread: Option<u32>,
        /// It is handling a message other than an idle paint.
        busy: bool,
        /// When it was last seen doing something.
        last: Option<Instant>,
        /// Fingers are on the touchpad, probably until then.
        gesture_until: Option<Instant>,
    }

    impl Life {
        fn wants_frames(&self, now: Instant) -> bool {
            self.thread.is_none()
                || self.busy
                || self.gesture_until.is_some_and(|until| now < until)
                || self
                    .last
                    .is_some_and(|last| now.saturating_duration_since(last) < GRACE)
        }
    }

    /// Holds the thread of the frames back while the other one rests.
    struct Rest {
        life: Mutex<Life>,
        stirred: Condvar,
    }

    impl Rest {
        const fn new() -> Self {
            Self {
                life: Mutex::new(Life {
                    thread: None,
                    busy: false,
                    last: None,
                    gesture_until: None,
                }),
                stirred: Condvar::new(),
            }
        }

        fn life(&self) -> MutexGuard<'_, Life> {
            self.life.lock().unwrap_or_else(PoisonError::into_inner)
        }

        fn stir(&self, busy: bool) {
            let mut life = self.life();
            life.busy = busy;
            life.last = Some(Instant::now());
            drop(life);
            self.stirred.notify_all();
        }

        /// Fingers came down on the touchpad, moved, or left it.
        fn gesture(&self, goes_on: bool) {
            self.life().gesture_until = goes_on.then(|| Instant::now() + GESTURE);
            self.stirred.notify_all();
        }

        /// Sleeps until a frame is wanted, or for `longest`. `None` if one is
        /// wanted already, else whether that ended the sleep.
        fn sleep(&self, longest: Duration) -> Option<bool> {
            let life = self.life();
            if life.wants_frames(Instant::now()) {
                return None;
            }
            let (_life, slept) = self
                .stirred
                .wait_timeout_while(life, longest, |life| !life.wants_frames(Instant::now()))
                .unwrap_or_else(PoisonError::into_inner);
            Some(!slept.timed_out())
        }
    }

    static REST: Rest = Rest::new();

    /// Call this once, on the thread of the windows.
    pub fn rest_when_idle() {
        // SAFETY: the hook is only for this thread and lives as long as it.
        let hook = unsafe {
            let thread = GetCurrentThreadId();
            SetWindowsHookExW(WH_CALLWNDPROCRET, Some(sent_message), None, thread).map(|_| thread)
        };
        if let Ok(thread) = hook {
            REST.life().thread = Some(thread);
            REST.stir(true);
        }
    }

    /// Call this whenever a window renders: the next frame may be wanted too.
    pub fn frame_drawn() {
        // The paint ends at the next `GetMessageW`.
        REST.stir(true);
    }

    /// Call this for every part of a touchpad gesture.
    pub fn gesture_goes_on(phase: TouchPhase) {
        REST.gesture(phase != TouchPhase::Ended);
    }

    /// Messages that are sent, not posted, never come out of `GetMessageW`.
    unsafe extern "system" fn sent_message(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
        let busy = REST.life().busy;
        REST.stir(busy);
        // SAFETY: Windows gives this hook such a struct with every `code` from 0.
        if code >= 0 && unsafe { (*(l.0 as *const CWPRETSTRUCT)).message } == DM_POINTERHITTEST {
            REST.gesture(true);
        }
        // SAFETY: passes on exactly what came.
        unsafe { CallNextHookEx(None, code, w, l) }
    }

    type DwmFlush = unsafe extern "system" fn() -> HRESULT;
    type GetMessageW = unsafe extern "system" fn(*mut MSG, HWND, u32, u32) -> BOOL;

    // The linker takes these in place of the entries of dwmapi.dll and
    // user32.dll, for the whole program.
    #[unsafe(no_mangle)]
    #[allow(non_upper_case_globals)]
    static __imp_DwmFlush: DwmFlush = wait_for_refresh;
    #[unsafe(no_mangle)]
    #[allow(non_upper_case_globals)]
    static __imp_GetMessageW: GetMessageW = next_message;

    fn system_function(library: PCWSTR, name: PCSTR) -> unsafe extern "system" fn() -> isize {
        // SAFETY: both libraries belong to Windows and stay loaded.
        unsafe { LoadLibraryW(library).map(|library| GetProcAddress(library, name)) }
            .ok()
            .flatten()
            .expect("Windows has this function")
    }

    unsafe extern "system" fn wait_for_refresh() -> HRESULT {
        if REST.sleep(LONGEST).is_some() {
            // Whatever ended the sleep, the frame should come at once.
            return HRESULT(0);
        }
        next_refresh()
    }

    /// Waits for the next refresh of the screen, also while the window rests.
    pub fn next_refresh() -> HRESULT {
        static REAL: OnceLock<DwmFlush> = OnceLock::new();
        // SAFETY: the type is that of DwmFlush.
        unsafe {
            REAL.get_or_init(|| {
                std::mem::transmute(system_function(w!("dwmapi.dll"), s!("DwmFlush")))
            })()
        }
    }

    unsafe extern "system" fn next_message(
        message: *mut MSG,
        window: HWND,
        first: u32,
        last: u32,
    ) -> BOOL {
        static REAL: OnceLock<GetMessageW> = OnceLock::new();
        // SAFETY: the type is that of GetMessageW, and the arguments are those
        // of the caller.
        unsafe {
            let real = REAL.get_or_init(|| {
                std::mem::transmute(system_function(w!("user32.dll"), s!("GetMessageW")))
            });
            if REST.life().thread != Some(GetCurrentThreadId()) {
                return real(message, window, first, last);
            }
            if REST.life().busy {
                REST.stir(false);
            }
            let got = real(message, window, first, last);
            if got.0 > 0 && (*message).message != WM_PAINT {
                REST.stir(true);
                if (*message).message == DM_POINTERHITTEST {
                    REST.gesture(true);
                }
                if (*message).message == NEW_CURSOR {
                    show_at_once((*message).hwnd, (*message).lParam);
                }
            }
            got
        }
    }
}
