//! The licences of all parts of the app and of its tools, in a panel over the
//! window.

use std::sync::LazyLock;

use gpui::{
    Context, Div, ElementId, FocusHandle, FontWeight, InteractiveElement as _, IntoElement,
    KeyDownEvent, ListAlignment, ListOffset, ListState, ParentElement as _, Pixels, Role,
    StatefulInteractiveElement as _, Styled as _, Window, black, div, list, point,
    prelude::FluentBuilder as _, px as exact, relative, rgb, transparent_black,
};
use gpui_component::FocusTrapElement as _;

use super::{
    Shell,
    controls::{ring, small_button},
    parts::{bar_beside, floating, heading, tip},
};
use crate::{theme::Palette, zoom::px};

/// Programs that the app fetches and starts, but does not contain.
const TOOLS: [(&str, &str, &[&str]); 4] = [
    (
        "yt-dlp",
        "The Unlicense. The Windows program holds parts under other licences, and is as a whole \
         under the GNU General Public License 3 or later.",
        &["https://github.com/yt-dlp/yt-dlp"],
    ),
    (
        "ffmpeg",
        "GNU General Public License 3 or later",
        &[
            "https://ffmpeg.org",
            "https://github.com/yt-dlp/FFmpeg-Builds",
        ],
    ),
    ("Deno", "MIT License", &["https://github.com/denoland/deno"]),
    (
        "gallery-dl",
        "GNU General Public License 2",
        &["https://codeberg.org/mikf/gallery-dl"],
    ),
];

/// Made by scripts/licences.ps1 from the parts that are really in the program.
/// A line of dashes begins a new part.
static LINES: LazyLock<Vec<Line>> = LazyLock::new(|| {
    let mut lines = Vec::new();
    let mut new = false;
    for text in include_str!("../../assets/THIRD-PARTY.txt").lines() {
        if is_rule(text) {
            // The room above a heading takes the place of an empty line.
            while lines
                .pop_if(|line: &mut Line| line.text.is_empty())
                .is_some()
            {}
            new = true;
            continue;
        }
        lines.push(Line { text, heads: new });
        new = false;
    }
    lines
});

struct Line {
    text: &'static str,
    /// The first of a part.
    heads: bool,
}

fn is_rule(text: &str) -> bool {
    text.len() == 80 && text.bytes().all(|byte| byte == b'-')
}

pub(super) struct Licences {
    /// The tools are its first item, the lines of the file follow.
    list: ListState,
    pub(super) focus: FocusHandle,
    /// What had the keyboard before.
    back: Option<FocusHandle>,
}

impl Shell {
    pub(super) fn show_licences(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu.close(cx);
        let open = Licences {
            list: ListState::new(LINES.len() + 1, ListAlignment::Top, px(400.)),
            focus: cx.focus_handle(),
            back: window.focused(cx),
        };
        open.focus.focus(window, cx);
        self.licences.open(open, cx);
        cx.notify();
    }

    fn close_licences(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let back = self.licences.close(cx).and_then(|open| open.back.take());
        self.give_back(back, window, cx);
        cx.notify();
    }

    fn licences_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.licences.as_ref() else {
            return;
        };
        let list = &open.list;
        let page = list.viewport_bounds().size.height * 0.9;
        match e.keystroke.key.as_str() {
            "escape" => self.close_licences(window, cx),
            "up" => list.scroll_by(-px(48.)),
            "down" => list.scroll_by(px(48.)),
            "pageup" => list.scroll_by(-page),
            "pagedown" => list.scroll_by(page),
            "home" => list.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: Pixels::ZERO,
            }),
            "end" => list.scroll_to_end(),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn licences_panel(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let p = self.palette;
        let (open, stage) = self.licences.draw(window, cx)?;
        let lines = list(open.list.clone(), move |ix, _, _| match ix {
            0 => tools(&p).into_any_element(),
            _ => line(&LINES[ix - 1], ix == LINES.len(), &p).into_any_element(),
        });
        let close = small_button("close-licences", "x", &p)
            .aria_label("Close")
            .tooltip(tip(&p, "Close", "Esc"))
            .on_click(cx.listener(|this, _, window, cx| this.close_licences(window, cx)));
        let top = div()
            .flex_none()
            .h(px(56.))
            .pl(px(22.))
            .pr(px(14.))
            .flex()
            .items_center()
            .child(heading("Licences").flex_1())
            .child(close);
        let card = floating(&p)
            .id("licences-panel")
            .role(Role::Dialog)
            .aria_label("Licences")
            .w(px(660.))
            .max_w_full()
            .h(px(600.))
            .max_h_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .when(stage.live, |d| {
                d.on_mouse_down_out(cx.listener(|this, _, window, cx| {
                    // A message above it is no reason to close it.
                    if !this.toast_hovered() {
                        this.close_licences(window, cx);
                    }
                }))
            })
            .child(top)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .text_size(px(12.5))
                    .line_height(px(19.))
                    .text_color(rgb(p.on_page(0.8)))
                    .child(lines.size_full())
                    .child(bar_beside(&open.list, 0., &p)),
            );
        let place = div().max_w_full().max_h_full().flex().child(card);
        let ground = div()
            .id("licences-ground")
            .absolute()
            .inset_0()
            .p(exact(16.))
            .flex()
            .items_center()
            .justify_center()
            .bg(black().opacity(0.4 * stage.shown))
            .occlude()
            .child(stage.slide(place, point(px(0.), px(-6.))));
        if !stage.live {
            return Some(stage.picture(ground));
        }
        Some(
            ground
                .track_focus(&open.focus)
                .on_key_down(cx.listener(Self::licences_key))
                .focus_trap("licences-keys", &open.focus)
                .into_any_element(),
        )
    }
}

/// The room at both sides of the text.
fn sides(d: Div) -> Div {
    d.w_full().pl(px(22.)).pr(px(26.))
}

fn title(text: &'static str, p: &Palette) -> Div {
    div()
        .text_size(px(14.))
        .line_height(px(20.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(p.ink))
        .child(text)
}

fn tools(p: &Palette) -> Div {
    let about = "Blinksave fetches these programs from their makers and starts them. They are \
                 not part of it.";
    let entries = TOOLS.iter().map(|(name, licence, addresses)| {
        div()
            .pt(px(14.))
            .child(title(name, p))
            .child(*licence)
            .children(addresses.iter().map(|address| link(address, p)))
    });
    sides(div())
        .pt(px(2.))
        .pb(px(28.))
        .child(about)
        .children(entries)
}

fn link(address: &'static str, p: &Palette) -> Div {
    let (ink, ring) = (rgb(p.accent), rgb(ring(p)));
    let link = div()
        .id(ElementId::from(address))
        .role(Role::Link)
        .aria_label(address)
        .tab_index(0)
        .max_w_full()
        // The ring stands beside the words and takes no room of theirs.
        .mx(px(-5.))
        .px(px(3.))
        .border_2()
        .border_color(transparent_black())
        .rounded(px(5.))
        .focus_visible(move |d| d.border_color(ring))
        .text_color(ink)
        .cursor_pointer()
        .hover(|d| d.underline())
        .child(address)
        .on_click(move |_, _, cx| cx.open_url(address));
    div().flex().child(link)
}

fn line(line: &Line, last: bool, p: &Palette) -> Div {
    let text = if line.heads {
        title(line.text, p)
    } else {
        div().min_h(px(19.)).child(line.text)
    };
    sides(div())
        .line_height(relative(1.5))
        .when(line.heads, |d| d.pt(px(28.)))
        .when(last, |d| d.pb(px(22.)))
        .child(text)
}
