//! Keeps the window alive during a drag. The loop of `DoDragDrop` takes only
//! what it needs from the queue, the mouse and the keyboard, so neither frames
//! nor tasks of GPUI would run until the drag is over.
//!
//! What another thread sends, and does not post, reaches the thread of the
//! window in every loop, also in that of a call to a target that takes its
//! time. So a thread sends a tick for each refresh of the screen, and with
//! each the window takes what waits for it.

use std::{
    cell::Cell,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, HHOOK, MSG, PM_REMOVE, PeekMessageW, PostQuitMessage,
        SendNotifyMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
        WH_CALLWNDPROC, WH_CALLWNDPROCRET, WM_KEYFIRST, WM_KEYLAST, WM_MOUSEFIRST, WM_MOUSELAST,
        WM_QUIT,
    },
};

use super::refresh;

/// Ticks come until this goes.
pub struct Pump {
    signs: Arc<Signs>,
    hooks: Vec<HHOOK>,
}

#[derive(Default)]
struct Signs {
    over: AtomicBool,
    /// A tick is on its way. While the window is busy they do not pile up.
    sent: AtomicBool,
}

thread_local! {
    static SIGNS: Cell<Option<Arc<Signs>>> = const { Cell::new(None) };
    static QUITS: Cell<bool> = const { Cell::new(false) };
    /// So many sent messages are being handled, each inside of the one before.
    static DEPTH: Cell<usize> = const { Cell::new(0) };
}

impl Pump {
    /// `window` gets the message `tick`, and has to call [`take_messages`].
    pub fn start(window: HWND, tick: u32) -> Self {
        let signs = Arc::<Signs>::default();
        SIGNS.set(Some(signs.clone()));
        QUITS.set(false);
        DEPTH.set(0);
        let window = window.0 as usize;
        let ticking = signs.clone();
        let send = move || {
            while !ticking.over.load(Ordering::Relaxed) {
                if !ticking.sent.swap(true, Ordering::Relaxed) {
                    let window = HWND(window as _);
                    // SAFETY: a plain call. The window stays until the end.
                    let _ = unsafe { SendNotifyMessageW(window, tick, WPARAM(0), LPARAM(0)) };
                }
                refresh();
            }
        };
        // Without it the window only stands still.
        let _ = thread::Builder::new().name("drag pump".into()).spawn(send);
        // SAFETY: the hooks are only for this thread, and go before it does.
        let hooks = unsafe {
            let thread = GetCurrentThreadId();
            [
                SetWindowsHookExW(WH_CALLWNDPROC, Some(goes_in), None, thread),
                SetWindowsHookExW(WH_CALLWNDPROCRET, Some(comes_out), None, thread),
            ]
        };
        Self {
            signs,
            hooks: hooks.into_iter().flatten().collect(),
        }
    }
}

impl Drop for Pump {
    fn drop(&mut self) {
        self.signs.over.store(true, Ordering::Relaxed);
        for hook in self.hooks.drain(..) {
            // SAFETY: each is taken out once.
            let _ = unsafe { UnhookWindowsHookEx(hook) };
        }
    }
}

unsafe extern "system" fn goes_in(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    DEPTH.set(DEPTH.get() + 1);
    // SAFETY: passes on exactly what came.
    unsafe { CallNextHookEx(None, code, w, l) }
}

unsafe extern "system" fn comes_out(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    DEPTH.set(DEPTH.get().saturating_sub(1));
    // SAFETY: as above.
    unsafe { CallNextHookEx(None, code, w, l) }
}

/// The app is to end, so the drag has to.
pub fn quits() -> bool {
    QUITS.get()
}

/// Does what waits for the windows of this thread, except for the mouse and the
/// keyboard: those are for the drag.
pub fn take_messages() {
    /// How many at most, so that the drag gets its turn as well.
    const MANY: usize = 32;
    // A tick can come while a window handles something, here or in a message
    // that was sent to it, and GPUI may be borrowed then. The tick itself is one
    // such message.
    let Some(signs) = SIGNS.take() else { return };
    if DEPTH.get() > 1 {
        signs.sent.store(false, Ordering::Relaxed);
        SIGNS.set(Some(signs));
        return;
    }
    let others = [
        (1, WM_KEYFIRST - 1),
        (WM_KEYLAST + 1, WM_MOUSEFIRST - 1),
        (WM_MOUSELAST + 1, u32::MAX),
    ];
    'all: for (first, last) in others {
        for _ in 0..MANY {
            let mut message = MSG::default();
            // SAFETY: the same as in every loop of messages.
            unsafe {
                if !PeekMessageW(&mut message, None, first, last, PM_REMOVE).as_bool() {
                    break;
                }
                if message.message == WM_QUIT {
                    // It is for the loop of the app.
                    QUITS.set(true);
                    PostQuitMessage(message.wParam.0 as i32);
                    break 'all;
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
    signs.sent.store(false, Ordering::Relaxed);
    if !signs.over.load(Ordering::Relaxed) {
        SIGNS.set(Some(signs));
    }
}
