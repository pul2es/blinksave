//! The sheet of Downloads. It knows how high each row is, so it draws only
//! those in sight, however many there are.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant, SystemTime},
};

use blinksave_engine::{
    queue::{Job, JobId, State},
    settings::Tab,
};
use gpui::{
    AnyElement, Bounds, Context, Div, ElementId, FocusHandle, InteractiveElement as _,
    IntoElement as _, KeyDownEvent, MouseMoveEvent, ParentElement as _, Pixels, Point, Role,
    ScrollHandle, StatefulInteractiveElement as _, Styled as _, Task, Window, div, point,
    prelude::FluentBuilder as _, rgb, size,
};
use gpui_component::input;

use super::{
    Shell,
    carry::{Hold, Landing},
    first_start::FirstStart,
    line::{Around, line, video_line},
    look::{Look, TOLD_AFTER},
    parts::{Way, bar_beside},
    places::{Fold, Key, Leaving, Places, Row, Slot, part, stack},
    row::Shown,
};
use crate::{fading::Stage, gliding::Glide, scale::ui_scale, theme::over, zoom::px};

/// Below the last row.
const END: f32 = 14.;
/// Rows so far out of sight are drawn as well, as they may slide.
const BEYOND: f32 = 40.;
const FLASH: Duration = Duration::from_millis(150);

pub struct Downloads {
    pub scroll: ScrollHandle,
    pub focus: FocusHandle,
    /// The line that the keyboard is on.
    pub at: Option<Key>,
    /// Its place, for when it goes.
    at_ix: usize,

    looks: HashMap<JobId, Look>,
    pub folds: HashMap<JobId, Fold>,
    /// Videos of a playlist that the user does not want.
    pub unticked: HashSet<JobId>,
    pub first_start: FirstStart,

    /// Saved files that are not there any more.
    pub missing: HashSet<JobId>,
    unsure: bool,
    looking: Option<Task<()>>,

    pub places: Places,
    /// The rows of the last frame.
    rows: Vec<Row>,
    height: f32,
    /// Jobs that are gone and may still fade.
    gone: HashMap<JobId, Job>,
    /// The engine has told the list.
    known: bool,
    /// How it was drawn last: the zoom, and whether tiny.
    drawn: Option<(f32, bool)>,
    emptied: Option<Instant>,

    pub hold: Hold,
    pub landing: Option<Landing>,
    /// A row was let go, and is not in its place.
    pub moved: bool,

    /// The mouse is over the list, and over this line of it.
    inside: bool,
    hovered: Option<Key>,
    pub glide: Glide<Key>,

    /// So many links were added, and their rows have not come yet.
    pub expected: usize,
    /// To be brought into sight.
    wanted: Option<Key>,
    flash: Option<(Key, Instant)>,

    pub refused: Option<&'static str>,
    pub filled: Way,
    pub clearable: Way,
    /// Something will look otherwise then, without any news.
    wake: Option<(Instant, Task<()>)>,
}

impl Downloads {
    pub fn new(focus: FocusHandle) -> Self {
        Self {
            scroll: ScrollHandle::new(),
            focus,
            at: None,
            at_ix: 0,
            looks: HashMap::new(),
            folds: HashMap::new(),
            unticked: HashSet::new(),
            first_start: FirstStart::default(),
            missing: HashSet::new(),
            unsure: false,
            looking: None,
            places: Places::default(),
            rows: Vec::new(),
            height: 0.,
            gone: HashMap::new(),
            known: false,
            drawn: None,
            emptied: None,
            hold: Hold::None,
            landing: None,
            moved: false,
            inside: false,
            hovered: None,
            glide: Glide::default(),
            expected: 0,
            wanted: None,
            flash: None,
            refused: None,
            filled: Way::default(),
            clearable: Way::default(),
            wake: None,
        }
    }

    // ---- Places on the screen ----

    /// A place in the window, counted from the top of the list.
    pub fn in_list(&self, at: Point<Pixels>) -> Point<f32> {
        let from = self.scroll.bounds().origin + self.scroll.offset();
        let at = at - from;
        point(at.x.as_f32() / ui_scale(), at.y.as_f32() / ui_scale())
    }

    fn view(&self) -> f32 {
        self.scroll.bounds().size.height.as_f32() / ui_scale()
    }

