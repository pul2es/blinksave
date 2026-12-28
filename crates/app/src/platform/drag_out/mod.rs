//! Dragging files out of the window into other programs.
//!
//! GPUI has a drag to other programs only for macOS and Wayland, and that one
//! begins at the edge of the window, has no picture of its own, and is started
//! while the app is borrowed. On Windows `DoDragDrop` comes back only when the
//! drag is over. So it is not called from GPUI at all but from a message to a
//! small hidden window: then nothing is borrowed, and with the help of `pump`
//! GPUI goes on painting and running its tasks. (In a task of GPUI it would
//! not: no other task runs before that one is done.)

mod data;
mod flight;
mod pump;
mod sprite;

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use async_channel::Sender;
use gpui::{Bounds, Pixels, Point, RenderImage, Size, Window};
use gpui_windows::input_is_kept_for_drag;
use windows::{
    Win32::{
        Foundation::{
            DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, HWND, LPARAM, LRESULT, POINT, S_OK, WPARAM,
        },
        Graphics::Gdi::{ClientToScreen, ScreenToClient},
        System::{
            Com::{CoCancelCall, CoDisableCallCancellation, CoEnableCallCancellation, IDataObject},
            LibraryLoader::GetModuleHandleW,
            Ole::{
                DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, DoDragDrop, IDropSource,
                IDropSource_Impl,
            },
            SystemServices::{MK_LBUTTON, MK_MBUTTON, MK_RBUTTON, MODIFIERKEYS_FLAGS},
        },
        UI::{
            HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
            Input::KeyboardAndMouse::{
                GetKeyState, ReleaseCapture, SetCapture, VIRTUAL_KEY, VK_ESCAPE, VK_LBUTTON,
                VK_MBUTTON, VK_RBUTTON,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, GA_ROOT, GetAncestor, GetCursorPos, IDC_ARROW,
                IDC_NO, IsIconic, IsWindowVisible, LoadCursorW, MSG, PM_NOREMOVE, PeekMessageW,
                PostMessageW, RegisterClassW, SM_CXDRAG, SM_CYDRAG, SendMessageW, SetCursor,
                WINDOW_EX_STYLE, WM_APP, WM_KEYDOWN, WM_LBUTTONUP, WM_MBUTTONUP, WM_MOUSEMOVE,
                WM_RBUTTONUP, WNDCLASSW, WS_POPUP, WindowFromPoint,
            },
        },
    },
    core::{BOOL, HRESULT, PCWSTR, Result, implement, w},
};

use data::Files;
use flight::{Flight, Hand, Shape};
use pump::Pump;
use sprite::Sprite;

use super::rest::next_refresh;

/// No target may move or delete the file.
const ALLOWED: DROPEFFECT = DROPEFFECT_COPY;

/// A target can copy the files before it lets go of the drag, or hang. If the
/// app is closed meanwhile, the process waits for it this long and then leaves
/// it alone. That cuts no copy off, as the target makes it itself. Only one that
/// has not even asked for the paths by then gets nothing. It is less than a new
/// start waits for this process.
const PATIENCE: Duration = Duration::from_secs(5);

pub struct DragOut {
    /// Whole paths.
    pub files: Vec<PathBuf>,
    pub picture: Arc<RenderImage>,
    /// Where the button went down in the window.
    pub pressed: Point<Pixels>,
    /// Of the picture in the hand.
    pub size: Size<Pixels>,
    pub corner: Pixels,
    /// Animations are off.
    pub still: bool,
    /// Asked once, right before it begins: whether it is still wanted. To look
    /// for the files can take a while.
    pub begins: Box<dyn FnOnce() -> bool>,
    /// Where the picture lies in the window now, if it can be seen. It lifts
    /// from there, and glides back there if nobody takes the files.
    pub home: Box<dyn Fn() -> Option<Home>>,
}

pub struct Home {
    pub bounds: Bounds<Pixels>,
    pub corner: Pixels,
}

#[derive(Debug, PartialEq)]
pub enum Ended {
    /// Another program has taken the files.
    Dropped,
    /// Nobody has.
    Back,
    /// It did not begin, as these are not there.
    Missing(Vec<PathBuf>),
}

