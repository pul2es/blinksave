//! Sizes, times and formats in words, the same in every tab.

use blinksave_engine::ytdlp::{Choice, Container, Kind, SubChoice};

/// Between two parts of a line.
pub const DOT: &str = "  ·  ";

const MB: f64 = 1e6;
const GB: f64 = 1e9;
/// From here on it would read 1000 MB.
const LARGE: f64 = 999.5 * MB;

/// "298 MB", "1.5 GB".
pub fn size(bytes: u64) -> String {
    let bytes = bytes as f64;
    if bytes >= LARGE {
        format!("{:.1} GB", bytes / GB)
    } else if bytes > 0. && bytes < 0.95 * MB {
        // Never "0.0 MB", as something is there.
        format!("{:.1} MB", (bytes / MB).max(0.1))
    } else {
        format!("{:.0} MB", bytes / MB)
    }
}

/// "227 of 540 MB", "0.3 of 1.5 GB".
pub fn size_of(done: u64, total: u64) -> String {
    let (part, whole) = (done as f64, total as f64);
    if whole >= LARGE {
        return format!("{:.1} of {:.1} GB", part / GB, whole / GB);
    }
    // The same number of places on both sides.
    if whole < 9.95 * MB {
        return format!("{:.1} of {:.1} MB", part / MB, whole / MB);
    }
    format!("{:.0} of {:.0} MB", part / MB, whole / MB)
}

/// "8.4 MB/s", "120 KB/s".
pub fn speed(bytes: f64) -> String {
    if bytes < 0.95 * MB {
        format!("{:.0} KB/s", bytes / 1e3)
    } else {
        format!("{:.1} MB/s", bytes / MB)
    }
}

/// "38 s left", "9 min left", "3 h left".
pub fn time_left(seconds: f64) -> String {
    if seconds >= 90. * 60. {
        format!("{:.0} h left", seconds / 3600.)
    } else if seconds > 90. {
        format!("{:.0} min left", seconds / 60.)
    } else if seconds > 60. {
        format!("{:.0} s left", (seconds / 5.).ceil() * 5.)
    } else {
        format!("{:.0} s left", seconds.ceil().max(1.))
    }
}

/// "9:56", "1:02:03".
pub fn length(seconds: u64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

pub fn container(container: Container) -> &'static str {
    match container {
        Container::Mp4 => "MP4",
        Container::Mkv => "MKV",
        Container::Webm => "WebM",
        Container::M4a => "M4A",
        Container::Mp3 => "MP3",
        Container::Opus => "Opus",
        Container::Original => "As it is",
    }
}

/// "1080p", or "Best" where the height is not known.
pub fn quality(height: Option<u32>) -> String {
    height.map_or_else(|| "Best".into(), |height| format!("{height}p"))
}

/// "1080p MP4", or "M4A" for sound only. `height` is that of the picture.
pub fn what(choice: &Choice, height: Option<u32>) -> String {
    let format = container(choice.container);
    match choice.kind {
        Kind::Audio => format.into(),
        Kind::Video => format!("{} {format}", quality(height)),
    }
}

/// The same for a file that is there: its ending says what it is.
pub fn what_file(choice: &Choice, file: &std::path::Path) -> String {
    let ending = file.extension().unwrap_or_default().to_string_lossy();
    let format = match ending.to_lowercase().as_str() {
        // Written as in the menus.
        "webm" => "WebM".into(),
        "opus" => "Opus".into(),
        other => other.to_uppercase(),
    };
    match (choice.kind, choice.height) {
        (Kind::Video, Some(height)) => format!("{height}p {format}").trim_end().into(),
        _ => format,
    }
}

/// "example.com" of an address, for a link that was not read yet.
pub fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    // A name and password before it are nobody's business.
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    host.strip_prefix("www.").unwrap_or(host)
}

/// "Subtitles", "English" or "2 languages".
pub fn subtitles(subs: &[SubChoice]) -> String {
    match subs {
        [] => "Subtitles".into(),
        [one] => language(&one.lang),
        more => format!("{} languages", more.len()),
    }
}

