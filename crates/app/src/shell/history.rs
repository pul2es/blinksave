//! The history: everything that was saved, by days, with a search.

use std::{
    cell::Cell,
    ops::Range,
    path::{Path, PathBuf},
    time::Duration,
};

use blinksave_engine::{
    api::{Command, Deleted, HistoryCommand},
    history::HistoryEntry,
    place::is_picture_ending,
    settings::Tab,
    ytdlp::Kind,
};
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Div, ElementId, FocusHandle,
    Focusable as _, FontWeight, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement as _, Pixels, Role, ScrollHandle,
    StatefulInteractiveElement as _, Styled as _, Task, Window, div, point,
    prelude::FluentBuilder as _, rgb,
};
use gpui_component::input::Input;

use super::{
    Shell,
    controls::{ring, row_button, small_button, small_menu_button},
    drag_out::{Files, From, WIDE},
    history_lines::{
        DAY_LINE, FARTHEST, GoneWhat, Index, Key, Line, Lines, Moving, ROW, What, what,
    },
    lead::Lead,
    line::MISSING,
    looking::Looking,
    menu::{Entry, Menu},
    parts::{bar_beside, cut_line, cut_title, heading, tip},
    picture::{Frame, slips},
    settings::change,
    toast::Action,
    words::{DOT, size},
};
use crate::{
    gliding::Glide,
    platform::{Day, Local, restore_files},
    zoom::{Layout, px},
};

/// Without this a sleep of the computer, or another time zone, could leave the
/// headings wrong for long.
const LOOK_AT_CLOCK: Duration = Duration::from_secs(10 * 60);

/// Below this width, which only a high zoom gives, the title needs the room of
/// the picture.
const SLIM: f32 = 280.;

/// What the sheet remembers for itself.
pub(super) struct HistoryPage {
    /// The list is one stop for Tab; the arrows go through its rows.
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// The engine has told what there is.
    told: bool,
    index: Index,
    lines: Lines,
    today: Day,
    moving: Option<Moving>,
    glide: Glide<u64>,
    /// The row that the keyboard is at.
    picked: Option<u64>,
    /// The mouse is over the list, and over nothing that covers it.
    mouse: bool,
    /// The field says less, as it has little room.
    small: bool,
    /// The row that was lit in the last frame.
    lit: Cell<Option<u64>>,
    lead: Lead,
    /// Comes back into sight with `Undo`, as soon as it is there.
    wanted: Option<u64>,
    looking: Looking,
    /// Their files are on the way to the Recycle Bin.
    deleting: Vec<Deleting>,
    _clock: Task<()>,
    _answers: Task<()>,
}

/// What the message at the end needs. The entry may be gone by then.
struct Deleting {
    id: u64,
    title: String,
    files: Vec<PathBuf>,
}

#[derive(Clone, Copy)]
enum Do {
    Open,
    ShowInFolder,
    CopyLink,
    Again,
    Remove,
    Delete,
}

impl HistoryPage {
    pub fn new(cx: &mut Context<Shell>) -> Self {
        let (looking, answers) = Looking::start();
        let hear = cx.spawn(async move |this, cx| {
            while let Ok(first) = answers.recv().await {
                let heard = this.update(cx, |this, cx| {
                    let looking = &mut this.history_page.looking;
                    let mut news = looking.hear(first);
                    while let Ok(next) = answers.try_recv() {
                        news |= looking.hear(next);
                    }
                    if news {
                        cx.notify();
                    }
                });
                if heard.is_err() {
                    break;
                }
            }
        });
        let clock = cx.spawn(async move |this, cx| {
            loop {
                let rest = Local::now().to_midnight() + Duration::from_secs(1);
                let rest = rest.min(LOOK_AT_CLOCK);
                cx.background_executor().timer(rest).await;
                if this.update(cx, Shell::follow_clock).is_err() {
                    break;
                }
            }
        });
        Self {
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            scroll: ScrollHandle::new(),
            told: false,
            index: Index::default(),
            lines: Lines::default(),
            today: Local::now().day,
            moving: None,
            glide: Glide::default(),
            picked: None,
            mouse: false,
            small: false,
            lit: Cell::default(),
            lead: Lead::default(),
            wanted: None,
            looking,
            deleting: Vec::new(),
            _clock: clock,
            _answers: hear,
        }
    }

