//! Blinksave, a light video downloader. This is its window; the engine is a
//! crate of its own.

pub mod assets;
mod fading;
#[cfg(debug_assertions)]
pub mod fake;
mod gliding;
pub mod lively;
pub mod platform;
mod scale;
pub mod shell;
pub mod theme;
pub mod themes;
pub mod zoom;

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::{Duration, SystemTime},
};

use blinksave_engine::{
    api::{Backend, Command, Update},
    paths::Paths,
    settings::{Settings, SettingsFile},
};
use gpui::{
    App, AppContext as _, DisplayId, Focusable as _, Global, Pixels, Size, TitlebarOptions,
    WindowBounds, WindowOptions, px, size,
};
use gpui_component::{Root, Theme, input::CursorBlink};

use platform::{
    DisplayArea, Instance, InstanceGuard, SavedWindow, animations_enabled, claim_instance,
    fit_window, placement_area, rest_when_idle, say_already_running,
};
use shell::Shell;

pub const NAME: &str = "Blinksave";

/// How long the caret of a field blinks after the last key.
const CARET_RESTS: Duration = Duration::from_secs(5);

const USUAL: Size<Pixels> = size(px(980.), px(720.));
const LEAST: Size<Pixels> = size(px(400.), px(360.));

/// Keeps other copies away. An update takes it to let the next version start.
pub struct OnlyInstance(pub Option<InstanceGuard>);

impl Global for OnlyInstance {}

/// The whole life of the app, in the order in which things must start.
pub fn run() {
    let paths = Paths::from_env();
    // Without the folder the app still opens; only the crash note is lost.
    let _ = fs::create_dir_all(&paths.roaming);
    write_panics_to(paths.roaming.join("crash.txt"));
    let guard = match claim_instance(&paths.roaming) {
        Instance::First(guard) => guard,
        Instance::Second { called: true } => return,
        Instance::Second { called: false } => return say_already_running(),
    };
    themes::use_folder_in(&paths.roaming);
    let (settings, _) = Settings::open(&paths.roaming);
    let settings = for_trials(settings);
    gpui_platform::application()
        .with_assets(assets::Assets)
        .run(move |cx| {
            rest_when_idle();
            cx.set_app_identity(NAME, NAME);
            assets::add_fonts(cx);
            gpui_component::init(cx);
            // It would blink, and draw, for as long as the field has it.
            Theme::update(cx, |theme| {
                theme.cursor_blink = CursorBlink::default().with_idle_timeout(CARET_RESTS);
            });
            shell::bind_keys(cx);
            cx.set_reduce_motion(!animations_enabled());
            open_window(backend(paths.roaming, &settings), settings, cx);
            come_forward_when_asked(guard, cx);
        });
}

/// A release build has no console, so a panic would leave no trace.
fn write_panics_to(path: PathBuf) {
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = write_crash(&path, &info.to_string());
        usual(info);
    }));
}

fn write_crash(path: &Path, what: &str) -> std::io::Result<()> {
    let seconds = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs());
    let version = env!("CARGO_PKG_VERSION");
    let trace = std::backtrace::Backtrace::force_capture();
    fs::write(
        path,
        format!("{NAME} {version}, Unix time {seconds}\n{what}\n\n{trace}\n"),
    )
}

/// Debug builds take the look from `BLINKSAVE_THEME`, `BLINKSAVE_ZOOM` (in
/// percent) and `BLINKSAVE_TAB` (downloads, history or settings).
#[cfg(debug_assertions)]
fn for_trials(mut settings: Settings) -> Settings {
    use blinksave_engine::settings::Tab;

    if let Ok(theme) = std::env::var("BLINKSAVE_THEME") {
        settings.theme = Some(theme);
    }
    if let Some(zoom) = std::env::var("BLINKSAVE_ZOOM")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        settings.zoom = zoom;
    }
    match std::env::var("BLINKSAVE_TAB").as_deref() {
        Ok("downloads") => settings.tab = Tab::Downloads,
        Ok("history") => settings.tab = Tab::History,
        Ok("settings") => settings.tab = Tab::Settings,
        _ => {}
    }
    // Pictures of a scene must not show whose computer this is.
    if std::env::var_os("BLINKSAVE_SCENE").is_some() {
        settings.folder = PathBuf::from("C:\\Users\\Sam\\Downloads");
    }
    settings.tidy();
    settings
}