    /// How far it is scrolled.
    fn scrolled(&self) -> f32 {
        -self.scroll.offset().y.as_f32() / ui_scale()
    }

    fn scroll_to(&self, y: f32) {
        let y = y.clamp(0., (self.height + END - self.view()).max(0.));
        self.scroll.set_offset(point(gpui::px(0.), px(-y)));
    }

    /// Says whether there was room for it.
    pub fn scroll_by(&self, way: f32) -> bool {
        let before = self.scrolled();
        self.scroll_to(before + way);
        (self.scrolled() - before).abs() > 0.01
    }

    /// How deep a place is in the zones of this height at the upper and the
    /// lower edge.
    pub fn beyond_edges(&self, at: Point<Pixels>, edge: f32) -> (f32, f32) {
        let y = self.in_list(at).y - self.scrolled();
        let above = (edge - y).clamp(0., edge);
        (above, (y - self.view() + edge).clamp(0., edge))
    }

    /// Where the row was drawn.
    pub fn row_top(&self, key: Key) -> Option<f32> {
        let row = self.rows.iter().find(|row| row.slot.key == key)?;
        Some(self.places.top(&row.slot))
    }

    /// Where a line is at rest, also one in a playlist, and its height.
    fn line_at(&self, key: Key) -> Option<(f32, f32)> {
        self.rows.iter().find_map(|row| {
            if row.slot.key == key {
                return Some((row.slot.top, row.slot.height));
            }
            let video = row.videos.iter().find(|video| video.key == key)?;
            Some((row.slot.top + row.slot.height + video.top, video.height))
        })
    }

    pub fn bounds_of(&self, key: Key) -> Option<Bounds<Pixels>> {
        let (top, height) = self.line_at(key)?;
        let view = self.scroll.bounds();
        Some(Bounds::new(
            view.origin + self.scroll.offset() + point(gpui::px(0.), px(top)),
            size(view.size.width, px(height)),
        ))
    }

    /// Scrolls so far that the line can be seen.
    pub fn reveal(&self, key: Key) {
        let Some((top, height)) = self.line_at(key) else {
            return;
        };
        let (from, view) = (self.scrolled(), self.view());
        if top < from {
            self.scroll_to(top);
        } else if top + height > from + view - END {
            self.scroll_to((top + height + END - view).min(top));
        }
    }

    /// All lines that can be reached, from top to bottom.
    pub fn lines(&self) -> Vec<Key> {
        let open = |row: &Row| row.slot.key.job().is_some_and(|id| self.is_open(id));
        let lines = self.rows.iter().flat_map(|row| {
            let videos = if open(row) { &row.videos[..] } else { &[] };
            std::iter::once(&row.slot).chain(videos)
        });
        lines.map(|slot| slot.key).collect()
    }

    fn is_open(&self, id: JobId) -> bool {
        self.folds.get(&id).is_some_and(|fold| fold.on)
    }

    fn line_under(&self, at: Point<Pixels>) -> Option<Key> {
        let y = self.in_list(at).y;
        self.rows.iter().find_map(|row| {
            let y = y - self.places.top(&row.slot);
            if (0. ..row.slot.height).contains(&y) {
                return Some(row.slot.key);
            }
            let y = y - row.slot.height;
            if !(0. ..row.opened()).contains(&y) {
                return None;
            }
            let on = |video: &&Slot| (video.top..video.top + video.height).contains(&y);
            row.videos.iter().find(on).map(|video| video.key)
        })
    }

    /// From where to where rows are drawn.
    fn span(&self) -> (f32, f32) {
        let from = self.scrolled() - BEYOND;
        (from, from + self.view() + 2. * BEYOND)
    }

    // ---- News ----

    /// The sheet does not show any more.
    pub fn hidden(&mut self) {
        self.places = Places::default();
        self.hold = Hold::None;
        self.landing = None;
        self.drawn = None;
        self.emptied = None;
        self.inside = false;
        self.wake = None;
        // Files can go while nobody looks.
        self.unsure = true;
    }

    pub fn look_for_files(&mut self) {
        self.unsure = true;
    }