/// Whether a press at `from` is a drag once the pointer is at `to`: Windows has
/// a setting for how far a hand may tremble.
pub fn is_drag(window: &Window, from: Point<Pixels>, to: Point<Pixels>) -> bool {
    let scale = window.scale_factor();
    let dpi = (scale * 96.).round() as u32;
    // SAFETY: plain calls.
    let (across, down) = unsafe {
        (
            GetSystemMetricsForDpi(SM_CXDRAG, dpi),
            GetSystemMetricsForDpi(SM_CYDRAG, dpi),
        )
    };
    let way = (to - from) * scale;
    way.x.as_f32().abs() > across as f32 || way.y.as_f32().abs() > down as f32
}

/// Drags the files, for as long as the left button is down. Call it on the
/// thread of the window.
pub async fn drag_out(window: HWND, what: DragOut) -> Ended {
    let missing = missing(what.files.clone()).await;
    if !missing.is_empty() {
        return Ended::Missing(missing);
    }
    let (tell, ended) = async_channel::bounded(1);
    let Some(starter) = starter() else {
        return Ended::Back;
    };
    NEXT.set(Some(Next { window, what, tell }));
    // SAFETY: a plain call.
    if unsafe { PostMessageW(Some(starter), START, WPARAM(0), LPARAM(0)) }.is_err() {
        NEXT.take();
    }
    ended.recv().await.unwrap_or(Ended::Back)
}

/// Looks on a thread, as a drive can take its time. If nobody can tell, a file
/// is taken to be there.
async fn missing(files: Vec<PathBuf>) -> Vec<PathBuf> {
    let (tell, told) = async_channel::bounded(1);
    let look = move || {
        let gone = files
            .into_iter()
            .filter(|file| matches!(file.try_exists(), Ok(false)));
        let _ = tell.try_send(gone.collect());
    };
    let thread = thread::Builder::new().name("look for files".into());
    match thread.spawn(look) {
        Ok(_) => told.recv().await.unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

// ---- The hidden window ----

const START: u32 = WM_APP;
const TICK: u32 = WM_APP + 1;

struct Next {
    window: HWND,
    what: DragOut,
    tell: Sender<Ended>,
}

thread_local! {
    static NEXT: RefCell<Option<Next>> = const { RefCell::new(None) };
    static STARTER: Cell<Option<HWND>> = const { Cell::new(None) };
    /// The window from which the drag comes, or the last one came.
    static FROM: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
}

/// Made once for the thread of the windows.
fn starter() -> Option<HWND> {
    if STARTER.get().is_none() {
        const CLASS: PCWSTR = w!("Blinksave drag");
        // SAFETY: the class is registered once and lives as long as the program.
        let made = unsafe {
            let program = GetModuleHandleW(None).ok()?.into();
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(starter_message),
                hInstance: program,
                lpszClassName: CLASS,
                ..Default::default()
            });
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                CLASS,
                None,
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(program),
                None,
            )
        };
        STARTER.set(made.ok());
    }
    STARTER.get()
}

