//! The English names of languages, for the lists of subtitles.

use windows::Win32::Globalization::{GetLocaleInfoEx, LOCALE_SENGLISHDISPLAYNAME};
use windows::core::{HSTRING, PCWSTR};

/// Languages that Windows does not know by the codes sites use, or knows by another name.
const OTHERS: &[(&str, &str)] = &[
    ("ab", "Abkhazian"),
    ("ay", "Aymara"),
    ("bbc", "Batak Toba"),
    ("crs", "Seychellois Creole"),
    ("fj", "Fijian"),
    ("gaa", "Ga"),
    ("hmn", "Hmong"),
    ("ht", "Haitian Creole"),
    ("in", "Indonesian"),
    ("iw", "Hebrew"),
    ("ji", "Yiddish"),
    ("jw", "Javanese"),
    ("kha", "Khasi"),
    ("kri", "Krio"),
    ("lua", "Luba-Lulua"),
    ("mo", "Romanian"),
    ("mul", "Several languages"),
    ("new", "Newari"),
    ("nso", "Northern Sotho"),
    ("ny", "Nyanja"),
    ("pam", "Pampanga"),
    ("sh", "Serbo-Croatian"),
    ("sm", "Samoan"),
    ("ss", "Swati"),
    ("st", "Southern Sotho"),
    ("tl", "Filipino"),
    ("tn", "Tswana"),
    ("ts", "Tsonga"),
    ("tum", "Tumbuka"),
    ("und", "Unknown language"),
    ("war", "Waray"),
    ("yue", "Cantonese"),
    ("zxx", "No language"),
];

/// "de-AT" becomes "German (Austria)", "en-orig" becomes "English (original)". What a site hangs on
/// a code to tell two tracks apart is left out. None: nobody knows this code.
pub fn language_name(code: &str) -> Option<String> {
    let code = code.replace('_', "-");
    if let Some(code) = code.strip_suffix("-orig") {
        return Some(format!("{} (original)", language_name(code)?));
    }
    // From the whole code down to its first part.
    let mut code = code.as_str();
    loop {
        let lower = code.to_ascii_lowercase();
        let other = OTHERS.iter().find(|(known, _)| *known == lower);
        let name = other.map(|(_, name)| (*name).to_owned());
        if let Some(name) = name.or_else(|| by_windows(code)) {
            return Some(name);
        }
        (code, _) = code.rsplit_once('-')?;
    }
}

fn by_windows(code: &str) -> Option<String> {
    if code.is_empty() {
        return None; // It would name the language of this computer.
    }
    let mut name = [0; 200];
    let code = HSTRING::from(code);
    // SAFETY: the text ends with a zero, and the call writes no more than the slice holds.
    let length = unsafe {
        GetLocaleInfoEx(
            PCWSTR(code.as_ptr()),
            LOCALE_SENGLISHDISPLAYNAME,
            Some(&mut name),
        )
    };
    let end = usize::try_from(length).ok()?.checked_sub(1)?;
    let name = String::from_utf16(name.get(..end)?).ok()?;
    // It makes up a name for every code that looks like one: "Unknown Locale (xx)".
    (!name.starts_with("Unknown ")).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::language_name;

    #[test]
    fn codes_of_sites_get_names() {
        for (code, name) in [
            ("en", "English"),
            ("en-orig", "English (original)"),
            ("de_AT", "German (Austria)"),
            ("zh-Hans", "Chinese (Simplified)"),
            ("iw", "Hebrew"),
            ("fr-4FRWk5BldbA", "French"),
            ("no-ur-dpJjj1U0", "Norwegian"),
        ] {
            assert_eq!(language_name(code).as_deref(), Some(name), "{code}");
        }
        for code in ["", "xx", "-", "live chat"] {
            assert_eq!(language_name(code), None, "{code}");
        }
    }
}
