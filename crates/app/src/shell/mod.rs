//! The window: tabs, the sheet below them, and what floats over both.

mod acts;
mod app_update;
mod bar;
mod calm;
mod carry;
pub mod controls;
mod days;
pub mod dialog;
mod downloads;
mod drag_out;
mod empty;
mod field;
mod files;
mod first_start;
mod history;
mod history_lines;
mod keys;
mod lead;
mod licences;
mod line;
mod link_field;
mod list_keys;
mod look;
mod looking;
pub mod menu;
mod outline;
pub mod parts;
mod pickers;
pub mod picture;
mod places;
mod restart;
mod row;
mod row_menu;
mod settings;
mod tabs;
mod telling;
mod theme_tiles;
mod tile;
pub mod toast;
pub mod words;

pub use keys::{SHORTCUTS, bind_keys};
pub use restart::Updating;

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use blinksave_engine::{
    api::{Backend, Command, FirefoxStatus, Note, Update},
    app_update::AppUpdateState,
    history::HistoryEntry,
    queue::{Job, JobId, State},
    settings::{Settings, Tab},
    tools::ToolStatus,
};
use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, MouseDownEvent, ParentElement as _, Render, Styled as _, Task, Window, div,
    prelude::FluentBuilder as _, rgb,
};
use gpui_component::input::{InputEvent, InputState};

use crate::{
    fading::Fading,
    platform::{SavedWindow, animations_enabled, frame_drawn, leaving},
    scale::set_ui_scale,
    theme::{FONT, Palette, look},
    themes::{self, themes},
    zoom::{Layout, px},
};
use dialog::OpenQuestion;
use downloads::Downloads;
use drag_out::Held;
use history::HistoryPage;
use keys::ZoomNote;
use licences::Licences;
use menu::OpenMenu;
use parts::{Spot, motion, spot};
use picture::Pictures;
use restart::Restart;
use settings::SettingsPage;
use tabs::Gliding;
use telling::Telling;
use toast::{Action, Toast};

pub struct Shell {
    backend: Box<dyn Backend>,

    // What the engine has told last.
    jobs: HashMap<JobId, Job>,
    /// All jobs from top to bottom, the videos of a playlist after its header.
    order: Vec<JobId>,
    /// The oldest first.
    history: Vec<HistoryEntry>,
    tools: Vec<ToolStatus>,
    firefox: Option<FirefoxStatus>,
    /// Changed only here, except for what the engine remembers for itself.
    settings: Settings,

    link: Entity<InputState>,
    search: Entity<InputState>,
    history_page: HistoryPage,
    settings_page: SettingsPage,
    /// What the updater of the app has told last.
    app_update: Option<AppUpdateState>,
    /// When it said that a new version is ready.
    ready_since: Option<Instant>,
    /// `None` in a scene.
    updating: Option<Updating>,
    restart: Restart,
    telling: Telling,
    tab_focus: [FocusHandle; 3],
    /// The field was reached by key, so it shows that it has the keyboard.
    ringed: bool,

    downloads: Downloads,
    pictures: Pictures,
    /// Files that the mouse has taken, to drag them into another program.
    held: Option<Held>,
    /// The last press has become a drag, so it is no click any more.
    dragged: bool,

    menu: Fading<OpenMenu>,
    menu_shut: menu::Shut,
    /// Where the button of the open menu is in this frame.
    menu_at: Spot,
    question: Fading<OpenQuestion>,
    licences: Fading<Licences>,
    toast: Option<Toast>,
    zoom_note: Option<ZoomNote>,
    /// What the wheel has turned towards the next step.
    wheel_rest: f32,

    palette: Palette,
    /// The colours from before a change of the theme, and when that was.
    old_palette: Option<(Palette, Instant)>,
    /// Of the window, at 100 % zoom.
    width: f32,
    /// The place of the window that is not written down yet, and what waits for
    /// it to rest.
    place: Option<String>,
    place_timer: Option<Task<()>>,
    /// When the sheet that shows came in.
    shown_since: Option<Instant>,
    history_popped: Option<Instant>,
    gliding: Rc<RefCell<Gliding>>,
    tab_at: Spot,
    sheet_at: Spot,
}

impl Drop for Shell {
    fn drop(&mut self) {
        self.closing();
        // The engine finishes its work after this, without a window.
        leaving();
    }
}