unsafe extern "system" fn starter_message(
    starter: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    match message {
        START => {
            if let Some(Next { window, what, tell }) = NEXT.take() {
                let ended = run(starter, window, what).unwrap_or(Ended::Back);
                let _ = tell.try_send(ended);
            }
            LRESULT(0)
        }
        TICK => {
            pump::take_messages();
            if input_is_kept_for_drag() && !goes_on(FROM.get()) {
                press_escape(starter);
            }
            if pump::quits().is_some_and(|long| long > PATIENCE) {
                // SAFETY: a plain call, for the call this thread waits in.
                let _ = unsafe { CoCancelCall(0, 0) };
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE | WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => {
            if w.0 as u32 & (MK_LBUTTON | MK_RBUTTON | MK_MBUTTON).0 == 0 {
                // SAFETY: a plain call.
                let _ = unsafe { ReleaseCapture() };
                pointer_is_back(FROM.get());
            }
            LRESULT(0)
        }
        // SAFETY: passes on exactly what came.
        _ => unsafe { DefWindowProcW(starter, message, w, l) },
    }
}

/// Windows asks the source only when a key or the mouse stirs. One key at a time
/// is enough: nobody takes them while a target is busy.
fn press_escape(starter: HWND) {
    let mut waits = MSG::default();
    let escape = WPARAM(VK_ESCAPE.0.into());
    // SAFETY: plain calls.
    unsafe {
        let key = WM_KEYDOWN;
        let some = PeekMessageW(&mut waits, Some(starter), key, key, PM_NOREMOVE).as_bool();
        // The message that ends the app comes whatever was asked for.
        if !some || waits.message != key {
            let _ = PostMessageW(Some(starter), key, escape, LPARAM(0));
        }
    }
}

fn is_down(button: VIRTUAL_KEY) -> bool {
    // SAFETY: a plain call.
    unsafe { GetKeyState(button.0.into()) < 0 }
}

fn any_button_down() -> bool {
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON]
        .into_iter()
        .any(is_down)
}

/// Waits for the next refresh of the screen.
fn refresh() {
    let before = Instant::now();
    // Without a screen to wait for it comes back at once.
    if next_refresh().is_err() || before.elapsed() < Duration::from_micros(500) {
        thread::sleep(Duration::from_millis(4));
    }
}

// ---- The drag ----

/// Not when the window was closed or minimised, or the app ends.
fn goes_on(window: HWND) -> bool {
    // SAFETY: plain calls. A window that is gone does not show either.
    let shows = unsafe { IsWindowVisible(window).as_bool() && !IsIconic(window).as_bool() };
    shows && pump::quits().is_none()
}

fn run(starter: HWND, window: HWND, what: DragOut) -> Result<Ended> {
    // The target of the last one may still be at work.
    if pump::runs() || !is_down(VK_LBUTTON) || !(what.begins)() {
        return Ok(Ended::Back);
    }
    let sprite = Sprite::new(what.picture);
    let home = what.home;
    let home = Rc::new(move || on_screen(window, &home()?));
    let from = home();
    let hand = Hand {
        size: (
            what.size.width.as_f32(),
            what.size.height.as_f32(),
            what.corner.as_f32(),
        ),
        grab: from
            .zip(place_on_screen(window, what.pressed))
            .and_then(|(from, pressed)| grab(from, pressed))
            .unwrap_or((0.5, 0.5)),
        still: what.still,
    };
    let flight = Rc::new(sprite.map(|sprite| Flight::start(sprite, from, hand)));
    pointer_is_away(window);
    let data: IDataObject = Files::new(&what.files).into();
    let source: IDropSource = Source {
        window,
        flight: flight.clone(),
        home: home.clone(),
        taken: Cell::new(false),
    }
    .into();
    let mut effect = DROPEFFECT_NONE;
    FROM.set(window);
    let pump = Pump::start(starter, TICK);
    // SAFETY: GPUI has set up OLE on this thread, and all lives until the end.
    let done = unsafe {
        let cancels = CoEnableCallCancellation(None).is_ok();
        let done = DoDragDrop(&data, &source, ALLOWED, &mut effect);
        if cancels {
            let _ = CoDisableCallCancellation(None);
        }
        done
    };
    drop(pump);
    if !any_button_down() {
        pointer_is_back(window);
    } else if done != DRAGDROP_S_DROP {
        // This window has the mouse until the button is up, or another program
        // would get a click. After a drop it is a new press, and not ours.
        // SAFETY: a plain call.
        unsafe { SetCapture(starter) };
    }
    let taken = done == DRAGDROP_S_DROP && effect != DROPEFFECT_NONE;
    if let (false, Some(flight)) = (taken, &*flight) {
        flight.go_home(home());
    }
    done.ok()?;
    Ok(if taken { Ended::Dropped } else { Ended::Back })
}

/// The part of the picture that is left of and above the place that was
/// pressed. A row can also be taken beside its picture.
fn grab(from: Shape, (x, y): (f32, f32)) -> Option<(f32, f32)> {
    let part = (
        (x - from.x) / from.width.max(1.),
        (y - from.y) / from.height.max(1.),
    );
    let inside = (0. ..=1.).contains(&part.0) && (0. ..=1.).contains(&part.1);
    inside.then_some(part)
}

fn place_on_screen(window: HWND, at: Point<Pixels>) -> Option<(f32, f32)> {
    let mut origin = POINT::default();
    // SAFETY: plain calls.
    unsafe {
        if !IsWindowVisible(window).as_bool()
            || IsIconic(window).as_bool()
            || !ClientToScreen(window, &mut origin).as_bool()
        {
            return None;
        }
    }
    let scale = scale_of(window);
    Some((
        origin.x as f32 + at.x.as_f32() * scale,
        origin.y as f32 + at.y.as_f32() * scale,
    ))
}

fn on_screen(window: HWND, home: &Home) -> Option<Shape> {
    let (x, y) = place_on_screen(window, home.bounds.origin)?;
    let scale = scale_of(window);
    Some(Shape {
        x,
        y,
        width: home.bounds.size.width.as_f32() * scale,
        height: home.bounds.size.height.as_f32() * scale,
        corner: home.corner.as_f32() * scale,
    })
}

fn scale_of(window: HWND) -> f32 {
    // SAFETY: a plain call.
    unsafe { GetDpiForWindow(window) as f32 / 96. }
}

/// The window hears nothing of the mouse during the drag, also not that the
/// button came up. So it is told before, at a place where that is no click.
fn pointer_is_away(window: HWND) {
    const FAR: i16 = -32000;
    let far = LPARAM(make_place(FAR.into(), FAR.into()));
    // SAFETY: messages that a window can get at any time.
    unsafe {
        SendMessageW(window, WM_MOUSEMOVE, Some(WPARAM(0)), Some(far));
        SendMessageW(window, WM_LBUTTONUP, Some(WPARAM(0)), Some(far));
    }
}

/// The row under the pointer is lit again without waiting for a movement.
fn pointer_is_back(window: HWND) {
    let mut at = POINT::default();
    // SAFETY: as above. A window that is gone gets nothing.
    unsafe {
        if GetCursorPos(&mut at).is_ok()
            && WindowFromPoint(at) == window
            && ScreenToClient(window, &mut at).as_bool()
        {
            let at = LPARAM(make_place(at.x, at.y));
            SendMessageW(window, WM_MOUSEMOVE, Some(WPARAM(0)), Some(at));
        }
    }
}

/// A place as messages of the mouse have it.
fn make_place(x: i32, y: i32) -> isize {
    ((y as i16 as isize) << 16) | (x as u16 as isize)
}

/// Windows asks this one during the drag.
#[implement(IDropSource)]
struct Source {
    window: HWND,
    flight: Rc<Option<Flight>>,
    home: Rc<dyn Fn() -> Option<Shape>>,
    /// What is under the pointer takes the files.
    taken: Cell<bool>,
}

impl Source {
    fn go_home(&self) {
        if let Some(flight) = &*self.flight {
            flight.go_home((self.home)());
        }
    }
}

#[allow(non_snake_case)]
impl IDropSource_Impl for Source_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        let other = (keys & (MK_RBUTTON | MK_MBUTTON)).0 != 0;
        if escape.as_bool() || other || !goes_on(self.window) {
            self.go_home();
            pump::give_input_back();
            return DRAGDROP_S_CANCEL;
        }
        if keys.contains(MK_LBUTTON) {
            return S_OK;
        }
        // Not only at the end: a target can be busy with the files for long.
        match (&*self.flight, self.taken.get()) {
            (Some(flight), true) => flight.fade(),
            _ => self.go_home(),
        }
        pump::give_input_back();
        DRAGDROP_S_DROP
    }

    fn GiveFeedback(&self, effect: DROPEFFECT) -> HRESULT {
        let taken = effect != DROPEFFECT_NONE;
        self.taken.set(taken);
        let mut at = POINT::default();
        // SAFETY: plain calls; the cursors belong to Windows.
        unsafe {
            // Over its own window it has not left yet, and is not refused.
            let left = GetCursorPos(&mut at).is_err()
                || GetAncestor(WindowFromPoint(at), GA_ROOT) != self.window;
            let refused = !taken && left;
            if let Some(flight) = &*self.flight {
                flight.refused(refused);
            }
            let cursor = if refused { IDC_NO } else { IDC_ARROW };
            if let Ok(cursor) = LoadCursorW(None, cursor) {
                SetCursor(Some(cursor));
            }
        }
        S_OK
    }
}
