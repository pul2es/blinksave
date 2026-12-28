//! What the keyboard and Ctrl with the wheel do.

use std::time::{Duration, Instant};

use blinksave_engine::settings::Tab;
use gpui::{
    Action, App, Context, DispatchPhase, Div, InteractiveElement as _, IntoElement, KeyBinding,
    ParentElement as _, PinchEvent, ScrollDelta, ScrollEvent, Stateful, Styled as _, Task, Window,
    actions, canvas, div, point, rgb,
};
use gpui_component::input;

use super::{
    Shell,
    parts::{arriving, floating, motion, tabular},
};
use crate::{
    platform::gesture_goes_on,
    zoom::{px, stepped},
};

actions!(
    blinksave,
    [
        ShowDownloads,
        ShowHistory,
        ShowSettings,
        NextTab,
        PreviousTab,
        OpenFolder,
        Paste,
        Undo,
        ZoomIn,
        ZoomOut,
        ZoomReset
    ]
);

pub(super) const CONTEXT: &str = "Shell";

/// All shortcuts with what they do, for the settings.
pub const SHORTCUTS: &[(&[&str], &str)] = &[
    (&["Ctrl", "V"], "Paste link"),
    (&["Ctrl", "1"], "Downloads"),
    (&["Ctrl", "O"], "Open downloads folder"),
    (&["Ctrl", "2"], "History"),
    (&["Space"], "Pause or resume"),
    (&["Ctrl", ","], "Settings"),
    (&["Delete"], "Remove"),
    (&["Ctrl", "Z"], "Undo"),
];

pub fn bind_keys(cx: &mut App) {
    super::menu::bind_keys(cx);
    fn key(keys: &'static str, action: impl Action) -> KeyBinding {
        KeyBinding::new(keys, action, Some(CONTEXT))
    }
    cx.bind_keys([
        key("ctrl-1", ShowDownloads),
        key("ctrl-2", ShowHistory),
        key("ctrl-3", ShowSettings),
        key("ctrl-,", ShowSettings),
        // The same key on a Russian keyboard.
        key("ctrl-б", ShowSettings),
        key("ctrl-tab", NextTab),
        key("ctrl-shift-tab", PreviousTab),
        key("ctrl-o", OpenFolder),
        // A field pastes for itself.
        key("ctrl-v", Paste),
        // In a field with text, Ctrl Z stays there.
        key("ctrl-z", Undo),
        // With Shift, Windows reports the upper character; the number pad has
        // its own plus.
        key("ctrl-=", ZoomIn),
        key("ctrl-+", ZoomIn),
        key("ctrl-shift-=", ZoomIn),
        key("ctrl--", ZoomOut),
        key("ctrl-0", ZoomReset),
    ]);
}

/// Says for a moment how large things are now.
pub(super) struct ZoomNote {
    since: Instant,
    _timer: Task<()>,
}

impl Shell {
    pub(super) fn keys(&self, root: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        root.on_action(cx.listener(|this, _: &ShowDownloads, window, cx| {
            this.show_tab(Tab::Downloads, false, window, cx);
        }))
        .on_action(cx.listener(|this, _: &ShowHistory, window, cx| {
            this.show_tab(Tab::History, false, window, cx);
        }))
        .on_action(cx.listener(|this, _: &ShowSettings, window, cx| {
            this.show_tab(Tab::Settings, false, window, cx);
        }))
        .on_action(cx.listener(|this, _: &NextTab, window, cx| this.step_tab(1, window, cx)))
        .on_action(cx.listener(|this, _: &PreviousTab, window, cx| this.step_tab(2, window, cx)))
        .on_action(cx.listener(|this, _: &OpenFolder, _, cx| {
            this.open_folder(this.settings.folder.clone(), cx);
        }))
        .on_action(cx.listener(|this, _: &Paste, window, cx| this.paste_asked(window, cx)))
        .on_action(cx.listener(|this, _: &Undo, window, cx| {
            this.undo(window, cx);
        }))
        // An empty field would keep Ctrl Z and do nothing with it.
        .capture_action(cx.listener(|this, _: &input::Undo, window, cx| {
            let field = match this.settings.tab {
                Tab::Downloads => &this.link,
                Tab::History => &this.search,
                Tab::Settings => return,
            };
            if field.read(cx).value().is_empty() && this.undo(window, cx) {
                cx.stop_propagation();
            }
        }))
        .on_action(cx.listener(|this, _: &ZoomIn, window, cx| {
            this.set_zoom(stepped(this.settings.zoom, 1), window, cx);
        }))
        .on_action(cx.listener(|this, _: &ZoomOut, window, cx| {
            this.set_zoom(stepped(this.settings.zoom, -1), window, cx);
        }))
        .on_action(cx.listener(|this, _: &ZoomReset, window, cx| this.set_zoom(100, window, cx)))
    }