impl Shell {
    pub fn new(
        backend: Box<dyn Backend>,
        updating: Option<Updating>,
        settings: Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe_window_bounds(window, Self::resized).detach();
        Self::answer_notifications(window, cx);
        cx.observe_window_activation(window, |this, window, cx| {
            cx.set_reduce_motion(!animations_enabled());
            this.downloads.look_for_files();
            this.history_page.look_again();
            this.window_activated(window, cx);
            if window.is_window_active() {
                this.look_at_clipboard(cx);
            }
            // The user can come back from a file of a theme.
            if window.is_window_active() && themes::reload() {
                this.show_theme(cx);
            }
        })
        .detach();
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            let _ = this.update(cx, |this, _| this.closing());
            true
        });
        cx.on_focus_lost(window, |this, window, cx| {
            // What had the focus is gone. The shortcuts need it somewhere.
            this.give_back(None, window, cx);
        })
        .detach();
        let mut field = |placeholder: &'static str| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            let focus = input.focus_handle(cx);
            cx.on_focus(&focus, window, |this, window, cx| {
                this.ringed = window.last_input_was_keyboard();
                cx.notify();
            })
            .detach();
            input
        };
        let (link, search) = (field(link_field::EMPTY), field("Search history"));
        cx.subscribe_in(&link, window, |this, _, event, window, cx| {
            this.link_changed(event, window, cx);
        })
        .detach();
        cx.subscribe(&search, |this, _, e: &InputEvent, cx| {
            if matches!(e, InputEvent::Change) {
                this.search_history(cx);
            }
        })
        .detach();
        let mut shell = Self {
            jobs: HashMap::new(),
            order: Vec::new(),
            history: Vec::new(),
            tools: Vec::new(),
            firefox: None,
            link,
            search,
            history_page: HistoryPage::new(cx),
            settings_page: SettingsPage::new(cx),
            app_update: None,
            ready_since: None,
            updating,
            restart: Restart::No,
            telling: Telling::default(),
            tab_focus: std::array::from_fn(|_| cx.focus_handle()),
            ringed: false,
            downloads: Downloads::new(cx.focus_handle()),
            pictures: Pictures::new(cx),
            held: None,
            dragged: false,
            menu: Fading::default(),
            menu_shut: None,
            menu_at: Spot::default(),
            question: Fading::default(),
            licences: Fading::default(),
            toast: None,
            zoom_note: None,
            wheel_rest: 0.,
            palette: theme_named(settings.theme.as_deref()),
            old_palette: None,
            width: 0.,
            place: None,
            place_timer: None,
            shown_since: None,
            history_popped: None,
            gliding: Rc::default(),
            tab_at: Spot::default(),
            sheet_at: Spot::default(),
            settings,
            backend,
        };
        shell.fit(window);
        shell.restyle(cx);
        shell.listen(window, cx);
        shell
    }

    // ---- The engine ----

    /// Applies what the engine says. What has piled up is drawn once.
    fn listen(&self, window: &mut Window, cx: &mut Context<Self>) {
        let updates = self.backend.updates();
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(first) = updates.recv().await {
                let heard = this.update_in(cx, |this, window, cx| {
                    this.apply(first, window, cx);
                    while let Ok(next) = updates.try_recv() {
                        this.apply(next, window, cx);
                    }
                    this.show_in_taskbar(window);
                    this.restart_if_done(cx);
                    cx.notify();
                });
                if heard.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn apply(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        let (before, numbered) = (self.at_work() > 0, self.settings.tab == Tab::Downloads);
        match update {
            Update::Job(job) => {
                let saved = |job: &Job| matches!(job.state, State::Saved(_));
                let (id, now) = (job.id, saved(&job));
                // It is in the history from this moment, and its tab shows that.
                let old = self.jobs.insert(id, job);
                if now && old.as_ref().is_some_and(|old| !saved(old)) {
                    self.history_popped = Some(cx.background_executor().now());
                }
                self.job_told(id, old.as_ref(), window, cx);
            }
            Update::Order(order) => {
                if order != self.order {
                    self.list_changed(window, cx);
                }
                self.order_told(order, cx);
            }
            Update::Gone(id) => {
                self.list_changed(window, cx);
                self.job_gone(id);
            }
            Update::History(entries) => self.set_history(entries, window, cx),
            Update::Tools(tools) => {
                let now = cx.background_executor().now();
                self.downloads.first_start.hear(&tools, now);
                self.tools = tools;
                self.settings_page.tools_asked = None;
            }
            Update::App(state) => self.set_app_update(state, cx),
            Update::Firefox(status) => self.firefox = Some(status),
            // The window has set all the rest itself, and may know better by now.
            Update::Settings(settings) => {
                self.settings.last = settings.last;
                self.settings.firefox_told = settings.firefox_told;
                self.settings.bad_app_version = settings.bad_app_version;
            }
            Update::SettingsRead(settings) => self.take_settings(settings, window, cx),
            Update::FileDeleted { id, outcome } => self.file_deleted(id, outcome, cx),
            Update::Note(note) => self.hear(note, window, cx),
        }
        // The active tab gets the number or loses it.
        if numbered && before != (self.at_work() > 0) {
            self.glide_outline(cx);
        }
    }

    fn hear(&mut self, note: Note, window: &mut Window, cx: &mut Context<Self>) {
        match note {
            Note::UsedFirefox(_) => {
                let settings = Action::new("Settings", |this, window, cx| {
                    this.show_tab(Tab::Settings, true, window, cx);
                });
                self.show_toast("Used your Firefox sign-in", Some(settings), cx);
            }
            Note::QueueRecovered => self.show_toast(
                "The list was damaged. The last good copy is shown.",
                None,
                cx,
            ),
            Note::NotWritten => self.show_toast(
                "Couldn't save the list and the settings: the disk may be full",
                None,
                cx,
            ),
            Note::AlreadyThere(id) => self.show_job(id, window, cx),
            Note::NotALink => self.not_a_link(cx),
            Note::AllDone(saved) => Self::tell_all_done(saved, window, cx),
        }
    }

    pub fn send(&self, command: Command) {
        self.backend.send(command);
    }

    /// Sets something and tells the engine, which writes it down.
    pub fn change_settings(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        let before = self.settings.clone();
        change(&mut self.settings);
        if self.settings != before {
            self.send(Command::Set(self.settings.clone()));
            cx.notify();
        }
    }

    /// The file could not be read at the start, but now it could. What the window
    /// has shown until now were the usual settings.
    fn take_settings(&mut self, settings: Settings, window: &mut Window, cx: &mut Context<Self>) {
        let other_tab = settings.tab != self.settings.tab;
        self.close_menu(window, cx);
        self.settings = settings;
        self.fit(window);
        self.show_theme(cx);
        if other_tab {
            self.give_back(None, window, cx);
        }
    }

    /// Whether files are prepared for editing.
    fn editing(&self) -> bool {
        self.settings.prepare_for_editing
    }

    /// The rows of Downloads from top to bottom. A playlist is one.
    pub fn rows(&self) -> impl Iterator<Item = &Job> {
        let jobs = self.order.iter().filter_map(|id| self.jobs.get(id));
        jobs.filter(|job| job.group.is_none())
    }

    /// How many rows were asked for and are not saved: the number in the tab.
    /// Paused ones are, too. Those that wait for a choice or have failed do
    /// not count.
    fn at_work(&self) -> usize {
        let works = |job: &&Job| match job.state {
            State::Waiting
            | State::Starting
            | State::Running
            | State::Pausing
            | State::Paused
            | State::Live
            | State::Finishing(_)
            | State::Offline { .. } => true,
            State::Reading | State::Ready | State::Saved(_) | State::Failed(_) => false,
        };
        self.rows().filter(works).count()
    }

    // ---- Look and place ----

    /// Applies the theme and the zoom.
    fn restyle(&mut self, cx: &mut Context<Self>) {
        let zoom = self.settings.zoom;
        set_ui_scale(zoom);
        // Not the colours on the way from one theme to another.
        let palette = theme_named(self.settings.theme.as_deref());
        look(&palette, zoom as f32 / 100., cx);
        cx.notify();
    }

    pub fn set_theme(&mut self, name: &str, cx: &mut Context<Self>) {
        self.change_settings(|settings| settings.theme = Some(name.into()), cx);
        self.show_theme(cx);
    }

    /// Goes to the colours of the theme in the settings.
    fn show_theme(&mut self, cx: &mut Context<Self>) {
        let theme = theme_named(self.settings.theme.as_deref());
        if theme != self.palette {
            let old = std::mem::replace(&mut self.palette, theme);
            self.old_palette = Some((old, cx.background_executor().now()));
        }
        self.restyle(cx);
    }

    /// Goes from the old colours to those of the theme.
    fn blend_colours(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((old, since)) = self.old_palette {
            let t = motion(since, window, cx);
            let theme = theme_named(self.settings.theme.as_deref());
            self.palette = theme.coming_from(&old, t);
            if t == 1. {
                self.old_palette = None;
            }
        }
    }

    pub fn layout(&self) -> Layout {
        Layout::for_width(self.width)
    }

    /// Follows the width of the window and the zoom.
    fn fit(&mut self, window: &Window) {
        let zoom = self.settings.zoom as f32 / 100.;
        self.width = window.viewport_size().width.as_f32() / zoom;
    }

    fn resized(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.fit(window);
        self.close_menu(window, cx);
        self.store_place(window, cx);
        cx.notify();
    }

    /// Remembers the place of the window once it rests.
    fn store_place(&mut self, window: &Window, cx: &mut Context<Self>) {
        let place = SavedWindow::of(window, cx);
        // A window that is being closed says at the end that it has no size.
        if place.bounds.size.width <= gpui::px(0.) {
            return;
        }
        self.place = Some(place.to_text());
        self.place_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let _ = this.update(cx, |this, _| this.closing());
        }));
    }

    /// Writes down what still waits. To be called before the engine is shut
    /// down; it can be called any number of times.
    pub fn closing(&mut self) {
        let place = self.place.take();
        if place.is_some() && place != self.settings.window_place {
            self.settings.window_place = place;
            self.send(Command::Set(self.settings.clone()));
        }
    }

    /// Something was closed that had the keyboard from `back`. What lies on top
    /// now gets it.
    fn give_back(&self, back: Option<FocusHandle>, window: &mut Window, cx: &mut Context<Self>) {
        let focus = back.unwrap_or_else(|| self.focus_handle(cx));
        focus.focus(window, cx);
    }

    // ---- The sheet ----

    fn sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let t = self
            .shown_since
            .map_or(1., |since| motion(since, window, cx));
        if self.settings.tab != Tab::Downloads {
            self.downloads.hidden();
        }
        let content = match self.settings.tab {
            Tab::Downloads => self.downloads_sheet(window, cx),
            Tab::History => self.history(window, cx),
            Tab::Settings => self.settings_sheet(window, cx),
        };
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .mx(px(8.))
            .mb(px(8.))
            .overflow_hidden()
            .text_color(rgb(self.palette.ink))
            .child(spot(&self.sheet_at))
            .child(content.size_full().flex().flex_col().opacity(t))
    }
}

