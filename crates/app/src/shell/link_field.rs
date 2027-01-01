//! The field for links, and everything that pastes one.

use blinksave_engine::{api::Command, settings::Tab, ytdlp::is_web_address};
use gpui::{
    AnyElement, ClipboardItem, Context, FontWeight, InteractiveElement as _, IntoElement as _,
    MouseButton, MouseDownEvent, ParentElement as _, Role, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, Window, div, rgb, transparent_black,
};
use gpui_component::input::{Input, InputEvent};

use super::{
    Shell,
    controls::{button, ring, small_button},
    parts::text_width,
};
use crate::{
    fading::Stage,
    platform::copied_text,
    zoom::{Layout, px},
};

const NO_LINK: &str = "That is not a link. It should start with https://";
const NOTHING: &str = "There is no link to paste";
/// What the field says at rest.
pub(super) const EMPTY: &str = "Paste a link";
/// Who has copied more than this has copied no links.
const LONGEST: usize = 20_000;

/// The links that were copied in another program. The field shows them in the place of its words,
/// and a right click adds them.
#[derive(Default)]
pub struct Offer {
    links: Vec<String>,
    /// What was copied when the clipboard was read last.
    copied: Option<u32>,
    /// What the field says now.
    words: Option<SharedString>,
}

impl Shell {
    pub(super) fn link_field(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let shell = cx.weak_entity();
        let text = Input::new(&self.link).on_paste(move |item, window, cx| {
            let pasted = shell.update(cx, |this, cx| this.paste(item, window, cx));
            pasted.unwrap_or(false)
        });
        let filled = &self.downloads.filled;
        let stage = Stage {
            shown: filled.draw(window, cx),
            live: filled.on,
        };
        // In the smallest window it is a sign, and takes room only if needed.
        let small = self.stacks();
        let add = match small {
            true => small_button("add", "plus", &self.palette).aria_label("Add"),
            false => button("add", "Add", true, &self.palette),
        };
        let add = add
            .tab_stop(filled.on)
            .on_click(cx.listener(|this, _, window, cx| this.add_typed(window, cx)));
        // Elsewhere its room is always kept.
        let shows = !small || stage.live || stage.shown > 0.;
        let right_click = cx.listener(|this, e: &MouseDownEvent, window, cx| {
            if e.button == MouseButton::Right && this.take_copied(window, cx) {
                window.prevent_default();
                cx.stop_propagation();
            }
        });
        let add = shows.then(|| stage.picture(add.opacity(stage.shown)));
        self.field("link", "link", text, &self.link, window, cx)
            // Else the field opens its own menu.
            .capture_any_mouse_down(right_click)
            .children(add)
    }

    /// The user comes from another program, and may have copied a link there.
    pub(super) fn look_at_clipboard(&mut self, cx: &mut Context<Self>) {
        let copied = match may_look() {
            true if is_trial() => Some(0),
            true => copied_text(),
            false => None,
        };
        let offer = &mut self.downloads.offer;
        if copied.is_some() && copied == offer.copied {
            return;
        }
        let item = copied.and_then(|_| clipboard(cx));
        // Another program can hold the clipboard just now. Then it is read the next time.
        offer.copied = copied.filter(|_| item.is_some());
        offer.links = item.and_then(short_links).unwrap_or_default();
        cx.notify();
    }

    /// Adds the copied links, if the field is empty. Says whether it did.
    fn take_copied(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.link.read(cx).value().is_empty() {
            return false;
        }
        let item = may_look().then(|| clipboard(cx)).flatten();
        let Some(links) = item.and_then(short_links) else {
            return false;
        };
        self.add(links, cx);
        self.give_back(None, window, cx);
        true
    }

