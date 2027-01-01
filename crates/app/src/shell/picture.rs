//! The pictures of the videos. GPUI keeps every picture that it has decoded
//! until it is told otherwise, so the window counts them and lets go.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::Instant,
};

use gpui::{
    App, Bounds, Context, Corners, Div, Entity, IntoElement as _, ObjectFit, ParentElement as _,
    Pixels, RenderImage, RetainAllImageCache, Styled as _, StyledImage as _, Window, black, canvas,
    div, img, prelude::FluentBuilder as _, rgb, white,
};

use super::{
    Shell,
    parts::{icon, motion},
};
use crate::{theme::Palette, zoom::px};

/// How many pictures are kept decoded. One is up to 320 wide.
const KEPT: usize = 80;

/// The size of a picture and its corners.
#[derive(Clone, Copy, PartialEq)]
pub struct Frame {
    pub width: f32,
    pub height: f32,
    pub corner: f32,
}

impl Frame {
    const fn new(width: f32, height: f32, corner: f32) -> Self {
        Self {
            width,
            height,
            corner,
        }
    }

    /// Of a row of Downloads.
    pub const LARGE: Self = Self::new(114., 64., 8.);
    /// Of a row of the history, and of Downloads in a small window.
    pub const SMALL: Self = Self::new(80., 45., 7.);
    /// Of a video of a playlist.
    pub const VIDEO: Self = Self::new(64., 36., 6.);
    pub const SMALL_VIDEO: Self = Self::new(48., 27., 5.);
}

/// All pictures of the window. One is loaded when it is drawn first.
pub struct Pictures {
    cache: Entity<RetainAllImageCache>,
    seen: RefCell<HashMap<PathBuf, Seen>>,
    frame: Cell<u64>,
}

struct Seen {
    /// The frame that showed it last.
    frame: u64,
    /// It was not there at once, so it fades in.
    late: bool,
    came: Option<Instant>,
    /// The cache holds it, and lets go of it.
    image: Weak<RenderImage>,
}

impl Pictures {
    pub fn new(cx: &mut App) -> Self {
        Self {
            cache: RetainAllImageCache::new(cx),
            seen: RefCell::default(),
            frame: Cell::new(0),
        }
    }

    /// Lets go of those that were shown longest ago. Call this once before
    /// each frame.
    pub fn sweep(&self, window: &mut Window, cx: &mut App) {
        let last = self.frame.get();
        self.frame.set(last + 1);
        let mut seen = self.seen.borrow_mut();
        if seen.len() <= KEPT {
            return;
        }
        let mut hidden: Vec<_> = seen
            .iter()
            .filter(|(_, seen)| seen.frame < last)
            .map(|(file, seen)| (seen.frame, file.clone()))
            .collect();
        hidden.sort_unstable();
        let many = seen.len() - KEPT;
        self.cache.update(cx, |cache, cx| {
            for (_, file) in hidden.into_iter().take(many) {
                cache.remove(&file.clone().into(), window, cx);
                seen.remove(&file);
            }
        });
    }

    /// The picture in `file` as it is in the memory, if it has been shown.
    pub fn image(&self, file: &Path) -> Option<Arc<RenderImage>> {
        self.seen.borrow().get(file)?.image.upgrade()
    }

    /// The picture in `file`, or the icon `sign` as long as there is none.
    /// More can be laid over it as children.
    pub fn draw(
        &self,
        file: Option<&Path>,
        sign: &str,
        frame: Frame,
        p: &Palette,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let corner = px(frame.corner);
        let picture = file.and_then(|file| {
            let source = file.to_path_buf().into();
            let loaded = self
                .cache
                .update(cx, |cache, cx| cache.load(&source, window, cx));
            let now = cx.background_executor().now();
            let mut all = self.seen.borrow_mut();
            let seen = all.entry(file.to_path_buf()).or_insert(Seen {
                frame: 0,
                late: loaded.is_none(),
                came: None,
                image: Weak::new(),
            });
            seen.frame = self.frame.get();
            // A file that is no picture gives an error, and the icon stays.
            let image = loaded?.ok().filter(|image| image.frame_count() > 0)?;
            seen.image = Arc::downgrade(&image);
            let came = *seen.came.get_or_insert(now);
            let t = if seen.late {
                motion(came, window, cx)
            } else {
                1.
            };
            Some((image, t))
        });
        let shown = picture.as_ref().map_or(0., |(_, t)| *t);
        div()
            .relative()
            .flex_none()
            .w(px(frame.width))
            .h(px(frame.height))
            .rounded(corner)
            .flex()
            .items_center()
            .justify_center()
            // Its colour would show at the round corners of the picture.
            .when(shown < 1., |d| {
                d.bg(p.over(0.07))
                    .child(icon(sign, p.on_page(0.6)).opacity(1. - shown))
            })
            .children(picture.map(|(image, t)| {
                let size = image.size(0);
                // What counts in a tall picture is mostly in its upper part.
                if frame.width > frame.height && size.width < size.height {
                    return upper_part(image, corner).opacity(t).into_any_element();
                }
                // Without an id it shows the first frame of a moving one.
                img(image)
                    .absolute()
                    .inset_0()
                    .size_full()
                    .rounded(corner)
                    .object_fit(ObjectFit::Cover)
                    .opacity(t)
                    .into_any_element()
            }))
    }
}

/// How much of what does not fit is cut off above.
const ABOVE: f32 = 0.09;

fn upper_part(image: Arc<RenderImage>, corner: Pixels) -> Div {
    let paint = move |bounds: Bounds<Pixels>, (), window: &mut Window, _: &mut App| {
        let of = image.size(0);
        let height = bounds.size.width * (of.height.0 as f32 / of.width.0.max(1) as f32);
        let mut whole = bounds;
        whole.size.height = height;
        whole.origin.y -= (height - bounds.size.height) * ABOVE;
        // It fails only if the card has no room for it.
        let _ = window.paint_image(bounds, whole, Corners::all(corner), image, 0, false);
    };
    let picture = canvas(|_, _, _| (), paint).size_full();
    div().absolute().inset_0().child(picture)
}

/// Two more pictures look out from behind that of a playlist or a post.
pub fn slips(p: &Palette) -> [Div; 2] {
    [(6., 4., 0.24), (12., 8., 0.14)].map(|(side, up, shade)| {
        div()
            .absolute()
            .left(px(side))
            .right(px(side))
            .top(px(-up))
            .h(px(3.))
            .rounded_t(px(6.))
            .bg(rgb(p.on_page(shade)))
    })
}

/// How long the video is, at the lower right corner of its picture.
pub fn length_label(text: String, small: bool) -> Div {
    let (height, side, edge, size) = if small {
        (16., 4., 4., 11.)
    } else {
        (18., 5., 5., 12.)
    };
    div()
        .absolute()
        .right(px(edge))
        .bottom(px(edge))
        .h(px(height))
        .px(px(side))
        .rounded(px(5.))
        .bg(black().opacity(0.72))
        .text_color(white())
        .text_size(px(size))
        .line_height(px(height))
        .child(text)
}

impl Shell {
    pub fn picture(
        &self,
        file: Option<&Path>,
        sign: &str,
        frame: Frame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.pictures
            .draw(file, sign, frame, &self.palette, window, cx)
    }
}