    /// The window was away, so the user may have moved files.
    pub fn look_again(&mut self) {
        self.looking.look_again();
    }

    pub fn scroll(&self) -> &ScrollHandle {
        &self.scroll
    }

    /// What part of the list is in view.
    fn view(&self, window: &Window) -> Range<f32> {
        let one = px(1.).as_f32();
        let height = self.scroll.bounds().size.height;
        // Before the first frame nothing is known of it.
        let height = if height > Pixels::ZERO {
            height
        } else {
            window.viewport_size().height
        };
        let top = -self.scroll.offset().y.as_f32() / one;
        top..top + height.as_f32() / one
    }

    /// Never beyond the end, which is known here before it is drawn.
    fn scroll_to(&self, top: f32, window: &Window) {
        let view = self.view(window);
        let most = (self.lines.height - (view.end - view.start)).max(0.);
        let offset = self.scroll.offset();
        self.scroll
            .set_offset(point(offset.x, -px(top.clamp(0., most))));
    }
}

impl Shell {
    // ---- What there is ----

    pub(super) fn set_history(
        &mut self,
        entries: Vec<HistoryEntry>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let old = std::mem::replace(&mut self.history, entries);
        let page = &mut self.history_page;
        page.looking.look_again();
        page.index = Index::of(&self.history);
        let first = !std::mem::replace(&mut page.told, true);

        let page = &mut self.history_page;
        let ids: std::collections::HashSet<_> = self.history.iter().map(|e| e.id).collect();
        page.looking.keep(|id| ids.contains(&id));
        page.today = Local::now().day;
        let search = self.search.read(cx).value();
        let lines = Lines::new(&self.history, &page.index, &search, page.today);
        let lines = std::mem::replace(&mut page.lines, lines);

        // What is looked at stays where it is when something comes above it.
        let view = page.view(window);
        let shift = if view.start > 0. {
            page.lines.moved_since(&lines, view.clone())
        } else {
            0.
        };
        page.scroll_to(view.start + shift, window);
        let shift = page.view(window).start - view.start;
        page.moving = (!first && self.settings.tab == Tab::History && !cx.reduce_motion())
            .then(|| Moving::new(&lines, &old, &page.lines, shift, view, cx));
        cx.notify();
    }

    /// The search has changed.
    pub(super) fn search_history(&mut self, cx: &mut Context<Self>) {
        let page = &mut self.history_page;
        let search = self.search.read(cx).value();
        page.lines = Lines::new(&self.history, &page.index, &search, page.today);
        page.moving = None;
        page.picked = None;
        page.scroll.set_offset(point(Pixels::ZERO, Pixels::ZERO));
        cx.notify();
    }

    /// At midnight "Today" becomes "Yesterday".
    fn follow_clock(&mut self, cx: &mut Context<Self>) {
        let page = &mut self.history_page;
        let today = Local::now().day;
        if page.today != today {
            page.today = today;
            page.index = Index::of(&self.history);
            let search = self.search.read(cx).value();
            page.lines = Lines::new(&self.history, &page.index, &search, today);
            cx.notify();
        }
    }

    // ---- What can be done ----

    fn entry(&self, id: u64) -> Option<&HistoryEntry> {
        self.history.iter().find(|entry| entry.id == id)
    }

