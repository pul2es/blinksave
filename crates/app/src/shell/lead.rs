//! Which line of a list the keys act on. Downloads and History have one rule:
//! it is the line that is lit, whether the mouse or the keyboard has lit it.

use std::cell::Cell;

use gpui::{App, FocusHandle, Window};

#[derive(Default)]
pub(super) struct Lead {
    /// The list has the keyboard, but the mouse has left it and no line shows.
    hidden: Cell<bool>,
}

impl Lead {
    /// Call this when the list is drawn, and also at once when the mouse moves
    /// or presses: a key can come before the next frame. `lit`: the mouse is on
    /// a line. Says whether the keys go to that line from now on.
    pub fn follow(&self, lit: bool, focus: &FocusHandle, window: &Window, cx: &App) -> bool {
        if window.last_input_was_keyboard() {
            return false;
        }
        let has_keys = focus.contains_focused(window, cx);
        self.hidden.set(has_keys && !lit);
        has_keys && lit
    }

    /// Ask once for each key. If no line shows, the key only brings it back.
    /// The list was drawn again for the key itself, before the user could see
    /// it.
    pub fn shows(&self) -> bool {
        !self.hidden.replace(false)
    }
}