/// The name of a language by its code, such as "en" or "pt-BR".
pub fn language(code: &str) -> String {
    let (main, rest) = match code.split_once(['-', '_']) {
        Some((main, rest)) => (main, Some(rest)),
        None => (code, None),
    };
    let main = main.to_lowercase();
    let Some((_, name)) = LANGUAGES.iter().find(|(known, _)| *known == main) else {
        return code.into();
    };
    match rest {
        Some("orig") => format!("{name} (original)"),
        Some("Hans") => format!("{name} (simplified)"),
        Some("Hant") => format!("{name} (traditional)"),
        // A country. YouTube also puts the id of a sound track there, which says nothing.
        Some(rest) if rest.len() <= 4 => format!("{name} ({rest})"),
        Some(_) | None => (*name).into(),
    }
}

const LANGUAGES: &[(&str, &str)] = &[
    ("af", "Afrikaans"),
    ("am", "Amharic"),
    ("ar", "Arabic"),
    ("az", "Azerbaijani"),
    ("be", "Belarusian"),
    ("bg", "Bulgarian"),
    ("bn", "Bengali"),
    ("bs", "Bosnian"),
    ("ca", "Catalan"),
    ("cs", "Czech"),
    ("cy", "Welsh"),
    ("da", "Danish"),
    ("de", "German"),
    ("el", "Greek"),
    ("en", "English"),
    ("eo", "Esperanto"),
    ("es", "Spanish"),
    ("et", "Estonian"),
    ("eu", "Basque"),
    ("fa", "Persian"),
    ("fi", "Finnish"),
    ("fil", "Filipino"),
    ("fr", "French"),
    ("ga", "Irish"),
    ("gl", "Galician"),
    ("gu", "Gujarati"),
    ("he", "Hebrew"),
    ("hi", "Hindi"),
    ("hr", "Croatian"),
    ("hu", "Hungarian"),
    ("hy", "Armenian"),
    ("id", "Indonesian"),
    ("is", "Icelandic"),
    ("it", "Italian"),
    ("iw", "Hebrew"),
    ("ja", "Japanese"),
    ("ka", "Georgian"),
    ("kk", "Kazakh"),
    ("km", "Khmer"),
    ("kn", "Kannada"),
    ("ko", "Korean"),
    ("ky", "Kyrgyz"),
    ("la", "Latin"),
    ("lo", "Lao"),
    ("lt", "Lithuanian"),
    ("lv", "Latvian"),
    ("mk", "Macedonian"),
    ("ml", "Malayalam"),
    ("mn", "Mongolian"),
    ("mr", "Marathi"),
    ("ms", "Malay"),
    ("my", "Burmese"),
    ("nb", "Norwegian"),
    ("ne", "Nepali"),
    ("nl", "Dutch"),
    ("nn", "Norwegian Nynorsk"),
    ("no", "Norwegian"),
    ("pa", "Punjabi"),
    ("pl", "Polish"),
    ("ps", "Pashto"),
    ("pt", "Portuguese"),
    ("ro", "Romanian"),
    ("ru", "Russian"),
    ("si", "Sinhala"),
    ("sk", "Slovak"),
    ("sl", "Slovenian"),
    ("so", "Somali"),
    ("sq", "Albanian"),
    ("sr", "Serbian"),
    ("sv", "Swedish"),
    ("sw", "Swahili"),
    ("ta", "Tamil"),
    ("te", "Telugu"),
    ("tg", "Tajik"),
    ("th", "Thai"),
    ("tk", "Turkmen"),
    ("tr", "Turkish"),
    ("tt", "Tatar"),
    ("ug", "Uyghur"),
    ("uk", "Ukrainian"),
    ("ur", "Urdu"),
    ("uz", "Uzbek"),
    ("vi", "Vietnamese"),
    ("zh", "Chinese"),
    ("zu", "Zulu"),
];
