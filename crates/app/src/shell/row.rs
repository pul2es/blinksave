//! A row of Downloads: its picture, title, words, bar and buttons, for each
//! state of a download.

use std::time::{Duration, Instant};

use blinksave_engine::{
    queue::{Job, JobId, State, Step},
    ytdlp::{Kind, Problem, SignIn},
};
use gpui::{
    AnyElement, Context, Div, ElementId, FontWeight, InteractiveElement as _, IntoElement as _,
    MouseButton, MouseDownEvent, ParentElement as _, Role, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, Toggled, Window, div, ease_out_quint,
    prelude::FluentBuilder as _, rgb, transparent_black,
};

use super::{
    Shell,
    bar::{CROSSING_STILL, Fill, bar, crossing},
    calm::SOON,
    carry::OPEN_HAND,
    controls::{Ticked, checkbox, none_button, ring, row_button, small_button},
    drag_out::{Files, From, TALL, WIDE},
    line::{Line, begun, title},
    look::LEARNS,
    look::Look,
    parts::{cut_line, cut_title, icon, small_line, tabular, text_width, tip},
    pickers::in_row,
    picture::{Frame, length_label, slips},
    places::{Fold, Key, part},
    row_menu::ROW_MENU,
    tile::is_picture,
    words::length,
};
use crate::{
    lively::Lively,
    scale::ui_scale,
    theme::Palette,
    zoom::{Layout, px},
};

/// The bar of a saved row fades, and then the words move to the middle.
const BAR_GOES: Duration = Duration::from_millis(120);
const TO_MIDDLE: Duration = Duration::from_millis(150);
/// Half of what the bar takes.
const HALF_BAR: f32 = 7.5;

/// Below this width there are no pictures, and the extras are in a menu.
/// The smallest window at 120 % is one of them.
const SLIM: f32 = 340.;
/// Below this one the two buttons stand below each other.
const STACKED: f32 = 280.;

/// How a line of the list looks in this frame.
#[derive(Clone, Copy)]
pub struct Shown {
    pub top: f32,
    pub height: f32,
    pub left: f32,
    /// None: as wide as the column.
    pub width: Option<f32>,
    pub opacity: f32,
    /// The mouse or the keyboard is on it.
    pub lit: bool,
    pub ringed: bool,
    /// The keyboard would go on from here.
    pub current: bool,
}

/// What the main button of a row does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    Download,
    Pause,
    Resume,
    /// Saves it without preparing it for editing.
    Skip,
    StartNow,
    RetryNow,
    StopAndKeep,
    Folder,
    Retry,
    Nightly,
    ChangeFolder,
    Again,
}

impl Act {
    pub fn label(self) -> &'static str {
        match self {
            Act::Download => "Download",
            Act::Pause => "Pause",
            Act::Resume => "Resume",
            Act::Skip => "Skip",
            Act::StartNow => "Start now",
            Act::RetryNow => "Retry now",
            Act::StopAndKeep => "Stop and keep",
            Act::Folder => "Show in folder",
            Act::Retry => "Retry",
            Act::Nightly => "Try the nightly version",
            Act::ChangeFolder => "Change folder",
            Act::Again => "Download again",
        }
    }

    /// Its label where the words of the row do not stand beside it.
    pub fn spoken(self) -> &'static str {
        match self {
            Act::Skip => "Skip preparing",
            act => act.label(),
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Act::Download => "download-simple",
            Act::Pause => "pause",
            Act::Resume | Act::StartNow => "play",
            Act::Skip => "skip-forward",
            Act::StopAndKeep => "stop",
            Act::Folder | Act::ChangeFolder => "folder-open",
            Act::RetryNow | Act::Retry | Act::Nightly | Act::Again => "arrow-clockwise",
        }
    }

    /// The key that does the same, for the tooltip.
    fn key(self) -> &'static str {
        match self {
            Act::Pause | Act::Resume => "Space",
            _ => "Enter",
        }
    }

    /// Whether its button has a word and not only a sign.
    fn in_words(self, tiny: bool, slim: bool) -> bool {
        match self {
            Act::Download | Act::Skip => true,
            Act::Retry => !slim,
            Act::Nightly | Act::ChangeFolder | Act::Again => !tiny,
            _ => false,
        }
    }
}

