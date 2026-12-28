//! The themes, one small text file for each.
//!
//! They are in the folder `themes` beside the settings. The app fills it once;
//! after that it is the user's: files can be added, changed and deleted.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{OnceLock, PoisonError, RwLock},
};

use crate::theme::{Palette, contrast, mix};

macro_rules! themes {
    ($($name:literal)*) => {
        &[$(($name, include_str!(concat!("../assets/themes/", $name, ".txt")))),*]
    };
}

/// Those that come with the app, in the order in which they show.
const OWN: &[(&str, &str)] = themes![
    "Graphite" "Ink" "Pine" "Plum" "Snow" "Sky" "Lilac" "Rose" "Peach" "Butter" "Sage" "Lagoon"
];

/// More than this is no theme.
const LONGEST: u64 = 64 * 1024;

static FOLDER: OnceLock<PathBuf> = OnceLock::new();
static KNOWN: RwLock<Option<Known>> = RwLock::new(None);

/// A file, and its text or why there is none.
type Source = (String, Result<String, String>);

struct Known {
    sources: Vec<Source>,
    themes: &'static [Palette],
    problems: Vec<String>,
}

impl Known {
    /// The list lives as long as the app, so that a palette can be copied. It
    /// is made again only when a file has changed. A theme of the `old` list
    /// stays while there is a mistake in its file.
    fn from(sources: Vec<Source>, old: &[Palette]) -> Self {
        let mut themes = Vec::new();
        let mut problems = Vec::new();
        for (name, text) in &sources {
            match text.as_ref().map_err(String::clone).and_then(|t| parse(t)) {
                Ok(palette) => themes.push(Palette {
                    name: name.clone().leak(),
                    ..palette
                }),
                Err(problem) => {
                    problems.push(format!("{name}.txt: {problem}"));
                    themes.extend(old.iter().find(|theme| theme.name == name));
                }
            }
        }
        if themes.is_empty() {
            themes = own();
        }
        Self {
            sources,
            themes: themes.leak(),
            problems,
        }
    }
}

fn own() -> Vec<Palette> {
    let theme = |(name, text): &(&'static str, &str)| Palette {
        name,
        ..parse(text).expect("a theme of the app")
    };
    OWN.iter().map(theme).collect()
}

/// All themes; there is always one.
pub fn themes() -> &'static [Palette] {
    if let Some(known) = &*KNOWN.read().unwrap_or_else(PoisonError::into_inner) {
        return known.themes;
    }
    static BUILT_IN: OnceLock<Vec<Palette>> = OnceLock::new();
    BUILT_IN.get_or_init(own)
}

/// What is wrong with files that are no themes.
pub fn problems() -> Vec<String> {
    let known = KNOWN.read().unwrap_or_else(PoisonError::into_inner);
    known.as_ref().map_or(Vec::new(), |it| it.problems.clone())
}

/// Takes the themes from the folder in `data` from now on.
pub fn use_folder_in(data: &Path) {
    let folder = data.join("themes");
    // Without it the themes of the app are there.
    let _ = fill(&folder);
    let _ = FOLDER.set(folder);
    reload();
}

/// The folder, for the user to look into.
pub fn folder() -> Option<&'static Path> {
    let folder = FOLDER.get()?;
    let _ = fs::create_dir_all(folder);
    Some(folder)
}

/// Reads the files again. `false` if nothing has changed.
pub fn reload() -> bool {
    let Some(folder) = FOLDER.get() else {
        return false;
    };
    let sources = read(folder);
    let mut known = KNOWN.write().unwrap_or_else(PoisonError::into_inner);
    if known.as_ref().is_some_and(|it| it.sources == sources) {
        return false;
    }
    let old = known.as_ref().map_or(&[][..], |it| it.themes);
    *known = Some(Known::from(sources, old));
    true
}

/// Writes the themes of the app into a new folder. One that is there stays as
/// it is.
fn fill(folder: &Path) -> io::Result<()> {
    if folder.exists() {
        return Ok(());
    }
    // It gets its name when it is complete.
    let unfinished = folder.with_extension("new");
    fs::create_dir_all(&unfinished)?;
    for (name, text) in OWN {
        // Older versions of Notepad want these line ends.
        let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
        fs::write(unfinished.join(format!("{name}.txt")), text)?;
    }
    fs::rename(unfinished, folder)
}

/// The files in the folder: those of the app first, in their order.
fn read(folder: &Path) -> Vec<Source> {
    let Ok(files) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut sources: Vec<Source> = files
        .flatten()
        .map(|file| file.path())
        .filter(|path| {
            let end = path.extension().unwrap_or_default();
            end.eq_ignore_ascii_case("txt") && path.is_file()
        })
        .filter_map(|path| {
            let name = path.file_stem()?.to_string_lossy().into_owned();
            Some((name, read_file(&path)))
        })
        .collect();
    sources.sort_by_cached_key(|(name, _)| {
        let place = OWN.iter().position(|(own, _)| own == name);
        (place.unwrap_or(OWN.len()), name.to_lowercase())
    });
    sources
}

fn read_file(path: &Path) -> Result<String, String> {
    let size = fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > LONGEST {
        return Err("it is too long for a theme".into());
    }
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    String::from_utf8(bytes).map_err(|_| "save it as UTF-8".into())
}

fn parse(text: &str) -> Result<Palette, String> {
    const NAMES: [&str; 6] = [
        "page",
        "text",
        "sidebar",
        "accent",
        "sidebar text",
        "accent text",
    ];
    let mut colours = [None; NAMES.len()];
    let lines = text.trim_start_matches('\u{feff}').lines();
    for (number, line) in (1..).zip(lines.map(str::trim)) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            return Err(format!("line {number} has no \"=\""));
        };
        let name = name.trim().to_lowercase();
        let Some(ix) = NAMES.iter().position(|known| *known == name) else {
            return Err(format!("line {number}: there is no colour \"{name}\""));
        };
        let Some(colour) = colour(value.trim()) else {
            return Err(format!("line {number}: write the colour like #5b9cf0"));
        };
        colours[ix] = Some(colour);
    }
    let need = |ix: usize| colours[ix].ok_or(format!("\"{}\" is missing", NAMES[ix]));
    let (page, ink, shell, accent) = (need(0)?, need(1)?, need(2)?, need(3)?);
    // The better one of two for text on `ground`.
    let on = |ground, a, b| {
        if contrast(a, ground) >= contrast(b, ground) {
            a
        } else {
            b
        }
    };
    Ok(Palette {
        name: "",
        shell,
        page,
        shell_ink: colours[4].unwrap_or_else(|| on(shell, ink, page)),
        ink,
        accent,
        on_accent: colours[5].unwrap_or_else(|| on(accent, 0xffffff, mix(accent, 0, 0.15))),
        dark: contrast(page, 0xffffff) > contrast(page, 0),
    })
}

fn colour(text: &str) -> Option<u32> {
    let digits = text.strip_prefix('#').unwrap_or(text);
    let good = digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit());
    good.then(|| u32::from_str_radix(digits, 16).ok())?
}
