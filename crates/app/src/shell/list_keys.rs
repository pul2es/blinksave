//! What the keyboard does in the list of Downloads. The list is one stop for
//! Tab; the buttons of the row that is picked come after it.

use blinksave_engine::queue::State;
use gpui::{Context, KeyDownEvent, Window};

use super::{Shell, places::Key};

impl Shell {
    pub(super) fn enter_list(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(first) = self.downloads.lines().first().copied() else {
            return false;
        };
        self.downloads.focus.focus(window, cx);
        self.go_to(first, cx);
        true
    }

    fn go_to(&mut self, key: Key, cx: &mut Context<Self>) {
        self.downloads.at = Some(key);
        self.downloads.reveal(key);
        cx.notify();
    }

    pub(super) fn list_key(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let lines = self.downloads.lines();
        let Some(at) = self.downloads.at.filter(|at| lines.contains(at)) else {
            return;
        };
        let ix = lines.iter().position(|key| *key == at).unwrap_or(0);
        let job = at.job().and_then(|id| self.jobs.get(&id)).cloned();
        // The buttons in a row take these for themselves.
        let on_row = self.downloads.focus.is_focused(window);
        let keys = e.keystroke.modifiers;
        let bare = !keys.modified();
        let shows = self.downloads.lead.shows();
        match e.keystroke.key.as_str() {
            "delete" | "space" | "enter" | "f10" if on_row && !shows => self.go_to(at, cx),
            way @ ("up" | "down") if keys.alt => {
                let waits = job.filter(|job| job.state == State::Waiting && job.group.is_none());
                let Some(id) = waits.map(|job| job.id) else {
                    return;
                };
                let place = self.rows().position(|job| job.id == id).unwrap_or(0);
                let to = match way {
                    "up" => place.checked_sub(1),
                    _ => Some(place + 1),
                };
                if let Some(to) = to {
                    self.move_row(id, to, cx);
                    self.go_to(at, cx);
                }
            }
            way @ ("up" | "down" | "left" | "right")
                if bare
                    && (on_row || way == "up" || way == "down")
                    && self.downloads.beside(at, way).is_some() =>
            {
                if let Some(next) = self.downloads.beside(at, way) {
                    self.downloads.focus.focus(window, cx);
                    self.go_to(next, cx);
                }
            }
            // From any picture in the last line to the row below the post.
            "down" if bare && self.downloads.after_tiles(at).is_some() => {
                if let Some(next) = self.downloads.after_tiles(at).flatten() {
                    self.downloads.focus.focus(window, cx);
                    self.go_to(next, cx);
                }
            }
            "up" if bare && ix == 0 => self.give_back(None, window, cx),
            way @ ("up" | "down") if bare => {
                let next = if way == "up" { ix - 1 } else { ix + 1 };
                if let Some(next) = lines.get(next) {
                    self.downloads.focus.focus(window, cx);
                    self.go_to(*next, cx);
                }
            }
            "home" if bare => self.go_to(lines[0], cx),
            "end" if bare => self.go_to(lines[lines.len() - 1], cx),
            "escape" if bare => self.give_back(None, window, cx),
            "f10" if keys.shift => self.open_row_menu(at, window, cx),
            "delete" if bare && !e.is_held => {
                if let Some(job) = job {
                    self.remove(&job, cx);
                }
            }
            way @ ("left" | "right") if bare && on_row => match at {
                Key::Job(id) if self.downloads.folds.contains_key(&id) => {
                    self.fold(id, Some(way == "right"), cx);
                }
                // From a video to its playlist.
                Key::Job(_) if way == "left" => {
                    if let Some(header) = job.and_then(|job| job.group) {
                        self.go_to(Key::Job(header), cx);
                    }
                }
                Key::All(header) if way == "left" => self.go_to(Key::Job(header), cx),
                _ => {}
            },
            "space" if bare && on_row && !e.is_held => match (at, job) {
                (Key::All(header), _) => self.tick_all(header, cx),
                (_, Some(job)) => match (job.group, &job.state) {
                    (Some(_), State::Ready) => self.tick(job.id, cx),
                    _ => {
                        if let Some(act) = self.turning_act(&job) {
                            self.act(job.id, act, cx);
                        }
                    }
                },
                _ => {}
            },
            "enter" if bare && on_row && !e.is_held => match (at, job) {
                (Key::All(header), _) => self.tick_all(header, cx),
                (Key::Tools, _) => self.fetch_tools_again(cx),
                (_, Some(job)) if job.group.is_some() && job.state == State::Ready => {
                    self.tick(job.id, cx);
                }
                (_, Some(job)) => {
                    if let Some(act) = self.main_act(&job)
                        && !self.comes_too_soon(job.id, act)
                    {
                        self.act(job.id, act, cx);
                    }
                }
                _ => {}
            },
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
    }
}