impl Shell {
    pub(super) fn tiny(&self) -> bool {
        self.layout() == Layout::Tiny
    }

    pub(super) fn slim(&self) -> bool {
        self.width < SLIM
    }

    pub(super) fn stacks(&self) -> bool {
        self.width < STACKED
    }

    /// Whether the button for this has a word.
    fn in_words(&self, act: Act) -> bool {
        act.in_words(self.tiny(), self.slim())
    }

    /// How far the ground of a row reaches beyond the column.
    pub(super) fn overhang(&self) -> f32 {
        if self.tiny() { 10. } else { 12. }
    }

    pub(super) fn main_act(&self, job: &Job) -> Option<Act> {
        Some(match &job.state {
            State::Finishing(Step::Preparing) => Act::Skip,
            State::Reading | State::Finishing(_) => return None,
            State::Ready => Act::Download,
            // Nothing can begin yet.
            State::Waiting if self.no_tools() => return None,
            State::Waiting => Act::StartNow,
            // A recording cannot go on later.
            State::Starting if job.is_live() => return None,
            State::Running if self.together(job.id).is_some_and(|v| v.only_prepares) => Act::Skip,
            State::Starting | State::Running => Act::Pause,
            State::Pausing | State::Paused => Act::Resume,
            State::Live => Act::StopAndKeep,
            State::Offline { .. } => Act::RetryNow,
            State::Saved(_) if self.downloads.missing.contains(&job.id) => Act::Again,
            State::Saved(_) => Act::Folder,
            State::Failed(Problem::SiteChanged) if !self.is_playlist(job.id) => Act::Nightly,
            State::Failed(Problem::DiskFull | Problem::NoAccess) if !self.is_playlist(job.id) => {
                Act::ChangeFolder
            }
            State::Failed(_) => Act::Retry,
        })
    }

    /// What Space does: it pauses, or goes on.
    pub(super) fn turning_act(&self, job: &Job) -> Option<Act> {
        match self.main_act(job)? {
            // A recording cannot go on later.
            Act::Skip => (!job.is_live()).then_some(Act::Pause),
            act @ (Act::Pause | Act::Resume) => Some(act),
            _ => None,
        }
    }

