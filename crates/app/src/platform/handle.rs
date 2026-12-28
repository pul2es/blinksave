//! The window as Windows knows it.

use gpui::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        ASFW_ANY, AllowSetForegroundWindow, GetForegroundWindow, MB_ICONERROR, MB_OK,
        MB_SETFOREGROUND, MessageBoxW, SW_HIDE, ShowWindow,
    },
};
use windows::core::HSTRING;

pub fn handle_of(window: &Window) -> Option<HWND> {
    // GPUI has a method of the same name.
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(HWND(handle.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// Asked of Windows itself: for GPUI a window can be active that is not in front.
pub fn is_in_front(window: &Window) -> bool {
    // SAFETY: a plain call.
    let front = unsafe { GetForegroundWindow() };
    handle_of(window) == Some(front)
}

/// Takes the window off the screen, and lets the next program come to the front in its place.
/// It sends messages to the window, so nothing of GPUI may be borrowed.
pub fn give_way(window: HWND) {
    // SAFETY: plain calls; a window that is gone makes the second one fail.
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let _ = ShowWindow(window, SW_HIDE);
    }
}

/// A last word, when there is no window any more.
pub fn say(text: &str) {
    // SAFETY: both strings live until the call returns.
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            &HSTRING::from(crate::NAME),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        );
    }
}
