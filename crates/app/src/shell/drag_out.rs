//! Dragging saved files out of the window, into the timeline of an editor or
//! into a folder. A row of the downloads or of the history calls
//! [`Shell::hold_files`] when the button goes down on it, and lays
//! [`Shell::held_spot`] over its picture. All else is here and in
//! `platform/drag_out`.

use std::{cell::Cell, path::PathBuf, rc::Rc, sync::Arc};

use blinksave_engine::queue::JobId;
use gpui::{
    AssetSource as _, ClickEvent, Context, DispatchPhase, IntoElement, MouseButton, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, RenderImage, Styled as _, Window, canvas, size,
};

use super::{
    Shell,
    parts::{Spot, spot},
    restart::Restart,
};
use crate::{
    assets::Assets,
    platform::{DragOut, Ended, Home, drag_out, handle_of, is_drag},
    zoom::px,
};

/// The picture in the hand: of a row, and of a picture in a post.
pub const WIDE: (f32, f32) = (96., 54.);
pub const TALL: (f32, f32) = (96., 116.);
const CORNER: f32 = 7.;

/// The row that has the files.
#[derive(Clone, Copy, PartialEq)]
pub enum From {
    /// Also the header of a playlist.
    Job(JobId),
    /// An entry of the history.
    Entry(u64),
}

/// What a row gives to a drag.
#[derive(Clone)]
pub struct Files {
    pub from: From,
    pub paths: Vec<PathBuf>,
    /// The file of the picture, and the icon if there is none.
    pub picture: Option<PathBuf>,
    pub sign: &'static str,
    /// Of the picture in the row.
    pub corner: f32,
    /// `WIDE` or `TALL`.
    pub hand: (f32, f32),
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    /// The button is down, and nothing has moved yet.
    Pressed,
    /// The pointer has left, and the files are being looked for.
    Leaves,
    /// Windows has the drag.
    Out,
}

pub struct Held {
    files: Files,
    at: Point<Pixels>,
    stage: Rc<Cell<Stage>>,
    /// Where the picture of the row is in this frame, if it is in sight.
    spot: Spot,
}

impl Shell {
    /// The button went down on a row that has these files. If the pointer then
    /// goes far enough, they are dragged; else it stays a click.
    pub(super) fn hold_files(&mut self, files: Files, at: Point<Pixels>, cx: &mut Context<Self>) {
        let out = |held: &Held| held.stage.get() == Stage::Out;
        if self.held.as_ref().is_some_and(out) {
            return;
        }
        self.held = Some(Held {
            files,
            at,
            stage: Rc::new(Cell::new(Stage::Pressed)),
            spot: Spot::default(),
        });
        cx.notify();
    }

    /// Windows has the drag, or will have it in a moment, or a target is still
    /// busy with the files.
    pub(super) fn files_are_out(&self) -> bool {
        let out = |held: &Held| held.stage.get() != Stage::Pressed;
        self.held.as_ref().is_some_and(out)
    }

    /// Whether this row is the one whose files have left.
    pub(super) fn is_in_hand(&self, row: From) -> bool {
        let held = self.held.as_ref().filter(|held| held.files.from == row);
        held.is_some_and(|held| held.stage.get() != Stage::Pressed)
    }

    /// Whether this click is none, as the pointer went far enough for a drag,
    /// even if it came back.
    pub(super) fn was_drag(&self, e: &ClickEvent, window: &Window) -> bool {
        match e {
            ClickEvent::Mouse(click) => {
                self.dragged || is_drag(window, click.down.position, click.up.position)
            }
            _ => false,
        }
    }

    /// Belongs in the picture of a row, which the drag lifts from there. Only
    /// the row that is held has one.
    pub(super) fn held_spot(&self, row: From) -> Option<impl IntoElement + use<>> {
        let held = self.held.as_ref()?;
        (held.files.from == row).then(|| spot(&held.spot))
    }

    /// To be called before each frame: the row may not be in it any more.
    pub(super) fn look_for_held(&self) {
        if let Some(held) = &self.held {
            held.spot.set(None);
        }
    }

