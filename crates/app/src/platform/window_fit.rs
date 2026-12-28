//! Where the window opens.

use gpui::{App, Bounds, Pixels, Size, Window, WindowBounds, point, px, size};

/// The place of the window when the app was last closed. The bounds are those
/// of the restored window, also when it was maximised.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedWindow {
    pub display: String,
    pub bounds: Bounds<Pixels>,
    pub maximized: bool,
}

impl SavedWindow {
    pub fn of(window: &Window, cx: &App) -> Self {
        let place = window.window_bounds();
        let display = window.display(cx).and_then(|display| display.uuid().ok());
        Self {
            display: display.map_or_else(String::new, |uuid| uuid.to_string()),
            bounds: place.get_bounds(),
            // GPUI does not say this of a minimised window.
            maximized: matches!(place, WindowBounds::Maximized(_)) || minimized_from_maximized(),
        }
    }

    /// The form in the settings: `x y width height maximized display`.
    pub fn to_text(&self) -> String {
        let Bounds { origin, size } = self.bounds.map(|v| v.as_f32());
        let numbers = [origin.x, origin.y, size.width, size.height];
        let numbers = numbers.map(|v| v.to_string()).join(" ");
        format!("{numbers} {} {}", self.maximized, self.display)
    }

    pub fn from_text(text: &str) -> Option<Self> {
        let parts: Vec<_> = text.split(' ').collect();
        let [x, y, width, height, maximized, display] = parts[..] else {
            return None;
        };
        let number = |v: &str| v.parse().ok().filter(|v: &f32| v.is_finite()).map(px);
        Some(Self {
            display: display.into(),
            bounds: Bounds::new(
                point(number(x)?, number(y)?),
                size(number(width)?, number(height)?),
            ),
            maximized: maximized == "true",
        })
    }
}

/// Whether the window of this thread is minimised and comes back maximised.
fn minimized_from_maximized() -> bool {
    use windows::{
        Win32::{
            Foundation::{HWND, LPARAM},
            System::Threading::GetCurrentThreadId,
            UI::WindowsAndMessaging::{
                EnumThreadWindows, GetWindowPlacement, IsIconic, WINDOWPLACEMENT,
                WPF_RESTORETOMAXIMIZED,
            },
        },
        core::BOOL,
    };

    unsafe extern "system" fn look(window: HWND, found: LPARAM) -> BOOL {
        let mut placement = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        // SAFETY: Windows has just given `window`, and `found` is the `bool`
        // below, which lives until the search is over.
        unsafe {
            if IsIconic(window).as_bool()
                && GetWindowPlacement(window, &mut placement).is_ok()
                && placement.flags.contains(WPF_RESTORETOMAXIMIZED)
            {
                *(found.0 as *mut bool) = true;
            }
        }
        true.into()
    }

    let mut found = false;
    // SAFETY: `look` is called only during this call.
    unsafe {
        let _ = EnumThreadWindows(
            GetCurrentThreadId(),
            Some(look),
            LPARAM(&raw mut found as isize),
        );
    }
    found
}

/// The free area of a display in the numbers in which Windows keeps the place
/// of a window, and GPUI with it: they start behind a taskbar at the top or
/// left, not at the edge of the screen.
pub fn placement_area(screen: Bounds<Pixels>, free: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds::new(screen.origin, free.size)
}

/// A connected display without its taskbar.
#[derive(Clone, Debug)]
pub struct DisplayArea {
    pub uuid: String,
    /// See [`placement_area`].
    pub visible: Bounds<Pixels>,
    pub primary: bool,
}

/// The display, the bounds and whether to maximise. A window without a saved
/// place gets the size `usual`. The window goes back to its display, else to
/// the one it overlaps most, else to the middle of the primary one, and always
/// lies fully inside.
pub fn fit_window(
    saved: Option<SavedWindow>,
    displays: &[DisplayArea],
    usual: Size<Pixels>,
    min: Size<Pixels>,
) -> (Option<usize>, Bounds<Pixels>, bool) {
    let maximized = saved.as_ref().is_some_and(|saved| saved.maximized);
    let known = saved.as_ref().and_then(|saved| {
        let same = displays.iter().position(|d| d.uuid == saved.display);
        same.or_else(|| most_overlapped(saved.bounds, displays))
    });
    let origin = known.and(saved.as_ref().map(|saved| saved.bounds.origin));
    let wanted = saved.map_or(usual, |saved| saved.bounds.size);
    let ix = known.or_else(|| displays.iter().position(|d| d.primary));
    let ix = ix.or((!displays.is_empty()).then_some(0));
    let Some(area) = ix.map(|ix| displays[ix].visible) else {
        return (
            None,
            Bounds::new(point(px(0.), px(0.)), wanted.max(&min)),
            maximized,
        );
    };
    let size = wanted.min(&area.size).max(&min);
    let room = area.size - size;
    let origin = origin.unwrap_or(area.origin + point(room.width / 2., room.height / 2.));
    let inside = point(
        origin.x.min(area.origin.x + room.width).max(area.origin.x),
        origin.y.min(area.origin.y + room.height).max(area.origin.y),
    );
    (ix, Bounds::new(inside, size), maximized)
}

fn most_overlapped(bounds: Bounds<Pixels>, displays: &[DisplayArea]) -> Option<usize> {
    let shared = |display: &DisplayArea| {
        let both = bounds.intersect(&display.visible).size;
        both.width.as_f32().max(0.) * both.height.as_f32().max(0.)
    };
    let areas = displays.iter().map(shared).enumerate();
    let best = areas.max_by(|a, b| a.1.total_cmp(&b.1))?;
    (best.1 > 0.).then_some(best.0)
}