    fn do_with_entry(&mut self, id: u64, what: Do, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.entry(id) else { return };
        let files = all_files(entry);
        let tell = |this: &Self, command| this.send(Command::History(command));
        match what {
            Do::Open => {
                self.open_file(files, cx);
                // If it is not there, the row shows that from now on.
                self.history_page.looking.look_again();
            }
            Do::ShowInFolder => {
                self.show_in_folder(files, cx);
                self.history_page.looking.look_again();
            }
            Do::CopyLink => {
                cx.write_to_clipboard(ClipboardItem::new_string(entry.page.clone()));
                self.show_toast("Link copied", None, cx);
            }
            Do::Again => {
                tell(self, HistoryCommand::Again(id));
                self.show_tab(Tab::Downloads, true, window, cx);
            }
            Do::Remove => {
                let text = format!("“{}” removed", entry.title);
                let undo = Action::undo(move |this, window, cx| {
                    this.send(Command::History(HistoryCommand::UndoRemove(id)));
                    this.show_tab(Tab::History, false, window, cx);
                    this.history_page.wanted = Some(id);
                });
                self.leave_row(id, window, cx);
                tell(self, HistoryCommand::Remove(id));
                self.show_toast(text, Some(undo), cx);
            }
            Do::Delete => {
                let deleting = &self.history_page.deleting;
                if !deleting.iter().any(|other| other.id == id) {
                    let title = format!("“{}”", entry.title);
                    self.leave_row(id, window, cx);
                    self.history_page
                        .deleting
                        .push(Deleting { id, title, files });
                    tell(self, HistoryCommand::DeleteFile(id));
                }
            }
        }
        cx.notify();
    }

    /// The row is about to go: the keyboard moves on to the next one.
    fn leave_row(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let page = &mut self.history_page;
        if page.focus.contains_focused(window, cx) {
            let next = page.lines.step(id, 1).or_else(|| page.lines.step(id, -1));
            page.picked = next;
            // One of its buttons may have had it.
            match next {
                Some(_) => page.focus.focus(window, cx),
                None => self.search.focus_handle(cx).focus(window, cx),
            }
        }
    }

    pub(super) fn file_deleted(&mut self, id: u64, outcome: Deleted, cx: &mut Context<Self>) {
        let deleting = &mut self.history_page.deleting;
        let Some(ix) = deleting.iter().position(|other| other.id == id) else {
            return;
        };
        let Deleting { title, files, .. } = deleting.remove(ix);
        let (text, undo) = match outcome {
            Deleted::InBin => {
                let undo = Action::undo(move |this, window, cx| {
                    this.show_tab(Tab::History, false, window, cx);
                    this.history_page.wanted = Some(id);
                    this.undo_delete(id, files.clone(), cx);
                });
                (format!("{title} moved to the Recycle Bin"), Some(undo))
            }
            Deleted::ForGood => (format!("{title} deleted"), None),
            Deleted::Not(reason) => {
                self.show_toast(format!("Couldn't delete {title}: {reason}"), None, cx);
                return;
            }
        };
        if self.entry(id).is_some() {
            self.send(Command::History(HistoryCommand::Remove(id)));
        }
        self.show_toast(text, undo, cx);
    }

    fn undo_delete(&mut self, id: u64, files: Vec<PathBuf>, cx: &mut Context<Self>) {
        let back = restore_files(files.clone());
        let several = files.len() > 1;
        cx.spawn(async move |this, cx| {
            let back = back.recv().await;
            let _ = this.update(cx, |this, cx| {
                // The entry comes back in any case. Without its file it offers
                // to download it again.
                this.send(Command::History(HistoryCommand::UndoRemove(id)));
                match back {
                    Ok(Err(reason)) => {
                        let what = if several { "all files" } else { "the file" };
                        let text = format!("Couldn't bring {what} back: {reason}");
                        this.show_toast(text, None, cx);
                    }
                    Ok(Ok(places)) if places != files => {
                        let mut pairs = places.iter().zip(&files);
                        let moved = pairs.find(|(place, file)| place != file);
                        let place = moved.map(|(place, _)| place.clone());
                        let show = Action::new("Show in folder", move |this, _, cx| {
                            this.show_in_folder(place.clone().into_iter().collect(), cx);
                        });
                        let text = match several {
                            true => "Some files are back under other names",
                            false => "The file is back under another name",
                        };
                        this.show_toast(text, Some(show), cx);
                    }
                    _ => {}
                }
            });
        })
        .detach();
    }

    // ---- Keyboard and mouse ----