    /// Writes the copied link into the empty field, or its usual words. A link that is here
    /// already is not offered once more.
    pub(super) fn show_offer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let here = |link: &String| {
            self.jobs.values().any(|job| job.url == *link)
                || self.history.iter().any(|entry| entry.page == *link)
        };
        let links = &self.downloads.offer.links;
        let words: SharedString = match &links[..] {
            links if links.iter().all(here) => EMPTY.into(),
            [link] => self.short_link(link, window).into(),
            links => format!("{} links", links.len()).into(),
        };
        let shown = &mut self.downloads.offer.words;
        if shown.as_ref() != Some(&words) {
            *shown = Some(words.clone());
            self.link
                .update(cx, |link, cx| link.set_placeholder(words, window, cx));
        }
    }

    /// As much of it as fits beside the button.
    fn short_link(&self, link: &str, window: &Window) -> String {
        let link = link.split_once("://").map_or(link, |(_, rest)| rest);
        let link = link.strip_prefix("www.").unwrap_or(link);
        let room = self.column_width() - 53. - if self.stacks() { 0. } else { 76. };
        let fits = |text: &str| {
            let text = text.to_owned().into();
            text_width(&text, 15., FontWeight::NORMAL, window) <= px(room)
        };
        if fits(link) {
            return link.into();
        }
        let ends: Vec<usize> = link.char_indices().map(|(at, _)| at).collect();
        let cut = |count: usize| format!("{}…", &link[..ends[count]]);
        let most = ends.partition_point(|at| fits(&format!("{}…", &link[..*at])));
        cut(most.saturating_sub(1))
    }

    /// At the right end of the line below the field.
    pub(super) fn clear_button(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let way = &self.downloads.clearable;
        let stage = Stage {
            shown: way.draw(window, cx),
            live: way.on,
        };
        let crowded = self.layout() == Layout::Tiny && self.downloads.refused.is_some();
        if stage.shown == 0. && !stage.live || crowded {
            return None;
        }
        let p = &self.palette;
        let (hover, pressed, ink) = (p.over(0.08), p.over(0.18), rgb(p.ink));
        let ring = rgb(ring(p));
        let clear = div()
            .id("clear")
            .role(Role::Button)
            .aria_label("Clear finished")
            .tab_index(0)
            .flex_none()
            .h(px(20.))
            .px(px(6.))
            .mr(px(-8.))
            .border_2()
            .border_color(transparent_black())
            .focus_visible(move |d| d.border_color(ring))
            .rounded(px(6.))
            .flex()
            .items_center()
            .font_weight(FontWeight::MEDIUM)
            .whitespace_nowrap()
            .text_color(rgb(p.row_small()))
            .cursor_pointer()
            .hover(move |d| d.bg(hover).text_color(ink))
            .active(move |d| d.bg(pressed))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(|this, _, window, cx| {
                this.send(Command::ClearSaved);
                this.give_back(None, window, cx);
            }))
            .child("Clear finished");
        Some(stage.picture(clear.opacity(stage.shown)).into_any_element())
    }

    pub(super) fn link_changed(
        &mut self,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                self.downloads.refused = None;
                let filled = !self.link.read(cx).value().is_empty();
                self.downloads.filled.turn(filled, cx);
                cx.notify();
            }
            InputEvent::PressEnter { .. } => self.add_typed(window, cx),
            _ => {}
        }
    }

    /// Adds what is in the field.
    fn add_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.link.read(cx).value().to_string();
        let Some(links) = links_in(&text) else {
            if !text.trim().is_empty() {
                self.refuse(NO_LINK, cx);
            }
            return;
        };
        self.add(links, cx);
        self.link
            .update(cx, |link, cx| link.set_value("", window, cx));
        self.downloads.filled.turn(false, cx);
        self.give_back(None, window, cx);
    }

    /// Adds the links in `item` if it holds nothing else. Says whether it did.
    fn paste(&mut self, item: &ClipboardItem, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(links) = item.text().and_then(|text| links_in(&text)) else {
            return false;
        };
        self.show_tab(Tab::Downloads, false, window, cx);
        self.add(links, cx);
        true
    }

    /// Ctrl V outside of any field, or the button that says the same.
    pub(super) fn paste_asked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let item = clipboard(cx);
        if item
            .as_ref()
            .is_some_and(|item| self.paste(item, window, cx))
        {
            return;
        }
        let text = item.and_then(|item| item.text()).unwrap_or_default();
        self.show_tab(Tab::Downloads, false, window, cx);
        let why = if text.trim().is_empty() {
            NOTHING
        } else {
            NO_LINK
        };
        self.refuse(why, cx);
    }

    fn add(&mut self, links: Vec<String>, cx: &mut Context<Self>) {
        self.downloads.refused = None;
        if self.downloads.offer.links == links {
            self.downloads.offer.links.clear();
        }
        self.downloads.expected += links.len();
        self.send(Command::Add(links));
        cx.notify();
    }

    fn refuse(&mut self, why: &'static str, cx: &mut Context<Self>) {
        self.downloads.refused = Some(why);
        cx.notify();
    }

    /// The engine could do nothing with a link either.
    pub(super) fn not_a_link(&mut self, cx: &mut Context<Self>) {
        self.downloads.expected = 0;
        self.refuse(NO_LINK, cx);
    }
}

/// The lines of `text`, if all of them are links.
fn links_in(text: &str) -> Option<Vec<String>> {
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let links: Vec<_> = lines.map(String::from).collect();
    let all = !links.is_empty() && links.iter().all(|link| is_web_address(link));
    all.then_some(links)
}

/// Trials bring their own clipboard in `BLINKSAVE_CLIPBOARD`, so that they
/// leave that of the user alone.
#[cfg(debug_assertions)]
pub(super) fn trial_clipboard() -> Option<ClipboardItem> {
    std::env::var("BLINKSAVE_CLIPBOARD")
        .ok()
        .map(ClipboardItem::new_string)
}

/// A trial without a clipboard of its own has none.
fn may_look() -> bool {
    is_trial() || std::env::var_os("BLINKSAVE_DATA").is_none()
}

fn is_trial() -> bool {
    #[cfg(debug_assertions)]
    return trial_clipboard().is_some();
    #[cfg(not(debug_assertions))]
    false
}

fn short_links(item: ClipboardItem) -> Option<Vec<String>> {
    let text = item.text()?;
    (text.len() <= LONGEST).then(|| links_in(&text)).flatten()
}

fn clipboard(cx: &Context<Shell>) -> Option<ClipboardItem> {
    #[cfg(debug_assertions)]
    if let Some(item) = trial_clipboard() {
        return Some(item);
    }
    cx.read_from_clipboard()
}

#[cfg(debug_assertions)]
impl Shell {
    /// The field would ask the real clipboard.
    pub(super) fn paste_of_trial(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = trial_clipboard() else {
            return;
        };
        cx.stop_propagation();
        if !self.paste(&item, window, cx) {
            let text = item.text().unwrap_or_default().replace('\n', "");
            self.link
                .update(cx, |link, cx| link.insert(text, window, cx));
        }
    }
}
