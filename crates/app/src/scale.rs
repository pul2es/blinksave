//! The interface zoom, shared by everything that the window draws.

use std::cell::Cell;

// One thread draws all windows. Tests run side by side, each with its own zoom.
thread_local!(static SCALE: Cell<u32> = const { Cell::new(100) });

/// Sets the zoom in percent (100 is normal) for windows drawn by this thread.
pub fn set_ui_scale(percent: u32) {
    SCALE.set(percent);
}

/// The zoom as a factor.
pub fn ui_scale() -> f32 {
    SCALE.get() as f32 / 100.
}
