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
    cell::OnceCell,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use async_channel::{Receiver, Sender, TryRecvError};
use blinksave_engine::{
    api::{Backend, Command},
    app_update::{AppUpdate, AppUpdater, Next, Setup, Started, how_started, settle},
    engine::Engine,
    net::Net,
    paths::Paths,
    settings::Settings,
    tools::Sources,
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
use shell::{Shell, Updating};

pub const NAME: &str = "Blinksave";

/// How long the caret of a field blinks after the last key.
const CARET_RESTS: Duration = Duration::from_secs(5);

/// The engine answers within 1.5 s.
pub(crate) const SHUTDOWN: Duration = Duration::from_secs(2);

const USUAL: Size<Pixels> = size(px(980.), px(720.));
const LEAST: Size<Pixels> = size(px(400.), px(360.));

/// Keeps other copies away. An update takes it to let the next version start.
pub struct OnlyInstance(pub Option<InstanceGuard>);

impl Global for OnlyInstance {}

/// The whole life of the app, in the order in which things must start.
pub fn run() {
    platform::from_windows_only();
    let exe = std::env::current_exe().expect("Windows names the running program");
    let started = how_started(std::env::args_os().skip(1));
    let paths = Paths::from_env();
    // First of all, as this may be a new version that fails a moment later.
    if settle(&paths, &exe, &started, &Setup::default()) == Next::Leave {
        return;
    }
    // Without the folder the app still opens; only the crash note is lost.
    let _ = fs::create_dir_all(&paths.roaming);
    // The version before takes this one back, and tells it.
    let is_trial = matches!(started, Started::AfterUpdate(_));
    write_panics_to(paths.roaming.join("crash.txt"), is_trial);
    let Some(guard) = claim(&paths) else { return };
    let (settings, _) = Settings::open(&paths.roaming);
    let updater = Arc::new(AppUpdater::open(&paths, Arc::new(Net::new())));
    let updating = Updating { updater, exe };
    let Some(guard) = put_in_waiting(&updating, &started, &settings, guard, &paths) else {
        return;
    };

    themes::use_folder_in(&paths.roaming);
    let settings = for_trials(settings);
    let engine = Rc::new(OnceCell::new());
    let to_stop = engine.clone();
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
            let (go, wait) = async_channel::bounded(1);
            // The version before may still take this one back, together with the queue.
            let wait = matches!(started, Started::AfterUpdate(_)).then_some(wait);
            let backend = backend(paths, &settings, &updating, wait, &engine);
            open_window(backend, settings, updating, started, go, cx);
            come_forward_when_asked(guard, cx);
        });
    // The window is gone. The process must not end before the queue is written.
    if let Some(engine) = to_stop.get() {
        shut_down(engine);
    }
}

/// The right to be the only one with this data. Without it another copy runs, and the user has
/// been told.
fn claim(paths: &Paths) -> Option<InstanceGuard> {
    match claim_instance(&paths.roaming) {
        Instance::First(guard) => return Some(guard),
        Instance::Second { called: true } => {}
        Instance::Second { called: false } => say_already_running(),
    }
    None
}

/// Puts in an update that has waited for this start. The process ends in here if there is one, so
/// what is given back is the guard for going on as this version.
fn put_in_waiting(
    Updating { updater, exe }: &Updating,
    started: &Started,
    settings: &Settings,
    guard: InstanceGuard,
    paths: &Paths,
) -> Option<InstanceGuard> {
    let wanted = *started == Started::Normally && settings.app_updates && !is_scene();
    // One that did not start here before is put in only if the user asks.
    let is_bad = |new: &AppUpdate| settings.bad_app_version.as_ref() == Some(&new.version);
    let has_one = || updater.ready().is_some_and(|new| !is_bad(&new));
    if !wanted || !has_one() || updater.prepare(exe).is_err() {
        return Some(guard);
    }
    guard.release();
    // It comes back only if nothing could be started, not even this version again.
    updater.swap_and_restart();
    claim(paths)
}

fn shut_down(engine: &Engine) {
    let (answer, done) = async_channel::bounded(1);
    engine.send(Command::Shutdown(answer));
    let end = Instant::now() + SHUTDOWN;
    while done.try_recv() == Err(TryRecvError::Empty) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The window is there, so the user sees that something happens.
static OPEN: AtomicBool = AtomicBool::new(false);

/// A release build has no console, so a panic would leave no trace. What the app cannot go on
/// without is told, and ends it: a window that never came, and the engine. `quietly`: not even
/// then.
fn write_panics_to(path: PathBuf, quietly: bool) {
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = write_crash(&path, &info.to_string());
        usual(info);
        let what = match std::thread::current().name() {
            Some("main") if !OPEN.load(Ordering::Relaxed) => "Couldn't open the window.",
            Some("engine") => {
                "Blinksave has to close, since its downloads stopped working. Open it again to go \
                 on with them."
            }
            _ => return,
        };
        if !quietly {
            platform::say(&format!("{what}\n\nMore about it is in {}", path.display()));
        }
        std::process::exit(1);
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

/// The engine is also left in `kept`, for its end.
fn backend(
    paths: Paths,
    settings: &Settings,
    updating: &Updating,
    go: Option<Receiver<()>>,
    kept: &OnceCell<Arc<Engine>>,
) -> Box<dyn Backend> {
    #[cfg(debug_assertions)]
    if let Ok(scene) = std::env::var("BLINKSAVE_SCENE") {
        return Box::new(fake::FakeBackend::new(&scene, settings.clone()));
    }
    let _ = settings;
    let updater = updating.updater.clone();
    let start = || Arc::new(Engine::start(paths, Sources::default(), updater, go));
    Box::new(kept.get_or_init(start).clone())
}

#[cfg(debug_assertions)]
fn is_scene() -> bool {
    std::env::var_os("BLINKSAVE_SCENE").is_some()
}

#[cfg(not(debug_assertions))]
fn is_scene() -> bool {
    false
}

/// `go` hears when the first frame was drawn.
fn open_window(
    backend: Box<dyn Backend>,
    settings: Settings,
    updating: Updating,
    started: Started,
    go: Sender<()>,
    cx: &mut App,
) {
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
        let real = (!is_scene()).then(|| updating.clone());
        let shell = cx.new(|cx| Shell::new(backend, real, settings, window, cx));
        shell.focus_handle(cx).focus(window, cx);
        if let Started::UpdateFailed(why) = &started {
            shell.update(cx, |shell, cx| shell.show_toast(why.clone(), None, cx));
        }
        // The first of these comes before the frame is on the screen.
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |_, _| after_first_frame(updating, started, go));
        });
        cx.new(|cx| Root::new(shell, window, cx))
    })
    .expect("the window could not be opened");
    OPEN.store(true, Ordering::Relaxed);
}

/// From here on this version counts as one that works. It touches files, so not on the thread of
/// the window.
fn after_first_frame(Updating { updater, exe }: Updating, started: Started, go: Sender<()>) {
    let tell = move || {
        updater.first_frame(&exe, &started);
        platform::tell_version(&exe, env!("CARGO_PKG_VERSION"));
        let _ = go.try_send(());
    };
    let thread = std::thread::Builder::new().name("first-frame".into());
    thread
        .spawn(tell)
        .expect("Windows gives the app its first threads");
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
