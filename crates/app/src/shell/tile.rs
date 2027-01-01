//! Posts with pictures. They are rows like playlists, but open to the pictures themselves, as
//! these have no names.

use blinksave_engine::{
    place::is_picture_ending,
    queue::{Job, JobId, State},
    ytdlp::PostFile,
};
use gpui::{
    AnyElement, Context, Div, InteractiveElement as _, IntoElement as _, MouseButton,
    ParentElement as _, Role, Stateful, StatefulInteractiveElement as _, Styled as _, Toggled,
    Window, black, div, prelude::FluentBuilder as _, rgb, white,
};

use super::{
    Shell,
    controls::{Ticked, checkbox, ring},
    drag_out::From,
    line::title,
    look::Look,
    parts::{small_line, tip},
    pickers::in_row,
    picture::{Frame, length_label},
    places::{Key, Row, Slot},
    row::Shown,
    words::length,
};
use crate::zoom::px;

/// How much of a picture shows that is not wanted, not there yet or in the hand.
const DIM: f32 = 0.38;
const DIM_LIT: f32 = 0.55;
/// As wide as this a picture can still be told from the others.
const LEAST: f32 = 100.;
const MOST_IN_A_ROW: usize = 5;
/// Below the last pictures, besides what is between all rows.
const BELOW: f32 = 14.;
/// The line that takes all of them, and where the pictures begin after it.
const ALL: f32 = 24.;
const AFTER_ALL: f32 = 32.;
const CORNER: f32 = 8.;

/// How the pictures of a post stand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tiles {
    pub left: f32,
    pub width: f32,
    pub height: f32,
    pub gap: f32,
    pub columns: usize,
}

impl Tiles {
    /// In a column of this width.
    pub fn new(column: f32, tiny: bool) -> Self {
        // As the titles of the rows, or as their pictures where there is little room.
        let (left, gap, shape) = if tiny {
            (0., 8., 138. / 108.)
        } else {
            (128., 10., 168. / 138.)
        };
        let room = (column - left).max(1.);
        let columns = ((room + gap) / (LEAST + gap)) as usize;
        let columns = columns.clamp(2, MOST_IN_A_ROW);
        let width = (room - gap * (columns - 1) as f32) / columns as f32;
        Self {
            left,
            width,
            height: (width * shape).round(),
            gap,
            columns,
        }
    }

    pub fn slot(&self, id: JobId, ix: usize, top: f32) -> Slot {
        let (line, place) = (ix / self.columns, ix % self.columns);
        Slot {
            key: Key::Job(id),
            top: top + line as f32 * (self.height + self.gap),
            height: self.height,
            left: self.left + place as f32 * (self.width + self.gap),
            width: Some(self.width),
        }
    }
}

/// "4 pictures, 1 video".
pub fn counted(pictures: usize, clips: usize) -> String {
    let many = |count: usize, one: &str| match count {
        0 => None,
        1 => Some(format!("1 {one}")),
        _ => Some(format!("{count} {one}s")),
    };
    let parts: Vec<_> = [many(pictures, "picture"), many(clips, "video")]
        .into_iter()
        .flatten()
        .collect();
    parts.join(", ")
}

/// The same of files that are there.
pub fn counted_files<'a>(files: impl Iterator<Item = &'a std::path::Path>) -> String {
    let (pictures, clips): (Vec<_>, Vec<_>) = files.partition(|path| is_picture_ending(path));
    counted(pictures.len(), clips.len())
}

fn file_of(job: &Job) -> Option<&PostFile> {
    job.media.as_ref()?.file.as_ref()
}

pub fn is_picture(job: &Job) -> bool {
    file_of(job).is_some_and(|file| file.picture)
}

