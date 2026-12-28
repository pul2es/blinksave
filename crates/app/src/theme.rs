//! The themes, and everything that is derived from their colours.

use gpui::{App, Hsla, Rgba, px, rgb};
use gpui_component::{Theme, ThemeMode};

pub const FONT: &str = "Commissioner";
/// Below this width the choices of a row share one button.
pub const NARROW: f32 = 780.;
/// Below this width margins, tabs and rows get smaller.
pub const TINY: f32 = 560.;

/// A theme is six colours; every other tone is mixed from them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub name: &'static str,
    /// Behind the tabs.
    pub shell: u32,
    /// Behind the content.
    pub page: u32,
    pub shell_ink: u32,
    pub ink: u32,
    pub accent: u32,
    pub on_accent: u32,
    pub dark: bool,
}

/// `t` parts of `a` and the rest of `b`.
pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    let channel = |shift: u32| {
        let part = |colour: u32| ((colour >> shift) & 255) as f32;
        ((part(a) * t + part(b) * (1. - t)).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

/// `colour` laid over whatever is below it, at strength `t`.
pub fn over(colour: u32, t: f32) -> Rgba {
    Rgba {
        a: t,
        ..rgb(colour)
    }
}

/// The least contrast of text that is there to be read.
const READABLE: f32 = 4.5;

/// Contrast as WCAG 2 defines it.
pub fn contrast(a: u32, b: u32) -> f32 {
    let light = |colour: u32| {
        let linear = |shift: u32| {
            let v = ((colour >> shift) & 255) as f32 / 255.;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(16) + 0.7152 * linear(8) + 0.0722 * linear(0)
    };
    let (a, b) = (light(a), light(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Small text in `ink` on `ground`: a soft tone, or only as much stronger as
/// it takes to read it.
fn small(ink: u32, ground: u32, dark: bool) -> u32 {
    let usual = if dark { 0.64 } else { 0.68 };
    let tones = (0..).map(|step| (usual + 0.02 * step as f32).min(1.));
    let mut tones = tones.map(|t| (t, mix(ink, ground, t)));
    let good = tones.find(|(t, tone)| *t == 1. || contrast(*tone, ground) >= READABLE);
    good.map_or(ink, |(_, tone)| tone)
}

impl Palette {
    /// Ink on the page at strength `t`.
    pub fn on_page(&self, t: f32) -> u32 {
        mix(self.ink, self.page, t)
    }

    /// Ink on the shell at strength `t`.
    pub fn on_shell(&self, t: f32) -> u32 {
        mix(self.shell_ink, self.shell, t)
    }

    /// Ink over whatever is below it: the ground of controls, which shows as
    /// well on a row under the mouse.
    pub fn over(&self, t: f32) -> Rgba {
        over(self.ink, t)
    }

    /// This palette after `t` of the way from another one.
    pub fn coming_from(&self, old: &Palette, t: f32) -> Palette {
        let between = |new, old| mix(new, old, t);
        Palette {
            shell: between(self.shell, old.shell),
            page: between(self.page, old.page),
            shell_ink: between(self.shell_ink, old.shell_ink),
            ink: between(self.ink, old.ink),
            accent: between(self.accent, old.accent),
            on_accent: between(self.on_accent, old.on_accent),
            ..*self
        }
    }

    /// Small text on `ground`, in the ink of the page.
    pub fn small_on(&self, ground: u32) -> u32 {
        small(self.ink, ground, self.dark)
    }

    /// Small text straight on the page.
    pub fn page_small(&self) -> u32 {
        self.small_on(self.page)
    }

    /// Small text in rows and fields. It is strong enough for a hovered row
    /// and does not change under the mouse.
    pub fn row_small(&self) -> u32 {
        self.small_on(self.on_page(0.09))
    }

    /// Small text on what floats.
    pub fn float_small(&self) -> u32 {
        self.small_on(self.floating_ground())
    }

    /// The number in a tab that is not the active one, also under the mouse.
    pub fn tab_small(&self) -> u32 {
        small(self.shell_ink, self.on_shell(0.08), self.dark)
    }

    /// The row under the mouse.
    pub fn row_hovered(&self) -> u32 {
        self.on_page(0.07)
    }

    /// The ground of a group of settings.
    pub fn card(&self) -> u32 {
        self.on_page(0.045)
    }

    /// Behind what floats over the page.
    pub fn floating_ground(&self) -> u32 {
        if self.dark {
            self.on_page(0.1)
        } else {
            self.page
        }
    }

    /// The picked row of a menu.
    pub fn picked_ground(&self) -> u32 {
        mix(self.accent, self.floating_ground(), 0.17)
    }

    /// Says that something went wrong.
    pub fn warning(&self) -> u32 {
        if self.dark { 0xffa294 } else { 0xb8322a }
    }
}

/// Sets the colours and sizes of gpui-component, which draws the text fields
/// and scrollbars. `zoom` is 1 at 100 %.
pub fn look(p: &Palette, zoom: f32, cx: &mut App) {
    let mode = if p.dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    Theme::change(mode, None, cx);
    let solid = |c: u32| Hsla::from(rgb(c));

    let theme = Theme::global_mut(cx);
    theme.font_family = FONT.into();
    // Root makes this the rem of the window.
    theme.font_size = px(16. * zoom);
    let c = &mut theme.colors;
    c.background = solid(p.page);
    c.foreground = solid(p.ink);
    c.popover = solid(p.floating_ground());
    c.popover_foreground = solid(p.ink);
    c.border = solid(p.on_page(0.13));
    c.primary = solid(p.accent);
    c.primary_foreground = solid(p.on_accent);
    c.muted = solid(p.on_page(0.07));
    c.muted_foreground = solid(p.row_small());
    c.selection = solid(mix(p.accent, p.page, 0.3));
    c.caret = solid(p.accent);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_theme_is_readable() {
        for p in crate::themes::themes() {
            let floating = p.floating_ground();
            let picked = p.picked_ground();
            let hovered = p.row_hovered();
            let field = p.on_page(0.09);
            let shell_hovered = p.on_shell(0.08);
            for (what, ink, ground) in [
                ("body", p.ink, p.page),
                ("small text", p.page_small(), p.page),
                ("small text in a row", p.row_small(), p.page),
                ("small text in a hovered row", p.row_small(), hovered),
                // A failed row has the ground of any other.
                ("failure", p.warning(), p.page),
                ("failure in a hovered row", p.warning(), hovered),
                ("placeholder under the mouse", p.row_small(), field),
                ("small floating text", p.float_small(), floating),
                ("small picked text", p.small_on(picked), picked),
                ("floating accent", p.accent, floating),
                ("tab", p.on_shell(0.74), p.shell),
                ("number in a tab", p.tab_small(), p.shell),
                ("number in a hovered tab", p.tab_small(), shell_hovered),
                ("button", p.on_accent, p.accent),
            ] {
                let ratio = contrast(ink, ground);
                assert!(ratio >= READABLE, "{}: {what} has only {ratio:.2}", p.name);
            }
            // A bar is no text: 3 is enough to tell its parts apart.
            for row in [p.page, hovered] {
                let ratio = contrast(p.accent, mix(p.ink, row, 0.14));
                assert!(ratio >= 3., "{}: the bar has only {ratio:.2}", p.name);
            }
        }
    }
}
