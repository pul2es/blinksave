//! The icons and fonts inside the program file.

use std::borrow::Cow;

use gpui::{App, AssetSource, Result, SharedString};

macro_rules! icons {
    ($($name:literal)*) => {
        &[$((
            concat!($name, ".svg"),
            include_bytes!(concat!("../assets/icons/", $name, ".svg")),
        )),*]
    };
}

/// Phosphor icons.
const ICONS: &[(&str, &[u8])] = icons![
    "arrow-clockwise" "caret-down" "check" "clipboard-text" "clock-counter-clockwise" "copy" "dots-three" "download-simple" "film-strip" "folder-open" "gear-six" "image" "link" "magnifying-glass" "minus" "music-note" "pause" "play" "plus" "skip-forward" "square" "stop" "trash" "x"
];

const FONTS: [&[u8]; 2] = [
    include_bytes!("../assets/fonts/Commissioner-Upright.ttf"),
    include_bytes!("../assets/fonts/Commissioner-Italic.ttf"),
];

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match ICONS.iter().find(|(name, _)| *name == path) {
            Some((_, svg)) => Ok(Some(Cow::Borrowed(svg))),
            // gpui-component draws its own controls with its own icons.
            None => gpui_kit_assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let ours = ICONS.iter().map(|(name, _)| SharedString::from(*name));
        let mut all: Vec<_> = ours.filter(|name| name.starts_with(path)).collect();
        all.extend(gpui_kit_assets::Assets.list(path)?);
        Ok(all)
    }
}

pub fn add_fonts(cx: &App) {
    cx.text_system()
        .add_fonts(FONTS.map(Cow::Borrowed).to_vec())
        .expect("the embedded fonts are valid");
}
