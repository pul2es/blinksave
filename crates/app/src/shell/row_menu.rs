//! The menu of a whole row: all that can be done with it. Shift F10 opens it,
//! and in a very small window a button with three dots.

use blinksave_engine::{
    api::Command,
    queue::{Job, JobId, State},
};
use gpui::{
    Context, InteractiveElement as _, Stateful, StatefulInteractiveElement as _, Window,
    prelude::FluentBuilder as _,
};

use super::{
    Shell,
    controls::small_menu_button,
    menu::{Entry, Item, Menu},
    parts::tip,
    pickers::{Pick, has_subs, in_row, languages, whole},
    places::Key,
    row::Act,
};

/// Its key.
pub const ROW_MENU: &str = "row-menu";

#[derive(Clone)]
enum Do {
    Choose(Pick),
    Act(Act),
    WholePlaylist,
    Remove,
}

fn is_ready(job: &Job) -> bool {
    job.state == State::Ready && job.group.is_none() && !job.is_post()
}

fn items(shell: &Shell, id: JobId) -> Vec<Item<Do>> {
    let Some(job) = shell.jobs.get(&id) else {
        return Vec::new();
    };
    let remove = Entry::new(Do::Remove, "Remove").icon("x").remark("Delete");
    if !is_ready(job) {
        let main = shell
            .main_act(job)
            .filter(|_| job.group.is_none() || job.state != State::Ready);
        // `Skip` has taken its button.
        let pause = main.filter(|act| *act == Act::Skip);
        let pause = pause.and_then(|_| shell.turning_act(job));
        let acts = pause.into_iter().chain(main).map(|act| {
            Entry::new(Do::Act(act), act.spoken())
                .icon(act.icon())
                .item()
        });
        return acts.chain([remove.item()]).collect();
    }
    let choose = |item: Item<Pick>| item.map(Do::Choose);
    let mut items: Vec<_> = whole(job, shell.editing())
        .into_iter()
        .map(choose)
        .collect();
    items.push(Item::Heading("More"));
    if job.media.as_ref().is_some_and(|media| media.in_playlist) {
        let whole = Entry::new(Do::WholePlaylist, "Whole playlist").icon("download-simple");
        items.push(whole.item());
    }
    items.push(remove.item());
    // The longest part comes last.
    if has_subs(job) {
        items.push(Item::Heading("Subtitles"));
        items.extend(languages(job).into_iter().map(choose));
    }
    items
}

fn row_menu(ready: bool, id: JobId) -> Menu {
    let menu = Menu::new(
        "Download",
        if ready { 248. } else { 216. },
        move |shell| items(shell, id),
        move |shell, what: Do, window, cx| match what {
            Do::Choose(pick) => shell.pick(id, pick, cx),
            Do::Act(act) => shell.act(id, act, cx),
            Do::WholePlaylist => {
                shell.close_menu(window, cx);
                shell.send(Command::TakeWholePlaylist(id));
            }
            Do::Remove => {
                shell.close_menu(window, cx);
                if let Some(job) = shell.jobs.get(&id).cloned() {
                    shell.remove(&job, cx);
                }
            }
        },
    );
    if ready { menu.stays() } else { menu }
}

impl Shell {
    pub(super) fn open_row_menu(&mut self, at: Key, window: &mut Window, cx: &mut Context<Self>) {
        let Some(job) = at.job().and_then(|id| self.jobs.get(&id)) else {
            return;
        };
        let (id, menu) = (job.id, row_menu(is_ready(job), job.id));
        // The row has the exact place for it.
        let Some(place) = self.downloads.bounds_of(at) else {
            return;
        };
        let menu = if self.slim() { menu.right() } else { menu };
        self.open_menu(in_row(ROW_MENU, id), place, menu, true, window, cx);
    }

    /// The button that opens it.
    pub(super) fn dots(
        &self,
        job: &Job,
        current: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let (key, p) = (in_row(ROW_MENU, job.id), &self.palette);
        let (id, ready, open) = (job.id, is_ready(job), self.menu_open(&key));
        let button = small_menu_button(key.clone(), "dots-three", open, p)
            .aria_label("More")
            .tab_stop(current)
            .when(!open, |d| d.tooltip(tip(p, "More", "")));
        self.opens_menu(button, key, move || row_menu(ready, id).right(), cx)
    }

    /// The menu of a row must not offer what was right a moment ago.
    pub(super) fn menu_of_row_told(
        &mut self,
        id: JobId,
        old: Option<&Job>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.menu_open(&in_row(ROW_MENU, id)) {
            return;
        }
        let ready = self.jobs.get(&id).is_some_and(is_ready);
        if old.is_some_and(|old| is_ready(old) != ready) {
            // It is another menu now.
            self.close_menu(window, cx);
        } else {
            self.renew_menu(cx);
        }
    }
}
