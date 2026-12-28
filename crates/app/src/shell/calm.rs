//! Frames for the bars. They go on for as long as a download, so they do not
//! come faster than the eye needs.

use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{Context, WeakEntity, Window};

use super::Shell;

/// About 60 a second. A little less than that, as a screen is only ready at
/// steps of its own.
pub(super) const SOON: Duration = Duration::from_micros(12_500);

#[derive(Clone, Default)]
pub(super) struct Calm {
    /// When something will have moved so far that one can see it.
    due: Rc<Cell<Option<Instant>>>,
    waits: Rc<Cell<bool>>,
}

impl Calm {
    /// Call this at the start of a frame, which asks for the next one anew.
    pub fn begin(&self) {
        self.due.set(None);
    }

    /// Draws again at `when`, or sooner if another asks for that.
    pub fn draw_at(&self, when: Instant, window: &Window, cx: &Context<Shell>) {
        let due = self.due.get().map_or(when, |due| due.min(when));
        self.due.set(Some(due));
        if !self.waits.replace(true) {
            self.clone().wait(cx.weak_entity(), window);
        }
    }

    /// Looks at each refresh of the screen, which costs nothing, and draws only
    /// when it is time.
    fn wait(self, shell: WeakEntity<Shell>, window: &Window) {
        window.on_next_frame(move |window, cx| {
            let now = cx.background_executor().now();
            match self.due.get() {
                Some(due) if now < due => self.wait(shell, window),
                due => {
                    self.waits.set(false);
                    if due.is_some() {
                        let _ = shell.update(cx, |_, cx| cx.notify());
                    }
                }
            }
        });
    }
}
