//! What depends on the operating system.

mod clipboard;
mod clock;
mod dlls;
mod drag_out;
mod handle;
mod hands;
mod installed;
mod language;
mod motion;
mod open;
mod recycle_bin;
mod rest;
mod single_instance;
mod taskbar;
mod window_fit;

pub use clipboard::copied_text;
pub use clock::{Day, Local};
pub use dlls::from_windows_only;
pub use drag_out::{DragOut, Ended, Home, drag_out, is_drag};
pub use handle::{give_way, handle_of, is_in_front, say};
pub use installed::tell_version;
pub use language::language;
pub use motion::animations_enabled;
pub use open::{Outcome, open_file, open_folder, show_in_folder};
pub use recycle_bin::restore_files;
pub use rest::{frame_drawn, gesture_goes_on, rest_when_idle};
pub use single_instance::{Instance, InstanceGuard, claim_instance, leaving, say_already_running};
pub use taskbar::{Progress, Taskbar};
pub use window_fit::{DisplayArea, SavedWindow, fit_window, placement_area};