    /// The ground that all lines share: where it is, and that it can be
    /// picked.
    pub(super) fn line_box(
        &self,
        id: impl Into<gpui::ElementId>,
        key: Key,
        shown: Shown,
    ) -> Stateful<Div> {
        let (p, edge) = (&self.palette, self.overhang());
        div()
            .id(id)
            .role(Role::ListItem)
            .absolute()
            .top(px(shown.top))
            .left(px(-edge))
            .right(px(-edge))
            .h(px(shown.height))
            .px(px(edge))
            .opacity(shown.opacity)
            .when(shown.lit, |d| d.child(self.downloads.glide.row(key)))
            // Its menu opens below the title, if it has no button for it.
            .when(!self.slim(), |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(edge + if self.tiny() { 92. } else { 128. }))
                        .top_0()
                        .bottom(px(18.))
                        .w(px(1.))
                        .children(
                            key.job()
                                .and_then(|id| self.menu_anchor(&in_row(ROW_MENU, id))),
                        ),
                )
            })
            .when(shown.current, |d| d.aria_active_descendant())
            .when(shown.ringed, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(12.))
                        .border_2()
                        .border_color(rgb(ring(p))),
                )
            })
    }

    /// `look` is what the window remembers of this job.
    pub(super) fn job_row(
        &self,
        job: &Job,
        look: &Look,
        shown: Shown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (id, tiny, slim) = (job.id, self.tiny(), self.slim());
        let now = cx.background_executor().now();
        let fold = self.downloads.folds.get(&id).copied();
        let ready = job.state == State::Ready;
        let two_lines = ready && tiny;
        let (moment, line, bar_left, shift) = finishing(job, look, now, window, cx);
        let name: SharedString = title(job).into();

        let side = if tiny { 12. } else { 14. };
        let (before, after) = if slim { (0., 8.) } else { (side, side) };
        let (main, ends_with_sign) = self.main_button(job, shown, cx);
        let preparing = job.state == State::Finishing(Step::Preparing);
        // Its words need the room, and the sign for the mouse leaves some.
        let after = if preparing && tiny { 3. } else { after };
        let words = if ready && !tiny && !job.is_post() {
            div()
                .mt(px(6.))
                .h(px(30.))
                .flex()
                .gap(px(6.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .children(self.picks(job, window, cx))
        } else {
            self.second_line(in_row("why", id), &line, moment)
        };
        let progress = self
            .fill(job, look, now, window, cx)
            .filter(|_| bar_left > 0.)
            .map(|fill| {
                let rest = look.rest.draw(window, cx);
                let bar = bar(name.clone(), fill, rest, &self.palette);
                // It keeps its length when a sign takes the place of `Skip`.
                let more = if look.prepares && ends_with_sign {
                    let given = if tiny { after - 3. } else { 0. };
                    skip_width(window) - 23. - given
                } else {
                    0.
                };
                let bar = div().mt(px(11.)).mr(px(more)).child(bar);
                bar.opacity(bar_left)
            });
        let body = div()
            .relative()
            .top(px(shift))
            .flex_1()
            .min_w_0()
            .ml(px(before))
            .mr(px(after))
            .child(self.title_line(job, name.clone(), fold, shown, window, cx))
            .child(words)
            .children(progress);
        let picture = (!slim).then(|| self.row_picture(job, fold.is_some(), window, cx));
        let extra = if slim {
            self.dots(job, shown.current, cx)
        } else if self.downloads.quiet.is_some_and(|(quiet, _)| quiet == id) {
            // It has come under the mouse that has just clicked something else.
            div().id("quiet").size(px(28.)).flex_none()
        } else {
            small_button(in_row("remove", id), "x", &self.palette)
                .aria_label("Remove")
                .tab_stop(shown.current)
                .opacity(f32::from(u8::from(shown.lit)))
                .tooltip(tip(&self.palette, "Remove", "Delete"))
                .on_click(cx.listener(move |this, e, _, cx| this.remove_clicked(id, e, cx)))
        };
        // The sign, not its hover ground, ends where the column ends.
        let ends_with_sign = ends_with_sign || two_lines;
        let mut buttons = div()
            .flex()
            .flex_none()
            .items_center()
            .map(|d| match self.stacks() {
                true => d.flex_col(),
                false => d.gap(px(4.)),
            })
            .when(ends_with_sign, |d| d.mr(px(-5.)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(extra);
        let mut low = None;
        if two_lines {
            let picks = self.picks(job, window, cx);
            let alone = picks.is_empty() && !job.is_post();
            low = Some(
                div()
                    .mt(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .children(picks)
                    .children(main.map(|main| match alone {
                        true => div().flex_1().flex().flex_col().child(main),
                        false => div().flex_none().ml_auto().child(main),
                    })),
            );
        } else {
            buttons = buttons.children(main);
        }
        let waits = job.state == State::Waiting;
        self.line_box(in_row("job", id), Key::Job(id), shown)
            .aria_label(name)
            .aria_description(line.whole.unwrap_or(line.text))
            .flex()
            .flex_col()
            .justify_center()
            .when_some(fold, |d, fold| {
                d.aria_expanded(fold.on).on_click(cx.listener(
                    move |this, e: &gpui::ClickEvent, window, cx| {
                        let by_mouse = matches!(e, gpui::ClickEvent::Mouse(_));
                        if by_mouse && !this.was_drag(e, window) {
                            this.fold(id, None, cx);
                        }
                    },
                ))
            })
            .when(waits, |d| {
                d.cursor(OPEN_HAND).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                        this.press_row(id, e.position, cx);
                    }),
                )
            })
            // One that waits is moved up and down instead.
            .when(!waits, |d| {
                d.on_mouse_down(MouseButton::Left, cx.listener(Self::press_files(id)))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .children(picture)
                    .child(body)
                    .child(buttons),
            )
            .children(low)
    }

    pub(super) fn press_files(
        id: JobId,
    ) -> impl Fn(&mut Self, &MouseDownEvent, &mut Window, &mut Context<Self>) {
        move |this, e, _, cx| {
            if let Some(files) = this.files_to_drag(id) {
                this.hold_files(files, e.position, cx);
            }
        }
    }

    /// What a drag of this row takes along: a saved file, video or sound, or
    /// all those of a playlist, in its order.
    fn files_to_drag(&self, id: JobId) -> Option<Files> {
        let job = self.jobs.get(&id)?;
        let rows = match self.is_playlist(id) {
            true => self.videos_of(id),
            false => vec![job],
        };
        let there = rows.into_iter().filter_map(|job| match &job.state {
            State::Saved(file) if !self.downloads.missing.contains(&job.id) => {
                Some(file.path.clone())
            }
            _ => None,
        });
        let paths: Vec<_> = there.collect();
        let (sign, frame) = match job.group {
            Some(_) => (sign(job), self.video_frame()),
            None => (sign(job), self.row_frame()),
        };
        let (corner, hand) = match job.group.is_some() && job.is_post() {
            true => (Frame::LARGE.corner, TALL),
            false => (frame.corner, WIDE),
        };
        (!paths.is_empty()).then(|| Files {
            from: From::Job(id),
            paths,
            picture: job.thumb.clone(),
            sign,
            corner,
            hand,
        })
    }

    /// Of a video in a playlist.
    fn video_frame(&self) -> Frame {
        if self.tiny() {
            Frame::SMALL_VIDEO
        } else {
            Frame::VIDEO
        }
    }

    fn row_frame(&self) -> Frame {
        if self.tiny() {
            Frame::SMALL
        } else {
            Frame::LARGE
        }
    }

    fn title_line(
        &self,
        job: &Job,
        name: SharedString,
        fold: Option<Fold>,
        shown: Shown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = &self.palette;
        let id = job.id;
        let badge = matches!(job.sign_in, SignIn::Firefox { .. }) && !self.slim();
        let firefox = badge.then(|| {
            div()
                .flex_none()
                .h(px(18.))
                .px(px(6.))
                .ml(px(4.))
                .rounded(px(5.))
                .bg(p.over(0.08))
                .text_size(px(11.5))
                .line_height(px(18.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(p.on_page(0.8)))
                .child("Firefox")
        });
        let caret = fold.map(|fold| {
            let now = cx.background_executor().now();
            if fold.moves(now) {
                window.request_animation_frame();
            }
            let turn = -std::f32::consts::FRAC_PI_2 * (1. - fold.open(now));
            let hover = p.over(0.12);
            let ring = rgb(ring(p));
            let caret = div()
                .id(in_row("fold", id))
                .role(Role::Button)
                .aria_label(match job.is_post() {
                    true => "Show the files",
                    false => "Show the videos",
                })
                .aria_expanded(fold.on)
                .tab_index(0)
                .tab_stop(shown.current)
                .size(px(20.))
                .flex_none()
                .rounded(px(6.))
                .border_2()
                .border_color(transparent_black())
                .focus_visible(move |d| d.border_color(ring))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |d| d.bg(hover))
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.fold(id, None, cx);
                }));
            Lively::new(icon("caret-down", p.on_page(0.72)).size(px(13.)))
                .turned(turn)
                .on(caret)
        });
        div()
            .h(px(20.))
            .gap(px(4.))
            .flex()
            .items_center()
            .font_weight(FontWeight::SEMIBOLD)
            .child(cut_title(
                div().id(in_row("title", id)),
                name,
                FontWeight::SEMIBOLD,
                p,
            ))
            .children(firefox)
            .children(caret)
    }

    /// `popped`: when its check came.
    pub(super) fn second_line(
        &self,
        id: impl Into<ElementId>,
        line: &Line,
        popped: Option<Instant>,
    ) -> Div {
        let p = &self.palette;
        let ink = if line.bad { p.warning() } else { p.row_small() };
        let words = small_line(ink).id(id);
        let words = if line.figures { tabular(words) } else { words };
        div()
            .mt(px(3.))
            .h(px(18.))
            .flex()
            .items_center()
            .when(line.check, |d| {
                let check = icon("check", p.accent).size(px(15.));
                let check = Lively::new(check).popped(popped);
                d.child(div().flex_none().ml(px(-1.)).mr(px(5.)).child(check))
            })
            .child(told(words, line, p))
    }

    fn row_picture(
        &self,
        job: &Job,
        playlist: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let (p, tiny) = (&self.palette, self.tiny());
        let picture = self.picture(
            job.thumb.as_deref(),
            sign(job),
            self.row_frame(),
            window,
            cx,
        );
        let seconds = job.media.as_ref().and_then(|media| media.seconds);
        let label = seconds.filter(|_| !playlist);
        picture
            .children(label.map(|seconds| length_label(length(seconds), tiny)))
            .children(self.held_spot(From::Job(job.id)))
            .when(playlist, |d| d.children(slips(p)))
    }

    /// The main button, and whether it is only a sign.
    fn main_button(
        &self,
        job: &Job,
        shown: Shown,
        cx: &mut Context<Self>,
    ) -> (Option<AnyElement>, bool) {
        let (id, p) = (job.id, &self.palette);
        if job.media.as_ref().is_some_and(|media| media.in_playlist) && job.state == State::Ready {
            let whole = row_button(in_row("whole", id), "Whole playlist", false, p).on_click(
                cx.listener(move |this, _, _, _| {
                    this.send(blinksave_engine::api::Command::TakeWholePlaylist(id));
                }),
            );
            let main = self.act_button(job, Act::Download, shown, cx);
            // There is no room for both in a small window.
            if self.tiny() {
                return (Some(main), false);
            }
            let both = div().flex().gap(px(6.)).child(whole).child(main);
            return (Some(both.into_any_element()), false);
        }
        match self.main_act(job) {
            Some(act) => (
                Some(self.act_button(job, act, shown, cx)),
                !self.in_words(act),
            ),
            // Its room is kept while the button of before is only away for
            // a moment.
            None if matches!(job.state, State::Finishing(_) | State::Starting) => {
                (Some(div().size(px(28.)).into_any_element()), true)
            }
            None => (None, true),
        }
    }

    fn act_button(&self, job: &Job, act: Act, shown: Shown, cx: &mut Context<Self>) -> AnyElement {
        let (id, p) = (job.id, &self.palette);
        let run = cx.listener(move |this, e: &gpui::ClickEvent, _, cx| {
            this.clicked(id, act, e, cx);
        });
        if !self.in_words(act) {
            // The button stays the same one for the keyboard when it does
            // something else, but the tooltip of before must go.
            let tip = div().id(act.label()).absolute().inset(px(-2.)).tooltip(tip(
                p,
                act.label(),
                act.key(),
            ));
            return small_button(in_row("main", id), act.icon(), p)
                .aria_label(act.label())
                .tab_stop(shown.current)
                .relative()
                .child(tip)
                .on_click(run)
                .into_any_element();
        }
        let count = match act {
            Act::Download if self.is_playlist(id) => Some(self.picked(id).len()),
            Act::Retry => self.together(id).map(|videos| videos.failed),
            _ => None,
        };
        let label = match count {
            Some(count) => format!("{} {count}", act.label()),
            None => act.label().into(),
        };
        let main = act == Act::Download;
        if main && count == Some(0) {
            let none = none_button(in_row("main", id), act.label(), p);
            return none.aria_label(label).child(number(0)).into_any_element();
        }
        let button = row_button(in_row("main", id), act.label(), main, p);
        if act == Act::Skip {
            let says = match self.is_playlist(id) {
                true => "Save them as downloaded",
                false => "Save it as downloaded",
            };
            return button
                .aria_label(act.spoken())
                .aria_description(says)
                .tooltip(tip(p, says, act.key()))
                .tab_stop(shown.current)
                .on_click(run)
                .into_any_element();
        }
        button
            .aria_label(label)
            .when(!main, |d| d.tab_stop(shown.current))
            .when_some(count, |d, count| d.child(number(count)))
            .on_click(run)
            .into_any_element()
    }

    fn fill(
        &self,
        job: &Job,
        look: &Look,
        now: Instant,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Fill> {
        let shown = look.bar.shown();
        match &job.state {
            _ if look.anew => Some(Fill::Nothing),
            State::Finishing(step) if job.is_live() && *step != Step::Preparing => None,
            State::Starting | State::Running if shown == 0. && !begun(job, look.settled(now)) => {
                Some(Fill::Nothing)
            }
            State::Running if job.total.is_none() && look.settled(now) => {
                Some(self.crosses(look.unmeasured(), now, window, cx))
            }
            State::Starting
            | State::Running
            | State::Pausing
            | State::Paused
            | State::Offline { .. }
            | State::Finishing(_) => Some(Fill::Part(shown)),
            // Only while the bar goes.
            State::Saved(_) if look.saved.is_some() => Some(Fill::Part(1.)),
            _ => None,
        }
    }

    /// The piece that crosses the bar since then.
    fn crosses(
        &self,
        since: Instant,
        now: Instant,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Fill {
        if cx.reduce_motion() || !window.is_window_active() {
            return Fill::Crossing(CROSSING_STILL);
        }
        self.downloads.calm.draw_at(now + SOON, window, cx);
        Fill::Crossing(crossing(now.saturating_duration_since(since)))
    }

    // ---- Playlists ----

    /// A video of a playlist.
    pub(super) fn video_row(
        &self,
        job: &Job,
        look: &Look,
        choosing: bool,
        shown: Shown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (p, tiny, id) = (&self.palette, self.tiny(), job.id);
        let slim = self.slim();
        let (indent, side) = match (slim, tiny) {
            (true, _) if !choosing => (0., 12.),
            (_, true) => (32., 12.),
            _ => (50., 14.),
        };
        let on = !choosing || !self.downloads.unticked.contains(&id);
        let picture = (!slim).then(|| {
            let (thumb, frame) = (job.thumb.as_deref(), self.video_frame());
            self.picture(thumb, "film-strip", frame, window, cx)
                .children(self.held_spot(From::Job(id)))
        });
        let name: SharedString = title(job).into();
        let line = look.line();
        let ink = if line.bad { p.warning() } else { p.row_small() };
        let words = small_line(ink).id(in_row("why", id));
        let words = if line.figures { tabular(words) } else { words };
        let words = told(words, &line, p).flex_none().max_w(gpui::relative(0.4));
        // There is only room for one of both, so nothing moves.
        let words = match slim && !choosing {
            true => div()
                .relative()
                .flex_none()
                .min_w(px(28.))
                .flex()
                .justify_end()
                .child(words.max_w_full().when(shown.lit, |d| d.opacity(0.)))
                .when(shown.lit, |d| {
                    d.child(
                        div()
                            .absolute()
                            .right(px(-5.))
                            .top(px(-5.))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(self.dots(job, shown.current, cx)),
                    )
                })
                .into_any_element(),
            false => words.into_any_element(),
        };
        let end = (!choosing && !slim).then(|| {
            let act = match &job.state {
                State::Saved(_) if !self.downloads.missing.contains(&id) => Some(Act::Folder),
                State::Finishing(Step::Preparing) => Some(Act::Skip),
                _ => None,
            };
            let button = match act {
                Some(act) => small_button(in_row("main", id), act.icon(), p)
                    .aria_label(act.spoken())
                    .tooltip(tip(p, act.spoken(), act.key()))
                    .on_click(cx.listener(move |this, e, _, cx| this.clicked(id, act, e, cx))),
                None => small_button(in_row("remove", id), "x", p)
                    .aria_label("Remove")
                    .tooltip(tip(p, "Remove", "Delete"))
                    .on_click(cx.listener(move |this, e, _, cx| this.remove_clicked(id, e, cx))),
            };
            div()
                .flex_none()
                .ml(px(if tiny { 8. } else { 14. }))
                .mr(px(-5.))
                .opacity(f32::from(u8::from(shown.lit)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(button.tab_stop(shown.current))
        });
        self.line_box(in_row("job", id), Key::Job(id), shown)
            .aria_label(name.clone())
            .aria_description(line.whole.unwrap_or(line.text))
            .flex()
            .items_center()
            .child(div().w(px(indent)).flex_none())
            .when(choosing, |d| {
                d.role(Role::CheckBox)
                    .aria_toggled(if on { Toggled::True } else { Toggled::False })
                    .cursor_pointer()
                    .child(
                        self.box_at_left(if on { Ticked::All } else { Ticked::None }, shown.height),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.tick(id, cx)))
            })
            .on_mouse_down(MouseButton::Left, cx.listener(Self::press_files(id)))
            .children(picture.map(|picture| picture.when(!on, |d| d.opacity(0.5))))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .ml(px(if slim { 0. } else { side }))
                    .mr(px(side))
                    .flex()
                    .font_weight(FontWeight::MEDIUM)
                    .when(!on, |d| d.text_color(rgb(p.row_small())))
                    .child(cut_title(
                        div().id(in_row("title", id)),
                        name,
                        FontWeight::MEDIUM,
                        p,
                    )),
            )
            // At the smallest the names are worth more than their lengths.
            .when(!(choosing && self.stacks()), |d| d.child(words))
            .children(end)
    }

    /// Takes all videos of a playlist, or none.
    pub(super) fn all_row(
        &self,
        header: JobId,
        shown: Shown,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (ticked, toggled, picked, all) = self.ticked(header);
        let words: SharedString = format!("{picked} of {all} videos").into();
        self.line_box(in_row("all", header), Key::All(header), shown)
            .role(Role::CheckBox)
            .aria_label(words.clone())
            .aria_toggled(toggled)
            .flex()
            .items_center()
            .cursor_pointer()
            .child(self.box_at_left(ticked, shown.height))
            .child(
                small_line(self.palette.row_small())
                    .ml(px(if self.tiny() { 32. } else { 50. }))
                    .child(words),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.tick_all(header, cx)))
    }

    /// How many are wanted, of how many.
    pub(super) fn ticked(&self, header: JobId) -> (Ticked, Toggled, usize, usize) {
        let picked = self.picked(header).len();
        let all = self.videos_of(header).len();
        let (ticked, toggled) = match picked {
            0 => (Ticked::None, Toggled::False),
            some if some == all => (Ticked::All, Toggled::True),
            _ => (Ticked::Some, Toggled::Mixed),
        };
        (ticked, toggled, picked, all)
    }

    fn box_at_left(&self, ticked: Ticked, height: f32) -> Div {
        let left = self.overhang() + if self.tiny() { 0. } else { 18. };
        checkbox(ticked, &self.palette)
            .absolute()
            .left(px(left))
            .top(px((height - 18.) / 2.))
    }

    // ---- The tools ----

    pub(super) fn tools_row(
        &self,
        shown: Shown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (p, tiny, slim) = (&self.palette, self.tiny(), self.slim());
        let tools = &self.downloads.first_start;
        let now = cx.background_executor().now();
        let frame = if tiny { Frame::SMALL } else { Frame::LARGE };
        let line = tools.line(tiny);
        let name = match slim {
            true if self.stacks() => "Tools",
            true => "Download tools",
            false => "Getting the download tools",
        };
        let over = tools.failed() || tools.ready().is_some();
        let bar = (!over).then(|| {
            // The sizes mostly come at once, and then nothing has to cross before.
            let told = tools.since.filter(|_| !tools.measured());
            let fill = match told.map(|since| since + LEARNS) {
                Some(from) if now < from => {
                    self.downloads.calm.draw_at(from, window, cx);
                    Fill::Nothing
                }
                Some(from) => self.crosses(from, now, window, cx),
                None => Fill::Part(tools.bar.shown()),
            };
            div().mt(px(11.)).child(bar(name.into(), fill, 0., p))
        });
        let side = if tiny { 12. } else { 14. };
        let retry = tools.failed().then(|| {
            let button = match slim {
                true => small_button("retry-tools", "arrow-clockwise", p)
                    .aria_label("Retry")
                    .tooltip(tip(p, "Retry", "Enter")),
                false => row_button("retry-tools", "Retry", false, p),
            };
            button.on_click(cx.listener(|this, _, _, cx| this.fetch_tools_again(cx)))
        });
        self.line_box("tools", Key::Tools, shown)
            .aria_label(name)
            .aria_description(line.text.clone())
            .flex()
            .items_center()
            .children((!slim).then(|| self.picture(None, "download-simple", frame, window, cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .ml(px(if slim { 0. } else { side }))
                    .when(retry.is_some(), |d| d.mr(px(side)))
                    .child(
                        div()
                            .h(px(20.))
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(self.second_line("why-tools", &line, tools.ready()))
                    .children(bar),
            )
            .children(retry)
    }
}

/// How wide the button is that skips the preparing.
fn skip_width(window: &Window) -> f32 {
    let label = Act::Skip.label().into();
    text_width(&label, 14., FontWeight::MEDIUM, window).as_f32() / ui_scale() + 26.
}

/// Stands in for a picture that is not there.
pub(super) fn sign(job: &Job) -> &'static str {
    let entries = job.media.iter().flat_map(|media| &media.entries);
    let mut files = entries.filter_map(|entry| entry.file.as_ref());
    if is_picture(job) || files.any(|file| file.picture) {
        return "image";
    }
    match job.choice.kind {
        Kind::Audio => "music-note",
        Kind::Video => "film-strip",
    }
}

/// The words of a line, and all that there is to say in a tooltip.
fn told(words: Stateful<Div>, line: &Line, p: &Palette) -> Stateful<Div> {
    let whole = line.whole.clone().map(Into::into);
    cut_line(words, line.text.clone().into(), whole, p)
}

/// How many, beside the word of a button.
fn number(count: usize) -> Div {
    div().ml(px(6.5)).child(count.to_string())
}

/// How a row goes from its last step to saved, and how a recording gets a bar
/// before that: when the check comes, the
/// words of now, how much of the bar is left and how far the text is from the
/// middle.
fn finishing(
    job: &Job,
    look: &Look,
    now: Instant,
    window: &mut Window,
    cx: &Context<Shell>,
) -> (Option<Instant>, Line, f32, f32) {
    let saved = look.saved.as_ref().filter(|_| !cx.reduce_motion());
    let Some((since, before)) = saved else {
        if let Some(since) = look.gets_bar.filter(|_| !cx.reduce_motion()) {
            let t = part(Some(since), TO_MIDDLE, now);
            if t < 1. {
                window.request_animation_frame();
            }
            let t = ease_out_quint()(t);
            // The bar has its room from the first frame.
            return (None, look.line(), t.max(0.001), HALF_BAR * (1. - t));
        }
        let bar = f32::from(u8::from(!matches!(job.state, State::Saved(_))));
        return (None, look.line(), bar, 0.);
    };
    let check = *since + BAR_GOES;
    if now < check {
        window.request_animation_frame();
        return (
            None,
            before.clone(),
            1. - part(Some(*since), BAR_GOES, now),
            0.,
        );
    }
    let t = part(Some(check), TO_MIDDLE, now);
    if t < 1. {
        window.request_animation_frame();
    }
    // A recording had no bar at the end, unless it was prepared.
    let no_bar = job.is_live() && !look.prepares;
    let way = if no_bar { 0. } else { HALF_BAR };
    (
        Some(check),
        look.line(),
        0.,
        -way * (1. - ease_out_quint()(t)),
    )
}