    /// Follows the mouse wherever it goes while files are held.
    pub(super) fn files_in_hand(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        self.held.as_ref()?;
        let (moved, up) = (cx.weak_entity(), cx.weak_entity());
        let hands = canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = moved.update(cx, |this, cx| this.files_moved(e, window, cx));
                    }
                });
                window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                        let _ = up.update(cx, |this, cx| this.let_files_go(cx));
                    }
                });
            },
        );
        Some(hands.absolute().size_0())
    }

    fn files_moved(&mut self, e: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(held) = &self.held else { return };
        if e.pressed_button != Some(MouseButton::Left) {
            // It came up outside of the window.
            self.let_files_go(cx);
        } else if held.stage.get() == Stage::Pressed && is_drag(window, held.at, e.position) {
            self.drag_files(window, cx);
        }
    }

    /// Once the drag is out, the window is told that the button is up, which it
    /// is not.
    fn let_files_go(&mut self, cx: &mut Context<Self>) {
        if let Some(held) = self.held.take_if(|held| held.stage.get() != Stage::Out) {
            // It may be on its way.
            held.stage.set(Stage::Pressed);
            cx.notify();
        }
    }

    fn drag_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The restart waits for a drag, but not for one more.
        if self.restart == Restart::Now {
            return;
        }
        let Some(held) = &self.held else { return };
        let (files, stage, at) = (held.files.clone(), held.stage.clone(), held.at);
        let own = files.picture.as_deref();
        let own = own.and_then(|file| self.pictures.image(file));
        let (width, height) = if own.is_some() { files.hand } else { WIDE };
        let picture = own.or_else(|| self.stand_in(files.sign, cx));
        let (Some(handle), Some(picture)) = (handle_of(window), picture) else {
            return;
        };
        stage.set(Stage::Leaves);
        self.dragged = true;
        let (begun, spot, sheet) = (stage.clone(), held.spot.clone(), self.sheet_at.clone());
        let corner = px(files.corner);
        let what = DragOut {
            files: files.paths,
            picture,
            pressed: at,
            size: size(px(width), px(height)),
            corner: px(CORNER),
            still: cx.reduce_motion(),
            begins: Box::new(move || {
                let wanted = begun.get() == Stage::Leaves;
                if wanted {
                    begun.set(Stage::Out);
                }
                wanted
            }),
            home: Box::new(move || {
                // Not if it was scrolled away.
                let bounds = spot.get()?;
                let seen = sheet.get().is_none_or(|sheet| sheet.intersects(&bounds));
                seen.then_some(Home { bounds, corner })
            }),
        };
        cx.spawn_in(window, async move |this, cx| {
            let ended = drag_out(handle, what).await;
            let _ = this.update_in(cx, |this, window, cx| {
                cx.notify();
                if let Ended::Missing(gone) = &ended {
                    // Their rows say so then.
                    this.downloads.look_for_files();
                    this.history_page.look_again();
                    if this.goes_without(gone, &stage) {
                        return this.drag_files(window, cx);
                    }
                }
                // Another row may be held by now.
                this.held.take_if(|held| Rc::ptr_eq(&held.stage, &stage));
            });
        })
        .detach();
    }

    /// Whether files are left that can go, and are still wanted: the button has
    /// not come up while all were looked for.
    fn goes_without(&mut self, gone: &[PathBuf], stage: &Rc<Cell<Stage>>) -> bool {
        let same = |held: &&mut Held| Rc::ptr_eq(&held.stage, stage);
        let Some(held) = self.held.as_mut().filter(same) else {
            return false;
        };
        held.files.paths.retain(|path| !gone.contains(path));
        !held.files.paths.is_empty()
    }

    /// The icon on its ground, like in a row without a picture.
    fn stand_in(&self, sign: &str, cx: &Context<Self>) -> Option<Arc<RenderImage>> {
        let icon = Assets.load(&format!("{sign}.svg")).ok()??;
        let p = &self.palette;
        let (ground, ink) = (p.on_page(0.07), p.on_page(0.6));
        let icon = String::from_utf8_lossy(&icon).replace("currentColor", &format!("#{ink:06x}"));
        let icon = icon.replacen("<svg", r#"<svg x="39" y="18" width="18" height="18""#, 1);
        let whole = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 96 54" width="384" height="216"><rect width="96" height="54" fill="#{ground:06x}"/>{icon}</svg>"##
        );
        let drawn = cx.svg_renderer().render_single_frame(whole.as_bytes(), 1.);
        drawn.ok()
    }
}
