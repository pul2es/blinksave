//! Menus below a button. The window has one at a time.

use std::rc::Rc;

use gpui::{
    Anchor, Bounds, ClickEvent, Context, ElementId, FocusHandle, FontWeight,
    InteractiveElement as _, IntoElement, KeyBinding, KeyDownEvent, MouseDownEvent,
    ParentElement as _, Pixels, Point, Role, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, Toggled, Window, actions, anchored, canvas,
    deferred, div, point, prelude::FluentBuilder as _, px as exact, rgb,
};

use super::{
    Shell,
    controls::{Ticked, checkbox},
    history::entry_of_menu,
    parts::{Spot, beside_words, floating, icon, spot, tabular, trapped},
};
use crate::{gliding::Glide, theme::mix, zoom::px};

actions!(blinksave, [CloseMenu]);

const CONTEXT: &str = "Menu";

/// Tab would else be taken by the ring of controls before the menu sees it.
pub(super) fn bind_keys(cx: &mut gpui::App) {
    let key = |keys| KeyBinding::new(keys, CloseMenu, Some(CONTEXT));
    cx.bind_keys([key("tab"), key("shift-tab")]);
}

const ROW: f32 = 32.;
const PADDING: f32 = 6.;

/// A line of a menu. `T` says what is picked with it.
pub enum Item<T> {
    Heading(&'static str),
    /// Choices side by side, and the number of the one that holds.
    Choices(Vec<(T, &'static str)>, usize),
    Row(Entry<T>),
}

pub struct Entry<T> {
    what: T,
    label: SharedString,
    remark: SharedString,
    icon: Option<&'static str>,
    mark: Mark,
}

#[derive(Clone, Copy, PartialEq)]
enum Mark {
    None,
    /// One of several holds.
    Chosen(bool),
    /// Each for itself.
    Ticked(bool),
}

impl<T> Entry<T> {
    pub fn new(what: T, label: impl Into<SharedString>) -> Self {
        Self {
            what,
            label: label.into(),
            remark: SharedString::default(),
            icon: None,
            mark: Mark::None,
        }
    }

    /// Small text at the right end.
    pub fn remark(mut self, remark: impl Into<SharedString>) -> Self {
        self.remark = remark.into();
        self
    }

    pub fn icon(mut self, name: &'static str) -> Self {
        self.icon = Some(name);
        self
    }

    /// Of a list of which one holds: whether it is this one.
    pub fn chosen(mut self, on: bool) -> Self {
        self.mark = Mark::Chosen(on);
        self
    }

    /// With a checkbox.
    pub fn ticked(mut self, on: bool) -> Self {
        self.mark = Mark::Ticked(on);
        self
    }

    pub fn item(self) -> Item<T> {
        Item::Row(self)
    }

    fn map<U>(self, change: impl FnOnce(T) -> U) -> Entry<U> {
        Entry {
            what: change(self.what),
            label: self.label,
            remark: self.remark,
            icon: self.icon,
            mark: self.mark,
        }
    }
}

impl<T> Item<T> {
    fn height(&self) -> f32 {
        match self {
            Item::Heading(_) => 28.,
            Item::Choices(..) => 36.,
            Item::Row(_) => ROW,
        }
    }

    pub fn map<U>(self, change: impl Fn(T) -> U) -> Item<U> {
        match self {
            Item::Heading(text) => Item::Heading(text),
            Item::Choices(all, chosen) => {
                let all = all.into_iter().map(|(what, label)| (change(what), label));
                Item::Choices(all.collect(), chosen)
            }
            Item::Row(entry) => Item::Row(entry.map(change)),
        }
    }
}

type Run = Rc<dyn Fn(&mut Shell, &mut Window, &mut Context<Shell>)>;
type Items = Vec<Item<Run>>;

pub struct Menu {
    /// For screen readers.
    name: SharedString,
    make: Rc<dyn Fn(&Shell) -> Items>,
    width: f32,
    right: bool,
    stays: bool,
    most_rows: f32,
}

impl Menu {
    /// `name` says for screen readers what is chosen here.
    /// `items` is asked again after each pick if the menu stays open.
    pub fn new<T: Clone + 'static>(
        name: impl Into<SharedString>,
        width: f32,
        items: impl Fn(&Shell) -> Vec<Item<T>> + 'static,
        pick: impl Fn(&mut Shell, T, &mut Window, &mut Context<Shell>) + 'static,
    ) -> Self {
        let pick = Rc::new(pick);
        let run = move |what: T| -> Run {
            let pick = pick.clone();
            Rc::new(move |shell, window, cx| pick(shell, what.clone(), window, cx))
        };
        Self {
            name: name.into(),
            make: Rc::new(move |shell| {
                let items = items(shell).into_iter();
                items.map(|item| item.map(&run)).collect()
            }),
            width,
            right: false,
            stays: false,
            most_rows: f32::INFINITY,
        }
    }

    /// Another name than it was made with.
    pub fn named(mut self, name: impl Into<SharedString>) -> Self {
        self.name = name.into();
        self
    }

    /// Ends flush with the right edge of its button.
    pub fn right(mut self) -> Self {
        self.right = true;
        self
    }

    /// A pick does not close it.
    pub fn stays(mut self) -> Self {
        self.stays = true;
        self
    }

    /// Scrolls beyond so many rows. A half shows that there are more.
    pub fn most_rows(mut self, rows: f32) -> Self {
        self.most_rows = rows;
        self
    }
}

pub struct OpenMenu {
    menu: Menu,
    /// The button it belongs to.
    key: ElementId,
    at: Bounds<Pixels>,
    /// The button was drawn with this menu, so without it the menu closes.
    anchored: bool,
    /// As they were when it opened: what was picked may read otherwise at
    /// once, while the menu still fades.
    items: Items,
    /// Among all items.
    picked: Option<usize>,
    pub(super) focus: FocusHandle,
    /// What had the keyboard before.
    back: Option<FocusHandle>,
    scroll: ScrollHandle,
    glide: Glide<usize>,
}

impl OpenMenu {
    pub(super) fn key(&self) -> &ElementId {
        &self.key
    }

    /// The entry of the history that it belongs to.
    pub(super) fn row(&self) -> Option<u64> {
        entry_of_menu(&self.key)
    }

    /// The next row that begins with what was typed.
    fn beginning(&self, typed: &str) -> Option<usize> {
        let (typed, count) = (typed.to_lowercase(), self.items.len());
        let start = self.picked.map_or(0, |ix| ix + 1);
        let mut all = (0..count).map(|n| (start + n) % count);
        all.find(|ix| match &self.items[*ix] {
            Item::Row(entry) => entry.label.to_lowercase().starts_with(&typed),
            _ => false,
        })
    }

    /// The next row up or down, round the ends.
    fn step(&self, way: isize) -> Option<usize> {
        let count = self.items.len() as isize;
        let start = match self.picked {
            Some(ix) => ix as isize,
            None if way > 0 => -1,
            None => count,
        };
        (1..=count)
            .map(|n| (start + way * n).rem_euclid(count.max(1)) as usize)
            .find(|ix| matches!(self.items[*ix], Item::Row(_)))
    }
}

impl Shell {
    /// Makes `button` open a menu, and close it if it is open. The button gets
    /// `.relative()`. Ask `menu_open(&key)` for its look.
    pub fn opens_menu(
        &self,
        button: Stateful<gpui::Div>,
        key: impl Into<ElementId>,
        menu: impl Fn() -> Menu + 'static,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let (at, key) = (Spot::default(), key.into());
        let anchor = self.menu_anchor(&key);
        // The place counts from inside of the border, which the menu ignores.
        let edge = px(-2.);
        let whole = div()
            .absolute()
            .top(edge)
            .bottom(edge)
            .left(edge)
            .right(edge);
        button
            .relative()
            .child(whole.child(spot(&at)).children(anchor))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                let shut = this.menu_shut.take();
                let press = match e {
                    ClickEvent::Mouse(click) => Some(click.down.position),
                    _ => None,
                };
                // The press on it has closed its menu already.
                if press.is_some() && press == shut {
                    return;
                }
                if let Some(at) = at.get() {
                    this.open_menu(key.clone(), at, menu(), press.is_none(), window, cx);
                }
            }))
    }

    /// Lies in the element that the menu `key` belongs to, and is as large. The
    /// menu goes where the element goes, and closes when that is gone. Buttons
    /// of `opens_menu` have it. Without one the menu closes when the list
    /// changes.
    pub fn menu_anchor(&self, key: &ElementId) -> Option<impl IntoElement + use<>> {
        self.menu_open(key).then(|| spot(&self.menu_at))
    }

    /// Looks where the button of the open menu is in this frame. It is drawn
    /// after all buttons.
    fn menu_follows(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let open = self.menu.as_ref()?;
        let (was, anchored) = (open.at, open.anchored);
        let (at, this) = (self.menu_at.clone(), cx.weak_entity());
        let look = move |_: Bounds<Pixels>, window: &mut Window, cx: &mut gpui::App| {
            let now = at.take();
            let same = match now {
                Some(now) => anchored && now == was,
                None => !anchored,
            };
            if same {
                return;
            }
            window.defer(cx, move |window, cx| {
                let _ = this.update(cx, |this, cx| match (this.menu.as_mut(), now) {
                    (Some(open), Some(now)) => {
                        (open.at, open.anchored) = (now, true);
                        cx.notify();
                    }
                    (Some(_), None) => this.close_menu(window, cx),
                    (None, _) => {}
                });
            });
        };
        Some(canvas(look, |_, _, _, _| ()).absolute().size_0())
    }

    /// The list has changed. A menu that cannot follow its row closes.
    pub(super) fn list_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.as_ref().is_some_and(|open| !open.anchored) {
            self.close_menu(window, cx);
        }
    }

    /// Whether the wheel turns inside of the open menu.
    pub(super) fn menu_has(&self, place: Point<Pixels>) -> bool {
        let open = self.menu.as_ref();
        open.is_some_and(|open| open.scroll.bounds().contains(&place))
    }

    pub fn menu_open(&self, key: &ElementId) -> bool {
        self.menu.as_ref().is_some_and(|menu| menu.key == *key)
    }

    /// Below `at`, or above it if there is no room. `by_key`: the first row is
    /// picked at once.
    pub fn open_menu(
        &mut self,
        key: ElementId,
        at: Bounds<Pixels>,
        menu: Menu,
        by_key: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let back = window.focused(cx);
        let items = (menu.make)(self);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mut open = OpenMenu {
            menu,
            key,
            at,
            anchored: false,
            items,
            picked: None,
            focus,
            back,
            scroll: ScrollHandle::new(),
            glide: Glide::default(),
        };
        if by_key {
            open.picked = open.step(1);
        }
        self.menu_at.take();
        self.menu.open(open, cx);
        cx.notify();
    }

    pub fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_none() {
            return;
        }
        let back = self.menu.close(cx).and_then(|menu| menu.back.take());
        self.give_back(back, window, cx);
        cx.notify();
    }

    /// What the open menu offers may have changed. The same thing stays picked,
    /// wherever it is now.
    pub(super) fn renew_menu(&mut self, cx: &mut Context<Self>) {
        let Some(make) = self.menu.as_ref().map(|open| open.menu.make.clone()) else {
            return;
        };
        let items = make(self);
        let label = |item: &Item<Run>| match item {
            Item::Row(entry) => Some(entry.label.clone()),
            _ => None,
        };
        if let Some(open) = self.menu.as_mut() {
            let picked = open
                .picked
                .and_then(|ix| open.items.get(ix))
                .and_then(label);
            open.picked = picked.and_then(|old| {
                items
                    .iter()
                    .position(|item| label(item) == Some(old.clone()))
            });
            open.items = items;
            cx.notify();
        }
    }

    fn run_from_menu(&mut self, run: &Run, window: &mut Window, cx: &mut Context<Self>) {
        let stays = self.menu.as_ref().is_some_and(|open| open.menu.stays);
        if !stays {
            self.close_menu(window, cx);
        }
        run(self, window, cx);
        if let Some(make) = self.menu.as_ref().map(|open| open.menu.make.clone())
            && stays
        {
            let items = make(self);
            if let Some(open) = self.menu.as_mut() {
                open.picked = open.picked.filter(|ix| *ix < items.len());
                open.items = items;
            }
        }
        cx.notify();
    }

    fn menu_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.menu.as_mut() else {
            return;
        };
        match e.keystroke.key.as_str() {
            "down" => open.picked = open.step(1),
            "up" => open.picked = open.step(-1),
            "enter" | "space" if !e.is_held => {
                let picked = open.picked.and_then(|ix| open.items.get(ix));
                if let Some(Item::Row(entry)) = picked {
                    let run = entry.what.clone();
                    self.run_from_menu(&run, window, cx);
                }
            }
            key @ ("left" | "right") => {
                let choices = open.items.iter().find_map(|item| match item {
                    Item::Choices(all, chosen) => Some((all, *chosen)),
                    _ => None,
                });
                let next = choices.and_then(|(all, chosen)| {
                    let next = match key {
                        "left" => chosen.checked_sub(1)?,
                        _ => chosen + 1,
                    };
                    all.get(next).map(|(run, _)| run.clone())
                });
                if let Some(run) = next {
                    self.run_from_menu(&run, window, cx);
                }
            }
            "escape" => self.close_menu(window, cx),
            key if !e.keystroke.modifiers.modified() && key.chars().count() == 1 => {
                let typed = e.keystroke.key_char.as_deref().unwrap_or(key);
                open.picked = open.beginning(typed).or(open.picked);
            }
            _ => return,
        }
        if let Some(open) = self.menu.as_ref()
            && let Some(ix) = open.picked
        {
            // The first child is the ground.
            open.scroll.scroll_to_item(ix + 1);
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn pick_by_mouse(&mut self, ix: usize, on: bool, cx: &mut Context<Self>) {
        if let Some(open) = self.menu.as_mut() {
            if on {
                open.picked = Some(ix);
            } else if open.picked == Some(ix) {
                open.picked = None;
            }
            cx.notify();
        }
    }

    pub(super) fn menu(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let p = &self.palette;
        let (open, stage) = self.menu.draw(window, cx)?;
        let items: Vec<_> = (0..open.items.len())
            .map(|ix| self.menu_item(open, ix, cx))
            .collect();
        let height: f32 = open.items.iter().map(Item::height).sum();
        let height = px(height.min(open.menu.most_rows * ROW) + 2. * PADDING);
        let all = window.viewport_size();
        let panel = floating(p)
            .id("menu")
            .role(Role::Menu)
            .aria_label(open.menu.name.clone())
            .track_scroll(&open.scroll)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .w(px(open.menu.width).min(all.width - exact(16.)))
            .h(height.min(all.height - exact(16.)))
            .p(px(PADDING))
            .font_weight(FontWeight::MEDIUM)
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &CloseMenu, window, cx| this.close_menu(window, cx)))
            .on_key_down(cx.listener(Self::menu_key))
            .when(stage.live, |d| {
                d.on_mouse_down_out(cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    let on_button =
                        |open: &OpenMenu| open.at.contains(&e.position).then_some(e.position);
                    this.menu_shut = this.menu.as_ref().and_then(on_button);
                    this.close_menu(window, cx);
                }))
            })
            .child(open.glide.ground(rgb(p.picked_ground()), px(7.)))
            .children(items);
        let (anchor, corner) = if open.menu.right {
            (Anchor::TopRight, Anchor::BottomRight)
        } else {
            (Anchor::TopLeft, Anchor::BottomLeft)
        };
        let place = anchored()
            .attach(open.at, corner)
            .anchor(anchor)
            .offset(point(px(0.), px(6.)))
            .snap_to_window_with_margin(exact(8.))
            .child(trapped(
                "menu-keys",
                panel,
                &open.focus,
                stage,
                point(px(0.), px(-6.)),
            ));
        let follows = self.menu_follows(cx);
        Some(deferred(div().children(follows).child(place)).with_priority(1))
    }

    fn menu_item(&self, open: &OpenMenu, ix: usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        let p = &self.palette;
        let entry = match &open.items[ix] {
            Item::Heading(text) => {
                return div()
                    .flex_none()
                    .h(px(28.))
                    .px(px(9.))
                    .pt(px(6.))
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(rgb(p.float_small()))
                    .child(*text)
                    .into_any_element();
            }
            Item::Choices(all, chosen) => return self.menu_choices(ix, all, *chosen, cx),
            Item::Row(entry) => entry,
        };
        let on = open.picked == Some(ix);
        let pressed = rgb(mix(p.accent, p.floating_ground(), 0.28));
        let remark = if on {
            p.small_on(p.picked_ground())
        } else {
            p.float_small()
        };
        let role = match entry.mark {
            Mark::None => Role::MenuItem,
            Mark::Chosen(_) => Role::MenuItemRadio,
            Mark::Ticked(_) => Role::MenuItemCheckBox,
        };
        let run = entry.what.clone();
        div()
            .id(ix)
            .role(role)
            .aria_label(entry.label.clone())
            .relative()
            .h(px(ROW))
            .flex_none()
            .px(px(9.))
            .gap(px(10.))
            .rounded(px(7.))
            .whitespace_nowrap()
            .cursor_pointer()
            .flex()
            .items_center()
            // The keyboard stays with the menu, but this row is read out.
            .when(on, |d| d.aria_active_descendant().child(open.glide.row(ix)))
            .active(move |d| d.bg(pressed))
            .map(|d| match entry.mark {
                Mark::Ticked(on) => d
                    .aria_toggled(toggled(on))
                    .child(checkbox(if on { Ticked::All } else { Ticked::None }, p)),
                Mark::Chosen(on) => d.aria_toggled(toggled(on)),
                Mark::None => d,
            })
            .children(
                entry
                    .icon
                    .map(|name| beside_words(icon(name, p.on_page(0.74)))),
            )
            .child(div().min_w_0().truncate().child(entry.label.clone()))
            .when(entry.mark == Mark::Chosen(true), |d| {
                d.child(icon("check", p.accent).size(px(14.)).ml(px(-2.)))
            })
            .when(!entry.remark.is_empty(), |d| {
                d.child(
                    tabular(div())
                        .ml_auto()
                        .flex_none()
                        .text_size(px(12.))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(rgb(remark))
                        .child(entry.remark.clone()),
                )
            })
            .on_hover(cx.listener(move |this, on: &bool, _, cx| this.pick_by_mouse(ix, *on, cx)))
            .on_click(cx.listener(move |this, _, window, cx| this.run_from_menu(&run, window, cx)))
            .into_any_element()
    }

    /// The look of `controls::segmented`, but as wide as the menu.
    fn menu_choices(
        &self,
        ix: usize,
        all: &[(Run, &'static str)],
        chosen: usize,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let p = &self.palette;
        let option = |(n, (run, label)): (usize, &(Run, &'static str))| {
            let (on, run) = (n == chosen, run.clone());
            let hover = p.over(0.08);
            div()
                .id(n)
                .role(Role::MenuItemRadio)
                .aria_label(*label)
                .aria_toggled(toggled(on))
                .flex_1()
                .h(px(26.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.))
                .cursor_pointer()
                .map(|d| match on {
                    true => d.bg(p.over(0.16)),
                    false => d
                        .text_color(rgb(p.on_page(0.78)))
                        .hover(move |d| d.bg(hover)),
                })
                .child(*label)
                .on_click(
                    cx.listener(move |this, _, window, cx| this.run_from_menu(&run, window, cx)),
                )
        };
        div()
            .id(ix)
            .flex_none()
            .mb(px(4.))
            .p(px(3.))
            .gap(px(2.))
            .rounded(px(8.))
            .bg(p.over(0.08))
            .flex()
            .children(all.iter().enumerate().map(option))
            .into_any_element()
    }
}

fn toggled(on: bool) -> Toggled {
    if on { Toggled::True } else { Toggled::False }
}

/// The place of the press that closed a menu by its own button.
pub(super) type Shut = Option<Point<Pixels>>;
