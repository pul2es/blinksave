//! For a drag of files that the app itself has begun, and during which it takes
//! the messages of this thread in place of the loop in `platform.rs`. The drag
//! is in `crates/app/src/platform/drag_out`.

use std::cell::Cell;

use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        DispatchMessageW, GetClassNameW, MSG, TranslateMessage, WM_KEYDOWN, WM_SYSKEYDOWN,
    },
};

use crate::{WINDOW_CLASS_NAME, window_from_hwnd};

thread_local! {
    static KEPT: Cell<bool> = const { Cell::new(false) };
}

/// While it is kept, the mouse and the keyboard are for the drag, and GPUI takes
/// neither out of the queue.
pub fn keep_input_for_drag(keep: bool) {
    KEPT.set(keep);
}

pub fn input_is_kept_for_drag() -> bool {
    KEPT.get()
}

/// Handles a message like the loop of the app does: the windows hear of a key
/// that goes down only in this way.
pub fn handle_message(message: &MSG) {
    let is_key = matches!(message.message, WM_KEYDOWN | WM_SYSKEYDOWN);
    if is_key && is_window(message.hwnd) {
        let handled = window_from_hwnd(message.hwnd)
            .and_then(|window| window.handle_keydown_msg(message.wParam, message.lParam));
        if handled == Some(0) {
            return;
        }
    }
    // SAFETY: the message came out of the queue of this thread.
    unsafe {
        let _ = TranslateMessage(message);
        DispatchMessageW(message);
    }
}

/// Only the windows of GPUI have what `window_from_hwnd` looks for.
fn is_window(window: HWND) -> bool {
    let mut name = [0; 32];
    // SAFETY: a plain call. A window that is gone has no name.
    let length = unsafe { GetClassNameW(window, &mut name) } as usize;
    // SAFETY: the name lives as long as the program.
    name[..length] == *unsafe { WINDOW_CLASS_NAME.as_wide() }
}