impl Shell {
    /// Puts the pictures of a post below its row.
    pub(super) fn lay_tiles(&self, row: &mut Row, header: JobId, ready: bool) {
        let tiles = Tiles::new(self.column_width(), self.tiny());
        let mut top = if self.tiny() { 6. } else { 4. };
        if ready && !self.tiny() {
            row.videos.push(Slot {
                key: Key::All(header),
                top: 0.,
                height: ALL,
                left: tiles.left,
                width: Some(120.),
            });
            top = AFTER_ALL;
        }
        let files = self.order.iter().filter_map(|id| self.jobs.get(id));
        let files = files.filter(|job| job.group == Some(header));
        let slots = files
            .enumerate()
            .map(|(ix, job)| tiles.slot(job.id, ix, top));
        row.videos.extend(slots);
        (row.tiles, row.choosing, row.below) = (Some(tiles.columns), ready, BELOW);
    }

    /// One picture or clip of a post.
    pub(super) fn tile(
        &self,
        job: &Job,
        look: &Look,
        choosing: bool,
        shown: Shown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (p, id) = (&self.palette, job.id);
        let on = !choosing || !self.downloads.unticked.contains(&id);
        let missing = self.downloads.missing.contains(&id);
        let there = matches!(job.state, State::Saved(_)) && !missing;
        let clear = match choosing {
            true => on,
            false => there && !self.is_in_hand(From::Job(id)),
        };
        let frame = Frame {
            width: shown.width.unwrap_or_default(),
            height: shown.height,
            corner: CORNER,
        };
        let sign = super::row::sign(job);
        let picture = self.picture(job.thumb.as_deref(), sign, frame, window, cx);
        let dim = if shown.lit && choosing { DIM_LIT } else { DIM };
        let line = look.line();
        // What went wrong is said on the picture, as there are no words beside it.
        let wrong = match &job.state {
            State::Failed(_) => Some("Failed"),
            State::Saved(_) if missing => Some("Missing"),
            _ => None,
        };
        let wrong = wrong.map(|word| {
            let whole = line.whole.clone().unwrap_or_else(|| line.text.clone());
            let label = length_label(word.into(), false).right_auto().left(px(5.));
            label.id("wrong").tooltip(tip(p, whole, ""))
        });
        let seconds = job.media.as_ref().and_then(|media| media.seconds);
        let words = job.item.map(|item| match is_picture(job) {
            true => format!("Picture {item}"),
            false => format!("Video {item}"),
        });
        div()
            .id(in_row("job", id))
            .role(Role::ListItem)
            .aria_label(words.unwrap_or_else(|| title(job)))
            .aria_description(line.whole.clone().unwrap_or_else(|| line.text.clone()))
            .absolute()
            .top(px(shown.top))
            .left(px(shown.left))
            .w(px(frame.width))
            .h(px(frame.height))
            .opacity(shown.opacity)
            .when(choosing || there, |d| d.cursor_pointer())
            .when(shown.current, |d| d.aria_active_descendant())
            .child(
                picture
                    .children(self.held_spot(From::Job(id)))
                    .when(!clear, |d| d.opacity(dim)),
            )
            .when(choosing, |d| {
                d.role(Role::CheckBox)
                    .aria_toggled(if on { Toggled::True } else { Toggled::False })
                    .child(self.tick_on_picture(on).absolute().top(px(8.)).left(px(8.)))
            })
            .children(seconds.map(|seconds| length_label(length(seconds), false)))
            .children(wrong)
            .child(
                div()
                    .absolute()
                    .size_0()
                    .children(self.menu_anchor(&in_row(super::row_menu::ROW_MENU, id))),
            )
            .when(shown.ringed, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset(px(-4.))
                        .rounded(px(CORNER + 4.))
                        .border_2()
                        .border_color(rgb(ring(p))),
                )
            })
            .on_mouse_down(MouseButton::Left, cx.listener(Self::press_files(id)))
            .on_click(cx.listener(move |this, e: &gpui::ClickEvent, window, cx| {
                if choosing {
                    this.tick(id, cx);
                } else if e.click_count() == 1 && !this.was_drag(e, window) {
                    this.open_saved(id, cx);
                }
            }))
    }

    fn open_saved(&mut self, id: JobId, cx: &mut Context<Self>) {
        let Some(State::Saved(file)) = self.jobs.get(&id).map(|job| &job.state) else {
            return;
        };
        self.open_file(vec![file.path.clone()], cx);
        // If it is not there, the picture says so from now on.
        self.downloads.look_for_files();
    }

    /// It has to be seen on a dark picture and on a light one.
    fn tick_on_picture(&self, on: bool) -> Div {
        if on {
            return checkbox(Ticked::All, &self.palette);
        }
        div()
            .size(px(18.))
            .rounded(px(5.))
            .bg(black().opacity(0.34))
            .border(px(1.5))
            .border_color(white().opacity(0.9))
    }

    /// "5 of 7", which takes all files of a post or none.
    pub(super) fn all_files(
        &self,
        header: JobId,
        shown: Option<Shown>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (ticked, toggled, picked, all) = self.ticked(header);
        let (p, words) = (&self.palette, format!("{picked} of {all}"));
        let ring = rgb(ring(p));
        div()
            .id(in_row("all", header))
            .role(Role::CheckBox)
            .aria_label(format!("{words} files"))
            .aria_toggled(toggled)
            .relative()
            .h(px(ALL))
            .pr(px(6.))
            .gap(px(10.))
            .flex()
            .flex_none()
            .items_center()
            .cursor_pointer()
            .child(checkbox(ticked, p))
            .child(small_line(p.row_small()).child(words))
            .on_click(cx.listener(move |this, _, _, cx| this.tick_all(header, cx)))
            .map(|d| match shown {
                Some(shown) => d
                    .absolute()
                    .top(px(shown.top))
                    .left(px(shown.left))
                    .opacity(shown.opacity)
                    .when(shown.current, |d| d.aria_active_descendant())
                    .when(shown.ringed, |d| {
                        d.child(
                            div()
                                .absolute()
                                .inset(px(-4.))
                                .rounded(px(9.))
                                .border_2()
                                .border_color(ring),
                        )
                    }),
                // It stands in the row and is a stop of its own.
                None => d
                    .tab_index(0)
                    .tab_stop(self.downloads.at == Some(Key::Job(header)))
                    .rounded(px(5.))
                    .focus_visible(move |d| d.shadow(vec![around(ring.into())])),
            })
    }

    /// The same as a part of the row.
    pub(super) fn all_files_in_row(&self, header: JobId, cx: &mut Context<Self>) -> AnyElement {
        self.all_files(header, None, cx).into_any_element()
    }
}

