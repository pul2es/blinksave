//! The language that Windows speaks.

use windows::Win32::Globalization::{GetUserDefaultUILanguage, LCIDToLocaleName, MAX_LOCALE_NAME};

/// Its code without a country, such as "de".
pub fn language() -> Option<String> {
    let mut name = [0u16; MAX_LOCALE_NAME as usize];
    // SAFETY: the buffer is there for the whole call, which knows its length.
    let length = unsafe {
        let language = u32::from(GetUserDefaultUILanguage());
        LCIDToLocaleName(language, Some(&mut name), 0)
    };
    // The length counts the zero at the end.
    let length = usize::try_from(length).ok()?.checked_sub(1)?;
    let name = String::from_utf16(&name[..length]).ok()?;
    let main = name.split('-').next()?;
    (!main.is_empty()).then(|| main.to_lowercase())
}