#[cfg(not(debug_assertions))]
fn for_trials(settings: Settings) -> Settings {
    settings
}

fn backend(data: PathBuf, settings: &Settings) -> Box<dyn Backend> {
    #[cfg(debug_assertions)]
    if let Ok(scene) = std::env::var("BLINKSAVE_SCENE") {
        return Box::new(fake::FakeBackend::new(&scene, settings.clone()));
    }
    let _ = settings;
    Box::new(NoEngine::new(&data))
}

/// Holds the place of the engine until the two are joined. It keeps the
/// settings and does nothing else.
struct NoEngine {
    settings: Mutex<SettingsFile>,
    updates: async_channel::Receiver<Update>,
    _open: async_channel::Sender<Update>,
}

impl NoEngine {
    fn new(data: &Path) -> Self {
        let (_open, updates) = async_channel::unbounded();
        Self {
            settings: Mutex::new(SettingsFile::open(data).0),
            updates,
            _open,
        }
    }
}

impl Backend for NoEngine {
    fn send(&self, command: Command) {
        if let Command::Set(settings) = command {
            let file = self.settings.lock();
            file.unwrap_or_else(PoisonError::into_inner).set(settings);
        }
    }

    fn updates(&self) -> async_channel::Receiver<Update> {
        self.updates.clone()
    }
}

fn open_window(backend: Box<dyn Backend>, settings: Settings, cx: &mut App) {
    let place = settings.window_place.as_deref();
    let (place, usual) = wanted_size(place.and_then(SavedWindow::from_text));
    let (ids, areas): (Vec<_>, Vec<_>) = displays(cx).into_iter().unzip();
    let (display, bounds, maximized) = fit_window(place, &areas, usual, LEAST);
    let options = WindowOptions {
        window_bounds: Some(if maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        }),
        window_min_size: Some(LEAST),
        // GPUI puts a window without a display on the primary one.
        display_id: display.map(|ix| ids[ix]),
        titlebar: Some(TitlebarOptions {
            title: Some(NAME.into()),
            appears_transparent: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    cx.open_window(options, |window, cx| {
        let shell = cx.new(|cx| Shell::new(backend, settings, window, cx));
        shell.focus_handle(cx).focus(window, cx);
        cx.new(|cx| Root::new(shell, window, cx))
    })
    .expect("the window could not be opened");
}

/// Debug builds take the size from `BLINKSAVE_WINDOW`, such as 980x720.
#[cfg(debug_assertions)]
fn wanted_size(place: Option<SavedWindow>) -> (Option<SavedWindow>, Size<Pixels>) {
    let wanted = std::env::var("BLINKSAVE_WINDOW").ok().and_then(|text| {
        let (width, height) = text.split_once('x')?;
        Some(size(px(width.parse().ok()?), px(height.parse().ok()?)))
    });
    match wanted {
        Some(wanted) => (None, wanted),
        None => (place, USUAL),
    }
}

#[cfg(not(debug_assertions))]
fn wanted_size(place: Option<SavedWindow>) -> (Option<SavedWindow>, Size<Pixels>) {
    (place, USUAL)
}

fn displays(cx: &App) -> Vec<(DisplayId, DisplayArea)> {
    let primary = cx.primary_display().map(|display| display.id());
    cx.displays()
        .iter()
        .map(|display| {
            let area = DisplayArea {
                uuid: display
                    .uuid()
                    .map_or_else(|_| String::new(), |id| id.to_string()),
                visible: placement_area(display.bounds(), display.visible_bounds()),
                primary: Some(display.id()) == primary,
            };
            (display.id(), area)
        })
        .collect()
}

/// Starting the app a second time shows the window that is already open.
fn come_forward_when_asked(mut guard: InstanceGuard, cx: &mut App) {
    let (send, receive) = async_channel::unbounded();
    guard.on_signal(move || {
        let _ = send.send_blocking(());
    });
    cx.set_global(OnlyInstance(Some(guard)));
    cx.spawn(async move |cx| {
        while receive.recv().await.is_ok() {
            cx.update(|cx| {
                if let Some(window) = cx.windows().first() {
                    let _ = window.update(cx, |_, window, _| window.activate_window());
                }
            });
        }
    })
    .detach();
}
