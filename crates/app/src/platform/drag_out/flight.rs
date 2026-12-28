//! The picture under the pointer during a drag: a small window that takes no
//! clicks and never comes to the front. It has a thread of its own, so that it
//! keeps up with the pointer also while the window draws or a target thinks.

use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

use gpui::ease_out_quint;
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, POINT, SIZE},
        Graphics::Gdi::{
            AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
            CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP,
            HDC, HGDIOBJ, MONITOR_DEFAULTTONEAREST, MonitorFromPoint, SelectObject,
        },
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, DispatchMessageW, GetCursorPos, MSG, PM_REMOVE,
                PeekMessageW, SW_SHOWNOACTIVATE, ShowWindow, ULW_ALPHA, UpdateLayeredWindow,
                WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
                WS_EX_TRANSPARENT, WS_POPUP,
            },
        },
    },
    core::{Result, w},
};

use super::{refresh, sprite::Sprite};

/// It lifts from its place, and glides back to it.
const WAY: Duration = Duration::from_millis(150);
/// It was dropped, or has no place to go back to.
const FADES: Duration = Duration::from_millis(120);
/// How opaque it is over a place that does not take it,
const REFUSED: f32 = 0.6;
/// and the time in which it gets so, for two thirds of the way.
const TURNS: f32 = 0.028;

/// A picture on the screen, in its pixels.
#[derive(Clone, Copy, PartialEq)]
pub struct Shape {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub corner: f32,
}

impl Shape {
    fn towards(self, to: Self, t: f32) -> Self {
        let part = |from: f32, to: f32| from + (to - from) * t;
        Self {
            x: part(self.x, to.x),
            y: part(self.y, to.y),
            width: part(self.width, to.width),
            height: part(self.height, to.height),
            corner: part(self.corner, to.corner),
        }
    }
}

/// How it lies in the hand.
pub struct Hand {
    /// Width, height and corner on a screen at 100 %.
    pub size: (f32, f32, f32),
    /// The part of it that is left of the pointer, and above.
    pub grab: (f32, f32),
    /// It does not move by itself.
    pub still: bool,
}

impl Hand {
    fn under(&self, pointer: POINT) -> Shape {
        let scale = scale_at(pointer);
        let (width, height, corner) = self.size;
        let (width, height) = ((width * scale).round(), (height * scale).round());
        Shape {
            x: pointer.x as f32 - self.grab.0 * width,
            y: pointer.y as f32 - self.grab.1 * height,
            width,
            height,
            corner: corner * scale,
        }
    }
}

#[derive(Clone, Copy)]
enum End {
    Home(Shape),
    Fades,
}

#[derive(Clone, Copy, Default)]
struct Orders {
    refused: bool,
    end: Option<End>,
}

/// The picture of one drag. If nobody ends it, it fades when this goes.
pub struct Flight(Arc<Mutex<Orders>>);

impl Flight {
    /// `from`: where it lifts from, if there is such a place.
    pub fn start(sprite: Sprite, from: Option<Shape>, hand: Hand) -> Self {
        let orders = Arc::new(Mutex::new(Orders::default()));
        let heard = orders.clone();
        // Without the picture the drag still works.
        let _ = thread::Builder::new()
            .name("drag picture".into())
            .spawn(move || fly(&sprite, from, &hand, &heard));
        Self(orders)
    }

    /// Whether what is under the pointer does not take it.
    pub fn refused(&self, refused: bool) {
        lock(&self.0).refused = refused;
    }

    pub fn fade(&self) {
        lock(&self.0).end.get_or_insert(End::Fades);
    }

    /// Also when it fades already: a target can still refuse at the very end.
    /// Once it is gone it does not come back.
    pub fn go_home(&self, home: Option<Shape>) {
        let end = home.map_or(End::Fades, End::Home);
        let mut orders = lock(&self.0);
        if !matches!(orders.end, Some(End::Home(_))) {
            orders.end = Some(end);
        }
    }
}

impl Drop for Flight {
    fn drop(&mut self) {
        self.fade();
    }
}

fn lock(orders: &Mutex<Orders>) -> MutexGuard<'_, Orders> {
    orders.lock().unwrap_or_else(PoisonError::into_inner)
}

fn fly(sprite: &Sprite, from: Option<Shape>, hand: &Hand, orders: &Mutex<Orders>) {
    let Ok(mut pane) = Pane::new() else { return };
    let start = Instant::now();
    let mut pointer = pointer_or(POINT::default());
    let mut opacity = 1f32;
    let mut last = start;
    let (end, mut shape) = loop {
        let now = Instant::now();
        let Orders { refused, end } = *lock(orders);
        pointer = pointer_or(pointer);
        // Only the way to the pointer is eased, or it would trail behind it.
        let under = hand.under(pointer);
        let shape = match from.filter(|_| !hand.still) {
            Some(from) => from.towards(under, eased(start, now)),
            None => under,
        };
        if let Some(end) = end {
            break (end, shape);
        }
        let wanted = if refused { REFUSED } else { 1. };
        let passed = now.saturating_duration_since(last).as_secs_f32();
        last = now;
        opacity += (wanted - opacity) * (1. - (-passed / TURNS).exp());
        if hand.still || (wanted - opacity).abs() < 0.005 {
            opacity = wanted;
        }
        if pane.show(sprite, shape, opacity).is_err() {
            return;
        }
        pane.rest();
    };
    if hand.still {
        return;
    }
    let (mut end, mut since, from, mut seen) = (end, Instant::now(), shape, opacity);
    loop {
        let now = Instant::now();
        if let (End::Fades, Some(home @ End::Home(_))) = (end, lock(orders).end) {
            (end, since, seen) = (home, now, opacity);
        }
        let length = match end {
            End::Home(_) => WAY,
            End::Fades => FADES,
        };
        if now.saturating_duration_since(since) >= length {
            return;
        }
        match end {
            End::Home(home) => {
                let t = eased(since, now);
                shape = from.towards(home, t);
                opacity = seen + (1. - seen) * t;
            }
            End::Fades => {
                let t = now.saturating_duration_since(since).as_secs_f32() / FADES.as_secs_f32();
                opacity = seen * (1. - t).powi(2);
            }
        }
        if pane.show(sprite, shape, opacity).is_err() {
            return;
        }
        pane.rest();
    }
}