    fn wake_at(&mut self, when: Instant, now: Instant, cx: &mut Context<Shell>) {
        if self.wake.as_ref().is_some_and(|(old, _)| *old == when) {
            return;
        }
        let after = when.saturating_duration_since(now);
        let timer = cx.background_executor().timer(after);
        let task = cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |_, cx| cx.notify());
        });
        self.wake = Some((when, task));
    }

    /// Lets go of the jobs that have faded.
    fn forget_gone(&mut self) {
        let leaving = self.places.leaving.iter();
        let fading: HashSet<_> = leaving
            .filter_map(|leaving| leaving.row.slot.key.job())
            .collect();
        for (id, job) in std::mem::take(&mut self.gone) {
            let of_fading = job.group.is_some_and(|group| fading.contains(&group));
            if fading.contains(&id) || of_fading {
                self.gone.insert(id, job);
            } else {
                self.looks.remove(&id);
                self.folds.remove(&id);
                self.unticked.remove(&id);
                self.missing.remove(&id);
            }
        }
    }

    /// If the line of the keyboard is gone, the one in its place has it.
    fn follow_keyboard(&mut self) {
        let Some(at) = self.at else {
            return;
        };
        let lines = self.lines();
        match lines.iter().position(|key| *key == at) {
            Some(ix) => self.at_ix = ix,
            None => {
                let last = lines.len().saturating_sub(1);
                self.at = lines.get(self.at_ix.min(last)).copied();
            }
        }
    }

    /// The jobs in sight.
    fn in_sight(&self) -> HashSet<JobId> {
        let (from, to) = self.span();
        let seen = |top: f32, height: f32| top < to && top + height > from;
        let mut jobs = HashSet::new();
        for row in &self.rows {
            let top = self.places.top(&row.slot);
            if !seen(top, row.whole()) {
                continue;
            }
            jobs.extend(row.slot.key.job());
            if row.open > 0. {
                let top = top + row.slot.height;
                let videos = row.videos.iter();
                let videos = videos.filter(|video| seen(top + video.top, video.height));
                jobs.extend(videos.filter_map(|video| video.key.job()));
            }
        }
        jobs
    }
}

impl Shell {
    // ---- News from the engine ----

    /// `old` is the job as it was before.
    pub(super) fn job_told(&mut self, id: JobId, old: Option<&Job>, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let Some(job) = self.jobs.get(&id) else {
            return;
        };
        let list = &mut self.downloads;
        list.gone.remove(&id);
        match list.looks.get_mut(&id) {
            Some(look) => look.hear(job, now, cx),
            None => {
                list.looks.insert(id, Look::new(job, now));
            }
        }
        let saved = |job: &Job| matches!(job.state, State::Saved(_));
        if saved(job) != old.is_some_and(saved) {
            list.missing.remove(&id);
            list.unsure = true;
        }
        // The videos have been chosen.
        if job.state != State::Ready
            && old.is_some_and(|old| old.state == State::Ready)
            && list.folds.contains_key(&id)
        {
            self.fold(id, Some(false), cx);
        }
    }

    pub(super) fn order_told(&mut self, order: Vec<JobId>, cx: &mut Context<Self>) {
        let is_row = |id: &&JobId| self.jobs.get(id).is_some_and(|job| job.group.is_none());
        if self.downloads.expected > 0 {
            let new = order.iter().filter(is_row);
            let new: Vec<_> = new.filter(|id| !self.order.contains(id)).collect();
            if let Some(last) = new.last() {
                self.downloads.wanted = Some(Key::Job(**last));
            }
            self.downloads.expected = self.downloads.expected.saturating_sub(new.len());
        }
        for id in &order {
            let Some(group) = self.jobs.get(id).and_then(|job| job.group) else {
                continue;
            };
            let header = self.jobs.get(&group);
            let ready = header.is_some_and(|job| job.state == State::Ready);
            let folds = &mut self.downloads.folds;
            folds.entry(group).or_insert_with(|| Fold::done(ready));
        }
        self.order = order;
        self.downloads.known = true;
        cx.notify();
    }

    pub(super) fn job_gone(&mut self, id: JobId) {
        self.order.retain(|other| *other != id);
        if let Some(job) = self.jobs.remove(&id) {
            self.downloads.gone.insert(id, job);
        }
    }

