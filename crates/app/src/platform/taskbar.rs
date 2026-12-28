//! The button of the window in the taskbar, which can show how far things are.

use windows::Win32::{
    Foundation::HWND,
    System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
    UI::Shell::{ITaskbarList3, TBPF_INDETERMINATE, TBPF_NOPROGRESS, TBPF_NORMAL, TaskbarList},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Progress {
    #[default]
    None,
    /// Something goes on, and nobody knows how long.
    Unknown,
    /// Of 100.
    Part(u8),
}

#[derive(Default)]
pub struct Taskbar {
    /// Made when it is first needed.
    list: Option<ITaskbarList3>,
    shown: Progress,
}

impl Taskbar {
    /// Call it on the thread of the window. The taskbar is another process, so it is told only
    /// what it does not know.
    pub fn show(&mut self, window: HWND, progress: Progress) {
        if progress == self.shown {
            return;
        }
        self.shown = progress;
        if self.list.is_none() {
            // SAFETY: a plain call; GPUI has set up COM on this thread.
            self.list = unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER) }.ok();
        }
        let Some(list) = &self.list else { return };
        // SAFETY: the window belongs to this thread. Without a taskbar the calls fail, and
        // nothing is lost.
        unsafe {
            let _ = match progress {
                Progress::None => list.SetProgressState(window, TBPF_NOPROGRESS),
                Progress::Unknown => list.SetProgressState(window, TBPF_INDETERMINATE),
                Progress::Part(part) => list
                    .SetProgressState(window, TBPF_NORMAL)
                    .and_then(|()| list.SetProgressValue(window, part.into(), 100)),
            };
        }
    }
}