    /// From the field into the list, and Escape empties the field.
    fn search_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if e.keystroke.modifiers.modified() {
            return;
        }
        match e.keystroke.key.as_str() {
            "down" if !self.history_page.lines.is_empty() => {
                self.history_page.picked = self.history_page.lines.first();
                self.history_page.scroll_to(0., window);
                self.history_page.focus.focus(window, cx);
            }
            "escape" if !self.search.read(cx).value().is_empty() => {
                self.search
                    .update(cx, |search, cx| search.set_value("", window, cx));
                self.search_history(cx);
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn history_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let page = &self.history_page;
        if e.keystroke.modifiers.modified() {
            return;
        }
        let Some(picked) = page.picked else { return };
        let lines = &page.lines;
        let view = page.view(window);
        let many = (((view.end - view.start) / ROW) as isize - 1).max(1);
        // On a button of the row, these keys are for the button.
        let on_row = page.focus.is_focused(window);
        let shows = page.lead.shows();
        let next = match e.keystroke.key.as_str() {
            "enter" | "delete" if on_row && !shows => Some(picked),
            "down" => lines.step(picked, 1),
            "up" => match lines.step(picked, -1) {
                None => {
                    self.search.focus_handle(cx).focus(window, cx);
                    cx.stop_propagation();
                    return;
                }
                above => above,
            },
            "pagedown" => lines.step(picked, many),
            "pageup" => lines.step(picked, -many),
            "home" => lines.first(),
            "end" => lines.last(),
            "enter" if on_row && !e.is_held => {
                if !page.looking.is_missing(picked) {
                    self.do_with_entry(picked, Do::Open, window, cx);
                }
                None
            }
            "delete" if !e.is_held => {
                self.do_with_entry(picked, Do::Remove, window, cx);
                None
            }
            _ => return,
        };
        cx.stop_propagation();
        if let Some(next) = next {
            self.history_page.picked = Some(next);
            self.history_page.focus.focus(window, cx);
            self.reveal_row(next, window);
            cx.notify();
        }
    }

    fn reveal_row(&self, id: u64, window: &Window) {
        let page = &self.history_page;
        let (Some(top), view) = (page.lines.top_of(id), page.view(window)) else {
            return;
        };
        // Its heading comes into view with the first row of a day.
        let above = top
            - if page.lines.first() == Some(id) {
                top
            } else {
                26.
            };
        let below = top + ROW + 14.;
        if above < view.start {
            page.scroll_to(above, window);
        } else if below > view.end {
            page.scroll_to(view.start + below - view.end, window);
        }
    }

    fn follow_mouse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let lit = self.lit_row(window, cx);
        let page = &self.history_page;
        let focus = page.focus.clone();
        if page.lead.follow(lit.is_some(), &focus, window, cx) && lit != page.picked {
            self.history_page.picked = lit;
            // A button of the other row may have had it.
            focus.focus(window, cx);
        }
    }

    /// The row whose ground shows: there is never more than one.
    fn lit_row(&self, window: &Window, cx: &Context<Self>) -> Option<u64> {
        let page = &self.history_page;
        let open = self.menu.as_ref().and_then(|menu| menu.row());
        if open.is_some() {
            return open;
        }
        if page.focus.contains_focused(window, cx) && window.last_input_was_keyboard() {
            return page.picked;
        }
        if !page.mouse {
            return None;
        }
        let bounds = page.scroll.bounds();
        let y = window.mouse_position().y - bounds.top() - page.scroll.offset().y;
        page.lines.entry_at(y.as_f32() / px(1.).as_f32())
    }

    // ---- Drawing ----