    /// The link is on the list already.
    pub(super) fn show_job(&mut self, id: JobId, window: &mut Window, cx: &mut Context<Self>) {
        self.downloads.expected = self.downloads.expected.saturating_sub(1);
        self.show_tab(Tab::Downloads, false, window, cx);
        let group = self.jobs.get(&id).and_then(|job| job.group);
        let shut = group.filter(|group| !self.downloads.is_open(*group));
        let key = Key::Job(shut.unwrap_or(id));
        self.downloads.wanted = Some(key);
        self.downloads.flash = Some((key, cx.background_executor().now()));
        cx.notify();
    }

    // ---- Playlists ----

    pub(super) fn is_playlist(&self, id: JobId) -> bool {
        self.downloads.folds.contains_key(&id)
    }

    pub(super) fn videos_of(&self, header: JobId) -> Vec<&Job> {
        let jobs = self.order.iter().filter_map(|id| self.jobs.get(id));
        jobs.filter(|job| job.group == Some(header)).collect()
    }

    /// Those that the user wants.
    pub(super) fn picked(&self, header: JobId) -> Vec<JobId> {
        let videos = self.videos_of(header).into_iter().map(|job| job.id);
        videos
            .filter(|id| !self.downloads.unticked.contains(id))
            .collect()
    }

    pub(super) fn tick(&mut self, id: JobId, cx: &mut Context<Self>) {
        let unticked = &mut self.downloads.unticked;
        if !unticked.remove(&id) {
            unticked.insert(id);
        }
        cx.notify();
    }

    pub(super) fn tick_all(&mut self, header: JobId, cx: &mut Context<Self>) {
        let videos: Vec<_> = self.videos_of(header).iter().map(|job| job.id).collect();
        let unticked = &mut self.downloads.unticked;
        if videos.iter().any(|id| unticked.contains(id)) {
            unticked.retain(|id| !videos.contains(id));
        } else {
            unticked.extend(videos);
        }
        cx.notify();
    }

    /// `open`: None turns it round.
    pub(super) fn fold(&mut self, header: JobId, open: Option<bool>, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let Some(fold) = self.downloads.folds.get_mut(&header) else {
            return;
        };
        let open = open.unwrap_or(!fold.on);
        if cx.reduce_motion() {
            *fold = Fold::done(open);
        } else {
            fold.turn(open, now);
        }
        cx.notify();
    }

    // ---- A frame ----

    pub(super) fn no_tools(&self) -> bool {
        self.tools.iter().any(|tool| tool.version.is_none())
    }

    fn lay_out(&mut self, now: Instant) -> Vec<Row> {
        let tiny = self.tiny();
        let height = if tiny { 76. } else { 88. };
        let mut rows = Vec::new();
        if self.downloads.first_start.shows(now) {
            rows.push(Row::new(Key::Tools, height));
        }
        let mut places = HashMap::new();
        for job in self.rows() {
            let ready = job.state == State::Ready;
            // The buttons have a line of their own.
            let height = if ready && tiny { 105. } else { height };
            let mut row = Row::new(Key::Job(job.id), height);
            if let Some(fold) = self.downloads.folds.get(&job.id) {
                row.open = fold.open(now);
                let all = Key::All(job.id);
                let before = || self.downloads.rows.iter().flat_map(|row| &row.videos);
                // It stays while the videos go away after the choice.
                let goes = !fold.on && fold.moves(now);
                if ready || goes && before().any(|slot| slot.key == all) {
                    row.push(all, 36.);
                }
            }
            places.insert(job.id, rows.len());
            rows.push(row);
        }
        for id in &self.order {
            let group = self.jobs.get(id).and_then(|job| job.group);
            if let Some(ix) = group.and_then(|group| places.get(&group)) {
                rows[*ix].push(Key::Job(*id), 48.);
            }
        }
        rows
    }

    /// Goes on to this frame.
    fn prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let still = cx.reduce_motion();
        let (scale, tiny) = (ui_scale(), self.tiny());
        let list = &mut self.downloads;
        let before = list.drawn.replace((scale, tiny));
        if before.is_none_or(|(_, was_tiny)| was_tiny != tiny) {
            list.places = Places::default();
        }
        if let Some((old, _)) = before
            && old != scale
        {
            // The same rows stay in sight.
            let offset = list.scroll.offset();
            list.scroll
                .set_offset(point(offset.x, offset.y * (scale / old)));
        }