fn eased(since: Instant, now: Instant) -> f32 {
    let passed = now.saturating_duration_since(since).as_secs_f32();
    ease_out_quint()((passed / WAY.as_secs_f32()).min(1.))
}

/// Windows does not tell it while another desktop shows, such as that of a
/// question for administrator rights.
fn pointer_or(before: POINT) -> POINT {
    let mut at = POINT::default();
    // SAFETY: a plain call.
    match unsafe { GetCursorPos(&mut at) } {
        Ok(()) => at,
        Err(_) => before,
    }
}

fn scale_at(pointer: POINT) -> f32 {
    let (mut dpi, mut same) = (96, 0);
    // SAFETY: plain calls. If the second one fails, the number stays.
    unsafe {
        let monitor = MonitorFromPoint(pointer, MONITOR_DEFAULTTONEAREST);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut same);
    }
    dpi as f32 / 96.
}

/// The window, and what is painted on it.
struct Pane {
    window: HWND,
    canvas: HDC,
    bitmap: Option<HBITMAP>,
    /// What came with the canvas, and must be in it at the end.
    first: Option<HGDIOBJ>,
    /// The size and corner of what is on the bitmap.
    drawn: Option<(i32, i32, f32)>,
    /// The place and opacity that the window has.
    shown: Option<(i32, i32, u8)>,
}

impl Pane {
    fn new() -> Result<Self> {
        // SAFETY: plain calls. The class belongs to Windows and does nothing
        // in a window that is only a picture.
        unsafe {
            let window = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW,
                w!("Static"),
                None,
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )?;
            Ok(Self {
                window,
                canvas: CreateCompatibleDC(None),
                bitmap: None,
                first: None,
                drawn: None,
                shown: None,
            })
        }
    }

    fn show(&mut self, sprite: &Sprite, shape: Shape, opacity: f32) -> Result<()> {
        let width = (shape.width.round() as i32).max(1);
        let height = (shape.height.round() as i32).max(1);
        let look = (width, height, shape.corner);
        let new = self.drawn != Some(look);
        if new {
            self.paint(
                &sprite.draw(width as usize, height as usize, shape.corner),
                width,
                height,
            )?;
            self.drawn = Some(look);
        }
        let (x, y) = (shape.x.round() as i32, shape.y.round() as i32);
        let place = (x, y, (opacity * 255.).round() as u8);
        if !new && self.shown == Some(place) {
            return Ok(());
        }
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: place.2,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        let size = SIZE {
            cx: width,
            cy: height,
        };
        // SAFETY: the canvas holds a bitmap of this size, and all else lives
        // until the call returns.
        unsafe {
            UpdateLayeredWindow(
                self.window,
                None,
                Some(&POINT { x, y }),
                Some(&size),
                Some(self.canvas),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )?;
            if self.shown.replace(place).is_none() {
                let _ = ShowWindow(self.window, SW_SHOWNOACTIVATE);
            }
        }
        Ok(())
    }

    fn paint(&mut self, pixels: &[u8], width: i32, height: i32) -> Result<()> {
        let kind = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // The upper line comes first.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut at = std::ptr::null_mut();
        // SAFETY: the bitmap has room for four bytes a pixel, as many as there
        // are. The one before is freed after it has left the canvas.
        unsafe {
            let bitmap =
                CreateDIBSection(Some(self.canvas), &kind, DIB_RGB_COLORS, &mut at, None, 0)?;
            at.cast::<u8>()
                .copy_from_nonoverlapping(pixels.as_ptr(), pixels.len());
            let before = SelectObject(self.canvas, bitmap.into());
            self.first.get_or_insert(before);
            if let Some(old) = self.bitmap.replace(bitmap) {
                let _ = DeleteObject(old.into());
            }
        }
        Ok(())
    }

    /// Until the next refresh of the screen.
    fn rest(&self) {
        let mut message = MSG::default();
        // SAFETY: handles what Windows sends to every window.
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        }
        refresh();
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        // SAFETY: all of it was made on this thread and is freed once.
        unsafe {
            let _ = DestroyWindow(self.window);
            if let Some(first) = self.first {
                SelectObject(self.canvas, first);
            }
            if let Some(bitmap) = self.bitmap {
                let _ = DeleteObject(bitmap.into());
            }
            let _ = DeleteDC(self.canvas);
        }
    }
}