    /// Call this before the sheet is drawn.
    pub(super) fn prepare_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let small = self.stacks();
        if small != self.history_page.small {
            self.history_page.small = small;
            let words = if small { "Search" } else { "Search history" };
            self.search.update(cx, |search, cx| {
                search.set_placeholder(words, window, cx);
            });
        }
        self.follow_clock(cx);
        let page = &mut self.history_page;
        if page
            .moving
            .as_ref()
            .is_some_and(|moving| moving.is_over(cx))
        {
            page.moving = None;
        }
        let view = page.view(window);
        page.scroll_to(view.start, window);
        let view = page.view(window);
        let seen = page.lines.between(view.start, view.end);
        // Tab has brought the keyboard to the list.
        let known = page.picked.and_then(|id| page.lines.top_of(id));
        if known.is_none() && page.focus.is_focused(window) {
            page.picked = seen.iter().find_map(|line| match line.key {
                Key::Entry(id) if line.top >= view.start => Some(id),
                _ => None,
            });
        }
        if let Some(id) = page.wanted
            && page.lines.top_of(id).is_some()
        {
            (page.wanted, page.picked) = (None, Some(id));
            self.reveal_row(id, window);
        }
        self.follow_mouse(window, cx);
        let page = &mut self.history_page;
        let view = page.view(window);
        let seen = page.lines.between(view.start, view.end);
        let files = seen.iter().filter_map(|line| match line.what {
            What::Entry(ix) => self.history.get(ix),
            What::Day(_) => None,
        });
        page.looking
            .want(files.map(|entry| (entry.id, entry.paths())));
    }

    pub(super) fn history(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let text = Input::new(&self.search);
        let field = self.field("search", "magnifying-glass", text, &self.search, window, cx);
        let field = self
            .field_box(field, None, None)
            .capture_key_down(cx.listener(Self::search_key));
        let page = &self.history_page;
        if page.lines.is_empty() && page.moving.is_none() {
            let text = match (page.told, self.history.is_empty()) {
                (false, _) => "",
                (_, true) => "Nothing downloaded yet",
                _ => "No downloads found",
            };
            let empty = div()
                .flex_1()
                .min_h_0()
                .px(px(self.side()))
                .pb(px(48.))
                .flex()
                .items_center()
                .justify_center()
                .child(heading(text).text_center());
            return div().child(field).child(empty);
        }
        let list = self.history_list(window, cx);
        div().child(field).child(list)
    }

    fn history_list(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let p = &self.palette;
        let page = &self.history_page;
        let lit = self.lit_row(window, cx);
        page.lit.set(lit);
        let view = page.view(window);
        let more = if page.moving.is_some() { FARTHEST } else { 0. };
        let mut drawn = Vec::new();
        for line in page.lines.between(view.start - more, view.end + more) {
            let (top, shown) = match &page.moving {
                Some(moving) => moving.place(line, window, cx),
                None => (line.top, 1.),
            };
            if top < view.end && top + ROW > view.start {
                let line = self.history_line(line, lit, window, cx);
                drawn.push(self.at(top, shown, line));
            }
        }
        if let Some(moving) = &page.moving {
            for gone in &moving.gone {
                let Some((top, shown)) = moving.place_gone(gone, cx) else {
                    continue;
                };
                let line = match &gone.what {
                    GoneWhat::Day(name) => self.day(name.clone()),
                    GoneWhat::Entry(entry) => self.entry_text(entry, false, window, cx),
                };
                drawn.push(self.at(top, shown, line));
            }
        }
        let content = self
            .column()
            .relative()
            .h(px(page.lines.height))
            .child(page.glide.ground(rgb(p.row_hovered()), px(12.)))
            .children(drawn);
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .id("history-list")
                    .role(Role::List)
                    .aria_label("History")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&page.scroll)
                    .track_focus(&page.focus)
                    .on_key_down(cx.listener(Self::history_key))
                    // A press leaves the caret in the field.
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_hover(cx.listener(|this, over: &bool, window, cx| {
                        this.history_page.mouse = *over;
                        this.follow_mouse(window, cx);
                        cx.notify();
                    }))
                    .on_mouse_move(cx.listener(|this, _: &MouseMoveEvent, window, cx| {
                        this.history_page.mouse = true;
                        this.follow_mouse(window, cx);
                        let lit = this.lit_row(window, cx);
                        if lit != this.history_page.lit.get() {
                            cx.notify();
                        }
                    }))
                    .child(content),
            )
            .child(bar_beside(&page.scroll, 4., p))
    }

    /// Puts a line of the list to its place in the column.
    fn at(&self, top: f32, shown: f32, line: impl IntoElement) -> Div {
        div()
            .absolute()
            .top(px(top))
            .left(px(self.side()))
            .right(px(self.side()))
            .when(shown < 1., |d| d.opacity(shown))
            .child(line)
    }

    fn history_line(
        &self,
        line: &Line,
        lit: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match &line.what {
            What::Day(name) => self.day(name.clone()).into_any_element(),
            What::Entry(ix) => match self.history.get(*ix) {
                Some(entry) => self
                    .history_row(entry, lit == Some(entry.id), window, cx)
                    .into_any_element(),
                None => div().into_any_element(),
            },
        }
    }

    fn day(&self, name: String) -> Div {
        div()
            .h(px(DAY_LINE))
            .text_size(px(12.5))
            .line_height(px(DAY_LINE))
            .text_color(rgb(self.palette.page_small()))
            .child(name)
    }

    /// The row without its buttons.
    fn entry_text(
        &self,
        entry: &HistoryEntry,
        missing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = &self.palette;
        let tiny = self.layout() == Layout::Tiny;
        let about = if missing {
            MISSING.into()
        } else {
            let mut parts = vec![entry.site.clone(), what(entry)];
            if !tiny {
                parts.push(size(entry.file.bytes));
            }
            parts.retain(|part| !part.is_empty());
            parts.join(DOT)
        };
        let picture = self
            .picture(
                entry.thumbnail.as_deref(),
                sign(entry),
                Frame::SMALL,
                window,
                cx,
            )
            .children(self.held_spot(From::Entry(entry.id)))
            .when(entry.files.len() > 1, |d| d.children(slips(p)));
        div()
            .relative()
            .h(px(ROW))
            .gap(px(if tiny { 12. } else { 14. }))
            .flex()
            .items_center()
            .when(self.width >= SLIM, |d| {
                d.child(picture.when(missing, |d| d.opacity(0.5)))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        cut_title(
                            div().id("title"),
                            entry.title.clone().into(),
                            FontWeight::SEMIBOLD,
                            p,
                        )
                        .font_weight(FontWeight::SEMIBOLD)
                        .when(missing, |d| d.text_color(rgb(p.row_small()))),
                    )
                    .child(
                        cut_line(div().id("about"), about.into(), None, p)
                            .mt(px(3.))
                            .text_size(px(12.5))
                            .line_height(px(18.))
                            .text_color(rgb(p.row_small())),
                    ),
            )
    }

    fn history_row(
        &self,
        entry: &HistoryEntry,
        lit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let p = &self.palette;
        let id = entry.id;
        let page = &self.history_page;
        let missing =
            page.looking.is_missing(id) && !page.deleting.iter().any(|other| other.id == id);
        let ringed = lit
            && page.picked == Some(id)
            && page.focus.is_focused(window)
            && window.last_input_was_keyboard();
        let reach = px(if self.layout() == Layout::Tiny {
            -10.
        } else {
            -12.
        });
        let ground = div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(reach)
            .right(reach)
            .when(lit, |d| d.child(page.glide.row(id)))
            .when(ringed, |d| {
                d.rounded(px(12.)).border_2().border_color(rgb(ring(p)))
            });
        let buttons = self.history_buttons(id, missing, lit, cx);
        // The ground lies below the texts, and the ring takes no room.
        let row = self
            .entry_text(entry, missing, window, cx)
            .child(buttons)
            .child(ground);
        row.id(("history-row", id as usize))
            .role(Role::ListItem)
            .aria_label(entry.title.clone())
            .when(!missing, |d| {
                d.cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            let files = this.entry(id).map(file_to_drag);
                            if let Some(files) = files {
                                this.hold_files(files, e.position, cx);
                            }
                        }),
                    )
                    .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                        // The second click of two would open it once more.
                        if e.click_count() == 1 && !this.was_drag(e, window) {
                            this.do_with_entry(id, Do::Open, window, cx);
                        }
                    }))
            })
    }

    /// Those that show only in the lit row keep their room in the others. In a
    /// small window the words have it until then.
    fn history_buttons(&self, id: u64, missing: bool, lit: bool, cx: &mut Context<Self>) -> Div {
        let p = &self.palette;
        let tiny = self.layout() == Layout::Tiny;
        let key = more_key(id);
        if tiny && !lit && !missing {
            return div();
        }
        let room = || div().size(px(28.)).flex_none().when(tiny, |d| d.hidden());
        let act = |what: Do| {
            let run = change(cx, move |this, _: (), window, cx| {
                this.do_with_entry(id, what, window, cx);
            });
            move |e: &ClickEvent, window: &mut Window, cx: &mut App| {
                // The second click of two may meet another row.
                if e.click_count() == 1 {
                    run((), window, cx);
                }
            }
        };
        let (again_click, show) = (act(Do::Again), act(Do::ShowInFolder));
        let more = if lit {
            let open = self.menu_open(&key);
            let button = small_menu_button(key.clone(), "dots-three", open, p)
                .aria_label("More")
                .when(!open, |d| d.tooltip(tip(p, "More", "")));
            self.opens_menu(button, key, move || history_menu(id), cx)
                .into_any_element()
        } else {
            room().into_any_element()
        };
        let buttons = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            // A press on a button is none on the row.
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            });
        // The sign at the end, not its ground, ends where the column ends.
        let flush = |d: Div| d.mr(px(-5.));
        if missing && !tiny {
            let again = row_button("again", "Download again", false, p)
                .tab_stop(lit)
                .on_click(again_click);
            return buttons.child(more).child(again);
        }
        if missing {
            let again = small_button("again", "arrow-clockwise", p)
                .aria_label("Download again")
                .tab_stop(lit)
                .tooltip(tip(p, "Download again", ""))
                .on_click(again_click);
            return flush(buttons.child(more).child(again));
        }
        let folder = if lit {
            small_button("folder", "folder-open", p)
                .aria_label("Show in folder")
                .tooltip(tip(p, "Show in folder", ""))
                .on_click(show)
                .into_any_element()
        } else {
            room().into_any_element()
        };
        if self.width < SLIM {
            // The menu has it too.
            return flush(buttons.child(more));
        }
        flush(buttons.child(folder).child(more))
    }
}

