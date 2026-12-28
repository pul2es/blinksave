//! The names of saved files.

use std::sync::LazyLock;

use regex::Regex;

const LONGEST_ID: usize = 48;
/// The usual " (2)" or "-2", in UTF-16 units.
pub(super) const NUMBER: usize = 4;

/// How a file is called.
#[derive(Clone, Copy)]
pub(crate) enum Naming<'a> {
    /// "My film [id]", then "My film [id] (2)".
    Full { title: &'a str, id: &'a str },
    /// "My-film", then "My-film-2". Simple names are safest for other programs.
    Simple { title: &'a str },
}

impl Naming<'_> {
    /// The name without number and ending, at most `room` units long.
    pub(super) fn stem(self, room: usize) -> String {
        match self {
            Naming::Full { title, id } => full(title, id, room),
            Naming::Simple { title } => simple(title, room),
        }
    }

    pub(super) fn numbered(self, stem: &str, number: u32) -> String {
        match (self, number) {
            (_, 1) => stem.to_owned(),
            (Naming::Full { .. }, _) => format!("{stem} ({number})"),
            (Naming::Simple { .. }, _) => format!("{stem}-{number}"),
        }
    }

    /// With its dot. For the kind of a file, or the language of subtitles.
    pub(super) fn ending(self, text: &str) -> String {
        match self {
            Naming::Full { .. } => format!(".{}", clean(text)),
            Naming::Simple { .. } => format!(".{}", plain(text, LONGEST_ID)),
        }
    }
}

/// "title [id]", at most `room` units long.
fn full(title: &str, id: &str, room: usize) -> String {
    let id = clean(id);
    let id = match cut(&id, LONGEST_ID) {
        "" => String::new(),
        id => format!(" [{id}]"),
    };
    let title = clean(title);
    // One is kept back for the "_" below.
    let title = cut(&title, room.saturating_sub(units(&id) + 1));
    let title = if title.is_empty() { "video" } else { title };
    let stem = format!("{title}{id}");
    if is_reserved(&stem) {
        format!("_{stem}")
    } else {
        stem
    }
}

fn simple(title: &str, room: usize) -> String {
    let name = plain(title, room);
    if is_reserved(&name) {
        format!("video-{name}")
    } else {
        name
    }
}

/// The words of the text with "-" between them, at most `room` units long.
fn plain(text: &str, room: usize) -> String {
    static MARK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\p{M}").expect("the pattern is valid"));
    let words = words(text);
    let mut name = cut(&words, room);
    // A letter that would lose its marks goes too.
    while MARK.is_match(&words[name.len()..])
        && let Some((last, _)) = name.char_indices().next_back()
    {
        name = &name[..last];
    }
    match name.trim_end_matches(['-', '\u{200c}', '\u{200d}']) {
        "" => "video".into(),
        name => name.to_owned(),
    }
}

/// Leaves letters, digits and the marks that belong to them, of any script. An apostrophe inside a
/// word is dropped. A joiner there stays, since some scripts are written with it. Anything else is a
/// border between two words.
fn words(text: &str) -> String {
    // Many languages write a letter with an apostrophe, and keyboards have several for it. Unicode
    // counts some as letters. The variation sign of emoji would count as a mark, and some emoji
    // are letters by one of its lists, but not by the one used here.
    const APOSTROPHES: &str = r"'`\u{b4}\u{2b9}-\u{2bf}\u{2c8}\u{55a}\u{5f3}\u{2018}\u{2019}\u{201b}\u{2032}\u{2035}\u{a78b}\u{a78c}\u{ff07}";
    // Letters that nobody sees, and one that is drawn as an emoji.
    const NONE: &str = r"\u{115f}\u{1160}\u{3164}\u{ffa0}\u{2139}";
    static WORD: LazyLock<Regex> = LazyLock::new(|| {
        let letter = format!(r"[\p{{L}}\p{{Nd}}\p{{Nl}}--[{APOSTROPHES}{NONE}]]");
        let mark = r"[\p{Mn}\p{Mc}--[\u{fe00}-\u{fe0f}]]";
        let part = format!("{letter}(?:{letter}|{mark})*");
        Regex::new(&format!(
            r"{part}(?:(?:[{APOSTROPHES}]+|[\u{{200c}}\u{{200d}}]+){part})*"
        ))
        .expect("the pattern is valid")
    });
    static APOSTROPHE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!("[{APOSTROPHES}]")).expect("the pattern is valid"));
    let words: Vec<_> = WORD
        .find_iter(text)
        .map(|word| APOSTROPHE.replace_all(word.as_str(), ""))
        .collect();
    words.join("-")
}

/// Without what Windows does not allow in a name, and without signs that turn the direction of
/// writing, which can make an ending look like another one.
fn clean(text: &str) -> String {
    let turns = |c: char| matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let allowed = |c: char| match c {
        '"' => '\'',
        '<' | '>' | ':' | '/' | '\\' | '|' | '?' | '*' => '_',
        c if c.is_control() => ' ',
        c => c,
    };
    let text: String = text.chars().filter(|c| !turns(*c)).map(allowed).collect();
    let words: Vec<&str> = text.split_whitespace().collect();
    trimmed(&words.join(" ")).to_owned()
}

/// Windows drops dots and spaces at the end of a name.
fn trimmed(text: &str) -> &str {
    text.trim_start().trim_end_matches(['.', ' '])
}

/// The start of the text, at most `room` UTF-16 units long.
fn cut(text: &str, room: usize) -> &str {
    let mut used = 0;
    let end = text.char_indices().find_map(|(at, c)| {
        used += c.len_utf16();
        (used > room).then_some(at)
    });
    match end {
        None => text,
        // An emoji can be several characters with a joiner between them.
        Some(end) => trimmed(text[..end].trim_end_matches('\u{200d}')),
    }
}

pub(super) fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Names of devices, also with an ending behind them.
fn is_reserved(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or_default().trim_end();
    let base = base.to_ascii_uppercase();
    let numbered = |start: &str| {
        base.strip_prefix(start).is_some_and(|rest| {
            let mut rest = rest.chars();
            let digit = rest.next();
            digit.is_some_and(|c| "123456789¹²³".contains(c)) && rest.next().is_none()
        })
    };
    ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&base.as_str())
        || numbered("COM")
        || numbered("LPT")
}
