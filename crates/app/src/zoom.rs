//! The interface zoom, and what the window has room for.

use blinksave_engine::settings::ZOOM;
use gpui::Pixels;

use crate::{
    scale::ui_scale,
    theme::{NARROW, TINY},
};

/// `steps` of 10 % from `percent`, within the limits.
pub fn stepped(percent: u32, steps: i32) -> u32 {
    let tens = (percent as f32 / 10.).round() as i32 + steps;
    let (least, most) = (*ZOOM.start(), *ZOOM.end());
    (tens * 10).clamp(least as i32, most as i32) as u32
}

/// How much room the window has.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Layout {
    Wide,
    /// The choices of a row share one button.
    Narrow,
    /// Only the active tab has its name, and rows are smaller.
    Tiny,
}

impl Layout {
    /// `width` is that of the window at 100 % zoom.
    pub fn for_width(width: f32) -> Self {
        if width < TINY {
            Layout::Tiny
        } else if width < NARROW {
            Layout::Narrow
        } else {
            Layout::Wide
        }
    }
}

/// Pixels at the interface zoom. Every size in the window goes through here.
pub fn px(v: f32) -> Pixels {
    gpui::px(v * ui_scale())
}