fn sign(entry: &HistoryEntry) -> &'static str {
    if entry.paths().into_iter().any(is_picture_ending) {
        return "image";
    }
    match entry.choice.kind {
        Kind::Audio => "music-note",
        Kind::Video => "film-strip",
    }
}

fn all_files(entry: &HistoryEntry) -> Vec<PathBuf> {
    entry.paths().into_iter().map(Path::to_path_buf).collect()
}

/// Whether it is still there is looked for when the drag begins.
fn file_to_drag(entry: &HistoryEntry) -> Files {
    Files {
        from: From::Entry(entry.id),
        paths: all_files(entry),
        picture: entry.thumbnail.clone(),
        sign: sign(entry),
        corner: Frame::SMALL.corner,
        hand: WIDE,
    }
}

/// The button that opens the menu of an entry.
const MORE: &str = "history-more";

fn more_key(id: u64) -> ElementId {
    (MORE, id as usize).into()
}

/// The entry whose menu has this key.
pub(super) fn entry_of_menu(key: &ElementId) -> Option<u64> {
    match key {
        ElementId::NamedInteger(name, id) if name == MORE => Some(*id),
        _ => None,
    }
}

fn history_menu(id: u64) -> Menu {
    Menu::new(
        "More",
        236.,
        move |shell| {
            let missing = shell.history_page.looking.is_missing(id);
            let several = shell.entry(id).is_some_and(|entry| entry.files.len() > 1);
            let entry = |what, label, icon| Entry::new(what, label).icon(icon).item();
            let mut items = Vec::new();
            if !missing {
                items.push(entry(Do::Open, "Open", "play"));
                items.push(entry(Do::ShowInFolder, "Show in folder", "folder-open"));
            }
            items.push(entry(Do::CopyLink, "Copy link", "link"));
            items.push(entry(Do::Again, "Download again", "arrow-clockwise"));
            items.push(entry(Do::Remove, "Remove from history", "x"));
            if !missing {
                items.push(entry(
                    Do::Delete,
                    if several {
                        "Delete files"
                    } else {
                        "Delete file"
                    },
                    "trash",
                ));
            }
            items
        },
        move |shell, what, window, cx| shell.do_with_entry(id, what, window, cx),
    )
    .right()
}