/// The theme with this name, or the first one.
pub fn theme_named(name: Option<&str>) -> Palette {
    let known = themes().iter().find(|theme| Some(theme.name) == name);
    *known.unwrap_or(&themes()[0])
}

impl Focusable for Shell {
    /// What lies on top has the keyboard.
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if let Some(open) = self.question.as_ref() {
            return open.focus.clone();
        }
        if let Some(open) = self.menu.as_ref() {
            return open.focus.clone();
        }
        if let Some(open) = self.licences.as_ref() {
            return open.focus.clone();
        }
        match self.settings.tab {
            Tab::Downloads => self.link.focus_handle(cx),
            Tab::History => self.search.focus_handle(cx),
            Tab::Settings => self.settings_page.focus.clone(),
        }
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        frame_drawn();
        self.menu.sweep(cx);
        self.question.sweep(cx);
        self.licences.sweep(cx);
        self.blend_colours(window, cx);
        self.tab_at.set(None);
        self.pictures.sweep(window, cx);
        self.look_for_held();
        if self.settings.tab == Tab::History {
            self.prepare_history(window, cx);
        }
        let covered = self.question.is_some() || self.licences.is_some();
        let toast = self.toast(window, cx);
        div()
            .id("shell")
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(rgb(self.palette.shell))
            .text_color(rgb(self.palette.shell_ink))
            .text_size(px(14.))
            .line_height(px(20.))
            .font_family(FONT)
            .key_context(keys::CONTEXT)
            .capture_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                // Only the press that closes a menu sets it, right after this.
                this.menu_shut = None;
                this.dragged = false;
                if std::mem::take(&mut this.ringed) {
                    cx.notify();
                }
            }))
            .child(self.wheel(cx))
            .children(self.files_in_hand(cx))
            .when(!covered, |d| self.keys(d, cx))
            .child(self.ground())
            .child(self.top_row(window, cx))
            .child(self.sheet(window, cx))
            .children(self.licences_panel(window, cx))
            .children(self.menu(window, cx))
            .children(self.question(window, cx))
            .children(self.zoom_note(window, cx))
            // On top, as it can answer a button of a question.
            .children(toast)
    }
}