    /// `percent` is one that `stepped` gives.
    pub fn set_zoom(&mut self, percent: u32, window: &mut Window, cx: &mut Context<Self>) {
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1200))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.zoom_note = None;
                cx.notify();
            });
        });
        // A row of steps shows one note.
        let since = self.zoom_note.as_ref().map(|note| note.since);
        self.zoom_note = Some(ZoomNote {
            since: since.unwrap_or_else(|| cx.background_executor().now()),
            _timer: timer,
        });
        if percent != self.settings.zoom {
            self.close_menu(window, cx);
            let grown = percent as f32 / self.settings.zoom as f32;
            for scroll in [&self.settings_page.scroll, self.history_page.scroll()] {
                let offset = scroll.offset();
                scroll.set_offset(point(offset.x, offset.y * grown));
            }
            self.change_settings(|settings| settings.zoom = percent, cx);
            self.fit(window);
            self.restyle(cx);
        }
        cx.notify();
    }

    pub(super) fn zoom_note(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let p = &self.palette;
        let note = self.zoom_note.as_ref()?;
        let card = floating(p)
            .h(px(36.))
            .px(px(14.))
            .gap(px(6.))
            .rounded(px(9.))
            .flex()
            .items_center()
            .child(div().text_color(rgb(p.float_small())).child("Interface"))
            .child(tabular(div()).child(format!("{}%", self.settings.zoom)));
        let t = motion(note.since, window, cx);
        Some(
            div()
                .absolute()
                // Above a message.
                .bottom(px(if self.toast.is_some() { 82. } else { 26. }))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(arriving(card, t, point(px(0.), px(8.)))),
        )
    }

    /// Takes Ctrl with the wheel before anything can scroll by it.
    pub(super) fn wheel(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                window.on_mouse_event(|e: &PinchEvent, phase, _, _| {
                    if phase == DispatchPhase::Capture {
                        gesture_goes_on(e.phase);
                    }
                });
                window.on_mouse_event(move |e: &ScrollEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && matches!(e.delta, ScrollDelta::Pixels(_))
                    {
                        gesture_goes_on(e.touch_phase);
                    }
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    if !e.modifiers.control {
                        // Its button may scroll out of sight.
                        let _ = this.update(cx, |this, cx| {
                            if !this.menu_has(e.position) {
                                this.close_menu(window, cx);
                            }
                        });
                        return;
                    }
                    cx.stop_propagation();
                    let _ = this.update(cx, |this, cx| this.turn_wheel(e, window, cx));
                });
            },
        )
        .absolute()
        .size_0()
    }

    fn turn_wheel(&mut self, e: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.question.is_some() {
            return;
        }
        // One notch is one step, however many lines it stands for. A touchpad
        // sends small parts of it.
        self.wheel_rest += match e.delta {
            ScrollDelta::Lines(lines) => lines.y.clamp(-1., 1.),
            ScrollDelta::Pixels(way) => way.y.as_f32() / 50.,
        };
        let steps = self.wheel_rest.trunc();
        self.wheel_rest -= steps;
        if steps != 0. {
            self.set_zoom(stepped(self.settings.zoom, steps as i32), window, cx);
        }
    }
}
