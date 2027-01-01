//! Asks about the clipboard without taking anything out of it.

use windows::Win32::System::{
    DataExchange::{GetClipboardSequenceNumber, IsClipboardFormatAvailable},
    Ole::CF_UNICODETEXT,
};

/// Another number for everything that was copied. None: there is no text, so nothing has to be
/// read. A picture there can be very large.
pub fn copied_text() -> Option<u32> {
    // SAFETY: neither opens the clipboard, and nothing is passed but a number.
    unsafe {
        IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT.0)).ok()?;
        Some(GetClipboardSequenceNumber())
    }
}
