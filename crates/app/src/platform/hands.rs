//! The open and the closed hand for dragging.
//!
//! Windows has no such cursors, and GPUI shows an arrow in their place. So
//! the window asks for two others, which nothing else in the app uses, and
//! the program gives GPUI its hands when it loads those. Like in `rest.rs`,
//! the linker takes this `LoadImageW` for that of Windows.
//!
//! GPUI also shows a new cursor only when the mouse moves the next time, and
//! not at all while a button is down, as Windows does not ask for a cursor
//! then. [`show_at_once`] does both.

use std::sync::OnceLock;

use windows::{
    Win32::{
        Foundation::{HANDLE, HINSTANCE, HWND, LPARAM, POINT},
        System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW},
        UI::{
            Input::KeyboardAndMouse::GetCapture,
            WindowsAndMessaging::{
                GDI_IMAGE_TYPE, GetClassNameW, GetCursor, GetCursorPos, HCURSOR, HTCLIENT,
                IDC_CROSS, IDC_SIZENESW, IMAGE_CURSOR, IMAGE_FLAGS, SendMessageW, SetCursor,
                WM_NCHITTEST, WM_USER, WindowFromPoint,
            },
        },
    },
    core::{PCWSTR, s, w},
};

type LoadImageW =
    unsafe extern "system" fn(HINSTANCE, PCWSTR, GDI_IMAGE_TYPE, i32, i32, IMAGE_FLAGS) -> HANDLE;

#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
static __imp_LoadImageW: LoadImageW = load_image;

/// The hands in `app.rc`.
const OPEN: PCWSTR = PCWSTR(2 as _);
const CLOSED: PCWSTR = PCWSTR(3 as _);

unsafe extern "system" fn load_image(
    module: HINSTANCE,
    name: PCWSTR,
    kind: GDI_IMAGE_TYPE,
    width: i32,
    height: i32,
    flags: IMAGE_FLAGS,
) -> HANDLE {
    static REAL: OnceLock<LoadImageW> = OnceLock::new();
    // SAFETY: user32.dll stays loaded, the type is that of LoadImageW, and the
    // arguments are those of the caller or name a cursor of this program.
    unsafe {
        let real = REAL.get_or_init(|| {
            let library = LoadLibraryW(w!("user32.dll")).expect("Windows has this library");
            let real = GetProcAddress(library, s!("LoadImageW"));
            std::mem::transmute(real.expect("Windows has this function"))
        });
        let hand = match name {
            IDC_CROSS => Some(OPEN),
            IDC_SIZENESW => Some(CLOSED),
            _ => None,
        };
        if let Some(hand) = hand.filter(|_| module.is_invalid() && kind == IMAGE_CURSOR)
            && let Ok(program) = GetModuleHandleW(None)
        {
            let hand = real(program.into(), hand, kind, width, height, flags);
            if !hand.is_invalid() {
                return hand;
            }
        }
        real(module, name, kind, width, height, flags)
    }
}

/// The message by which GPUI tells its windows of a new cursor.
pub const NEW_CURSOR: u32 = WM_USER + 1;

/// Shows the cursor of a [`NEW_CURSOR`] message without waiting for the mouse.
/// Call it on the thread of the window.
pub fn show_at_once(window: HWND, cursor: LPARAM) {
    // SAFETY: only asks about windows, and sets a cursor that GPUI has loaded:
    // no other windows than its own have that class.
    unsafe {
        let mut class = [0; 32];
        let length = GetClassNameW(window, &mut class) as usize;
        // It is hidden while one types, until the mouse moves.
        if class[..length] != *w!("Zed::Window").as_wide()
            || cursor.0 == 0
            || GetCursor().is_invalid()
        {
            return;
        }
        if GetCapture() != window {
            let mut at = POINT::default();
            if GetCursorPos(&mut at).is_err() || WindowFromPoint(at) != window {
                return;
            }
            // Not on the borders, which have cursors of their own.
            let at = LPARAM(((at.y as i16 as isize) << 16) | (at.x as u16 as isize));
            if SendMessageW(window, WM_NCHITTEST, None, Some(at)).0 != HTCLIENT as isize {
                return;
            }
        }
        SetCursor(Some(HCURSOR(cursor.0 as _)));
    }
}