fn around(colour: gpui::Hsla) -> gpui::BoxShadow {
    gpui::BoxShadow {
        color: colour,
        offset: gpui::point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(2.),
        inset: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_fill_their_line() {
        let wide = Tiles::new(860., false);
        assert_eq!((wide.columns, wide.height), (5, 168.));
        let tiny = Tiles::new(340., true);
        assert_eq!((tiny.columns, tiny.width, tiny.height), (3, 108., 138.));
        for column in [200., 290., 460., 540., 700.] {
            for is_tiny in [false, true] {
                let tiles = Tiles::new(column, is_tiny);
                let last = tiles.slot(JobId(1), tiles.columns - 1, 0.);
                let end = last.left + tiles.width;
                assert!((end - column).abs() < 0.01 && last.top == 0., "{column}");
                assert!(tiles.slot(JobId(1), tiles.columns, 0.).top > 0.);
            }
        }
    }

    #[test]
    fn files_are_counted_in_words() {
        assert_eq!(counted(6, 1), "6 pictures, 1 video");
        assert_eq!(counted(1, 0), "1 picture");
        assert_eq!(counted(0, 2), "2 videos");
        let files = ["C:/a.JPG", "C:/b.webp", "C:/c.mp4"].map(std::path::Path::new);
        assert_eq!(counted_files(files.into_iter()), "2 pictures, 1 video");
    }
}