        let mut rows = self.lay_out(now);
        self.carry_on(&mut rows, now, window, cx);
        let height = stack(&mut rows);
        let carried = self.carried().is_some();
        let list = &mut self.downloads;
        let had_rows = !list.rows.is_empty();
        (list.rows, list.height) = (rows, height);
        let from = list.scrolled();
        // Before the first frame it has no height.
        if list.view() > 0. {
            list.scroll_to(from);
            if let Some(key) = list.wanted.take() {
                list.reveal(key);
            }
        }
        if !carried {
            let by = list.scrolled() - from;
            let moved = std::mem::take(&mut list.moved);
            list.places.follow(&list.rows, by, moved, now, still);
        }
        let folds = list.folds.values().any(|fold| fold.moves(now));
        if list.places.moves() || folds {
            window.request_animation_frame();
        }
        if !list.rows.is_empty() {
            list.emptied = None;
        } else if had_rows && !still {
            list.emptied = Some(now);
        }
        list.forget_gone();
        list.follow_keyboard();
        let mouse = window.mouse_position();
        let free = list.inside && matches!(list.hold, Hold::None);
        list.hovered = free.then(|| list.line_under(mouse)).flatten();

        let finished = self.rows().any(|job| matches!(job.state, State::Saved(_)));
        self.downloads.clearable.turn(finished, cx);
        self.update_looks(now, window, cx);
        self.look_for_missing(cx);
    }

    /// Moves the bars and writes the words of what is in sight.
    fn update_looks(&mut self, now: Instant, window: &mut Window, cx: &mut Context<Self>) {
        let (tiny, still) = (self.tiny(), cx.reduce_motion());
        let track = self.track_width();
        let seen = self.downloads.in_sight();
        let no_tools = self.no_tools();
        let mut looks = std::mem::take(&mut self.downloads.looks);
        let mut wake: Option<Duration> = None;
        let mut sooner = |after: Duration| {
            wake = Some(wake.map_or(after, |wake| wake.min(after)));
        };
        for (id, look) in &mut looks {
            let Some(job) = self.jobs.get(id).filter(|_| seen.contains(id)) else {
                look.bar.jump();
                continue;
            };
            if still {
                look.bar.jump();
            } else if look.bar.step(track, now) {
                window.request_animation_frame();
            }
            let missing = self.downloads.missing.contains(id);
            if job.group.is_some() {
                look.tell(tiny, now, || video_line(job, tiny, missing));
                continue;
            }
            let around = Around {
                videos: self.together(*id),
                speed: look.speed(),
                tiny,
                slow: look.slow(now),
                missing,
                no_tools,
            };
            match &job.state {
                State::Reading | State::Starting | State::Pausing if !around.slow => {
                    sooner((look.since + TOLD_AFTER).saturating_duration_since(now));
                }
                State::Offline { again_at } => {
                    let left = again_at.duration_since(SystemTime::now());
                    let left = left.unwrap_or_default().as_secs_f64();
                    if left > 0. {
                        // A little later, so that the next second has come.
                        let next = left - (left.ceil() - 1.) + 0.01;
                        sooner(Duration::from_secs_f64(next));
                    }
                }
                _ => {}
            }
            look.tell(tiny, now, || line(job, &around));
        }
        self.downloads.looks = looks;
        let tools = &mut self.downloads.first_start;
        if still {
            tools.bar.jump();
        } else if tools.bar.step(track, now) {
            window.request_animation_frame();
        }
        if let Some(stays) = tools.stays(now) {
            sooner(stays);
        }
        match wake {
            Some(after) => self.downloads.wake_at(now + after, now, cx),
            None => self.downloads.wake = None,
        }
    }

    /// How wide the bar of a row is.
    fn track_width(&self) -> f32 {
        let column = self.downloads.scroll.bounds().size.width.as_f32() / ui_scale();
        let column = (column - 2. * self.side()).min(860.);
        let rest = if self.tiny() { 80. + 24. } else { 114. + 28. };
        (column - rest - 55.).max(1.)
    }

    /// Looks for the saved files on a thread, as a drive can take its time.
    fn look_for_missing(&mut self, cx: &mut Context<Self>) {
        if !self.downloads.unsure || self.downloads.looking.is_some() {
            return;
        }
        self.downloads.unsure = false;
        let saved = self.jobs.values().filter_map(|job| match &job.state {
            State::Saved(file) => Some((job.id, file.path.clone())),
            _ => None,
        });
        let saved: Vec<_> = saved.collect();
        if saved.is_empty() {
            return;
        }
        let (tell, told) = async_channel::bounded(1);
        let look = move || {
            // If nobody can tell, it is taken to be there.
            let gone = saved
                .into_iter()
                .filter(|(_, path)| matches!(path.try_exists(), Ok(false)));
            let _ = tell.try_send(gone.map(|(id, _)| id).collect::<HashSet<_>>());
        };
        let thread = std::thread::Builder::new().name("look for files".into());
        if thread.spawn(look).is_err() {
            return;
        }
        self.downloads.looking = Some(cx.spawn(async move |this, cx| {
            let missing = told.recv().await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.downloads.looking = None;
                this.downloads.missing = missing;
                cx.notify();
            });
        }));
    }

    // ---- Drawing ----

    pub(super) fn downloads_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        self.prepare(window, cx);
        let clear = self.clear_button(window, cx);
        let field = self.link_field(window, cx);
        let field = self
            .field_box_with(field, self.downloads.refused, clear)
            .capture_action(cx.listener(|this, _: &input::MoveDown, window, cx| {
                if this.enter_list(window, cx) {
                    cx.stop_propagation();
                }
            }));
        #[cfg(debug_assertions)]
        let field = field.capture_action(cx.listener(|this, _: &input::Paste, window, cx| {
            this.paste_of_trial(window, cx);
        }));
        let sheet = div()
            // Before a field can take it.
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" && this.carried().is_some() {
                    this.let_go(false, cx);
                    cx.stop_propagation();
                }
            }))
            .child(field);
        let list = &self.downloads;
        if !list.known {
            return sheet;
        }
        if list.rows.is_empty() && list.places.leaving.is_empty() {
            return sheet.child(self.empty_downloads(list.emptied, window, cx));
        }
        sheet.child(self.list(window, cx))
    }

    fn list(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let list = &self.downloads;
        let p = &self.palette;
        let edge = self.overhang();
        let rows = self.draw_rows(window, cx);
        // Where the row in the hand would land.
        let free = self.carried().map(|carry| {
            div()
                .absolute()
                .top(px(carry.home))
                .left(px(-edge))
                .right(px(-edge))
                .h(px(carry.height))
                .rounded(px(12.))
                .bg(over(p.accent, 0.1))
        });
        let content = div()
            .relative()
            .h(px(list.height + END))
            .child(list.glide.ground(p.over(0.07), px(12.)))
            .children(free)
            .children(rows);
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .id("downloads-list")
                    .role(Role::List)
                    .aria_label("Downloads")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&list.scroll)
                    .track_focus(&list.focus)
                    .tab_index(0)
                    .on_key_down(cx.listener(Self::list_key))
                    .on_hover(cx.listener(|this, inside, _, cx| {
                        this.downloads.inside = *inside;
                        cx.notify();
                    }))
                    .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                        let under = this.downloads.line_under(e.position);
                        if under != this.downloads.hovered {
                            cx.notify();
                        }
                    }))
                    .child(self.column().child(content)),
            )
            .child(self.hands(cx))
            .child(bar_beside(&list.scroll, 4., p))
    }

    /// The line that is picked, by the mouse or by the keyboard, and whether
    /// it has a ring.
    fn picked_line(&self, window: &Window, cx: &Context<Self>) -> (Option<Key>, bool) {
        let list = &self.downloads;
        if let Some(ElementId::NamedInteger(_, id)) = self.menu.as_ref().map(|menu| menu.key()) {
            return (Some(Key::Job(JobId(*id))), false);
        }
        if window.last_input_was_keyboard() && list.focus.contains_focused(window, cx) {
            return (list.at, list.focus.is_focused(window));
        }
        (list.hovered, false)
    }

    fn draw_rows(&self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let list = &self.downloads;
        let now = cx.background_executor().now();
        let (from, to) = list.span();
        let seen = |top: f32, height: f32| top < to && top + height > from;
        let (picked, ringed) = self.picked_line(window, cx);
        let shown = |slot: &Slot| {
            let (opacity, above) = list.places.arrival(slot.key, now);
            Shown {
                top: list.places.top(slot) + above,
                height: slot.height,
                opacity,
                lit: picked == Some(slot.key),
                ringed: ringed && picked == Some(slot.key),
                current: list.at == Some(slot.key),
            }
        };
        // What is in the hand, or was, lies on the others.
        let carried = self.carried().map(|carry| Key::Job(carry.id));
        let landing = list.landing.as_ref().map(|landing| Key::Job(landing.id));
        let on_top = |row: &&Row| [carried, landing].contains(&Some(row.slot.key));
        let (top, below): (Vec<_>, Vec<_>) = list.rows.iter().partition(on_top);

        let mut drawn = Vec::new();
        for row in below.into_iter().chain(top) {
            let place = list.places.top(&row.slot);
            if !seen(place, row.whole()) {
                continue;
            }
            drawn.extend(self.draw_line(row, &row.slot, shown(&row.slot), window, cx));
            if row.open == 0. || row.videos.is_empty() {
                continue;
            }
            let block = place + row.slot.height;
            let videos = row.videos.iter();
            let videos = videos.filter(|slot| seen(block + list.places.top(slot), slot.height));
            let mut videos: Vec<_> = videos
                .filter_map(|slot| self.draw_line(row, slot, shown(slot), window, cx))
                .collect();
            for leaving in &list.places.leaving {
                if leaving.of.is_some() && leaving.of == row.slot.key.job() {
                    videos.extend(self.draw_leaving(leaving, now, window, cx));
                }
            }
            let edge = self.overhang();
            let block = div()
                .absolute()
                .top(px(block))
                .left(px(-edge))
                .right(px(-edge))
                .h(px(row.opened()))
                .when(row.open < 1., |d| d.overflow_hidden())
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left(px(edge))
                        .right(px(edge))
                        .children(videos),
                );
            drawn.push(block.into_any_element());
        }
        for leaving in &list.places.leaving {
            if leaving.of.is_none() {
                drawn.extend(self.draw_leaving(leaving, now, window, cx));
            }
        }
        drawn
    }

    fn draw_leaving(
        &self,
        leaving: &Leaving,
        now: Instant,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let slot = &leaving.row.slot;
        let (opacity, above) = leaving.rest(now);
        let shown = Shown {
            top: slot.top + above,
            height: slot.height,
            opacity,
            lit: false,
            ringed: false,
            current: false,
        };
        let line = self.draw_line(&leaving.row, slot, shown, window, cx)?;
        let stage = Stage {
            shown: opacity,
            live: false,
        };
        Some(stage.picture(line))
    }

    /// `row` is the one that has the line `slot`.
    fn draw_line(
        &self,
        row: &Row,
        slot: &Slot,
        shown: Shown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let list = &self.downloads;
        let now = cx.background_executor().now();
        let id = match slot.key {
            Key::Tools => {
                let row = self.tools_row(shown, window, cx);
                return Some(row.into_any_element());
            }
            Key::All(header) => {
                let row = self.all_row(header, shown, cx);
                return Some(row.into_any_element());
            }
            Key::Job(id) => id,
        };
        let job = self.jobs.get(&id).or_else(|| list.gone.get(&id))?;
        let look = list.looks.get(&id)?;
        if job.group.is_some() {
            let first = row.videos.first();
            let choosing = first.is_some_and(|first| first.key.job().is_none());
            let row = self.video_row(job, look, choosing, shown, window, cx);
            return Some(row.into_any_element());
        }
        // Nothing shows through a row in the hand.
        let landing = list.landing.as_ref().filter(|landing| landing.id == id);
        let ground = match self.carried() {
            Some(carry) if carry.id == id => Some(1.),
            _ => landing.and_then(|landing| landing.ground(now)),
        };
        let flash = list.flash.filter(|(key, _)| *key == slot.key);
        let flash = flash
            .map(|(_, since)| 1. - part(Some(since), FLASH, now))
            .filter(|left| *left > 0. && !cx.reduce_motion());
        if flash.is_some() || landing.is_some() && ground.is_some() {
            window.request_animation_frame();
        }
        let row = self.job_row(job, look, shown, window, cx);
        Some(
            row.rounded(px(12.))
                .when_some(ground, |d, left| {
                    d.bg(gpui::Hsla::from(rgb(self.carried_ground())).opacity(left))
                })
                .when_some(flash, |d, left| d.bg(self.palette.over(0.1 * left)))
                .into_any_element(),
        )
    }
}
