//! The choices of a row that is ready: video or sound, quality, format and
//! subtitles.

use std::sync::LazyLock;

use blinksave_engine::{
    api::Command,
    queue::{Job, JobId, State},
    settings::Settings,
    ytdlp::{Choice, Container, Kind, SubChoice},
};
use gpui::{
    AnyElement, Context, ElementId, FontWeight, IntoElement as _, StatefulInteractiveElement as _,
    Styled as _, Window, prelude::FluentBuilder as _,
};

use super::{
    Shell,
    controls::{Size, list_button, segmented},
    line::{format, height, heights, other_ending, what},
    menu::{Entry, Item, Menu},
    parts::text_width,
    words::{DOT, container, language, quality, size, subtitles},
};
use crate::{platform, scale::ui_scale, zoom::Layout};

const VIDEO: [(Container, &str); 3] = [
    (Container::Mp4, "Plays everywhere"),
    (Container::Mkv, "Keeps everything"),
    (Container::Webm, "Smaller"),
];
const AUDIO: [(Container, &str); 5] = [
    (Container::M4a, "Plays everywhere"),
    (Container::Mp3, "For older players"),
    (Container::Wav, "For editing, large"),
    (Container::Opus, "Smaller"),
    (Container::Original, "No change"),
];
const KINDS: [Kind; 2] = [Kind::Video, Kind::Audio];

/// What is offered when nobody knows the sizes, as with a playlist.
const HEIGHTS: [u32; 6] = [2160, 1440, 1080, 720, 480, 360];
/// The same for its subtitles.
const LANGUAGES: [&str; 14] = [
    "en", "es", "pt", "fr", "de", "it", "ru", "uk", "tr", "uz", "ar", "hi", "ja", "ko",
];

/// One change of the choices.
#[derive(Clone)]
pub(super) enum Pick {
    Kind(Kind),
    /// None: the best.
    Height(Option<u32>),
    Container(Container),
    Subtitle(SubChoice),
    NoSubtitles,
}

impl Pick {
    fn apply(self, choice: &mut Choice, settings: &Settings) {
        match self {
            Pick::Kind(kind) if kind == choice.kind => {}
            Pick::Kind(kind) => {
                choice.kind = kind;
                choice.container = match kind {
                    Kind::Video => settings.video_container,
                    Kind::Audio => settings.audio_container,
                };
            }
            Pick::Height(height) => choice.height = height,
            Pick::Container(container) => choice.container = container,
            Pick::NoSubtitles => choice.subs.clear(),
            Pick::Subtitle(sub) => match choice.subs.iter().position(|other| *other == sub) {
                Some(ix) => drop(choice.subs.remove(ix)),
                None => choice.subs.push(sub),
            },
        }
    }
}

/// Which of the choices have a button beside `Download`.
#[derive(Clone, Copy, PartialEq)]
enum Room {
    All,
    /// All but the subtitles, which are in the menu of the other one then.
    One,
    /// None. The menu of the row has them.
    Nothing,
}

/// The id of a button in a row, which is also the key of its menu.
pub fn in_row(name: &'static str, id: JobId) -> ElementId {
    ElementId::NamedInteger(name.into(), id.0)
}

impl Shell {
    /// What fits into the line of the buttons of a small window.
    fn room(&self, job: &Job, window: &Window) -> Room {
        if !self.tiny() {
            return Room::All;
        }
        let wide = |text: String, weight| {
            let width = text_width(&text.into(), 13., weight, window);
            width.as_f32() / ui_scale()
        };
        // The numbers are what stands around the words.
        let chip = |text| wide(text, FontWeight::MEDIUM) + 38. + 6.;
        let count = self.is_playlist(job.id).then(|| self.picked(job.id).len());
        let count =
            count.map(|count| 6.5 + wide(count.to_string(), FontWeight::MEDIUM) * 14. / 13.);
        let main = wide("Download".into(), FontWeight::MEDIUM) * 14. / 13. + 26.;
        let left = self.column_width() - main - count.unwrap_or(0.);
        let left = left - chip(self.whole_label(job));
        if left < 0. {
            return Room::Nothing;
        }
        let subs = has_subs(job).then(|| chip(subtitles(&job.choice.subs)));
        match subs {
            Some(subs) if left < subs => Room::One,
            _ => Room::All,
        }
    }

    /// On the button that stands for all but the subtitles. The format is no
    /// choice while videos are prepared for editing.
    fn whole_label(&self, job: &Job) -> String {
        match job.choice.kind {
            Kind::Video if self.editing() => quality(height(job)),
            _ => what(job, self.editing()),
        }
    }

    /// What no button says, for the words of the row.
    pub(super) fn hidden_choices(&self, job: &Job, window: &Window) -> Option<String> {
        if job.is_post() {
            return None;
        }
        let room = self.room(job, window);
        if job.state != State::Ready || room == Room::All {
            return None;
        }
        let what = (room == Room::Nothing).then(|| what(job, self.editing()));
        let some = has_subs(job) && !job.choice.subs.is_empty();
        let subs = some.then(|| subtitles(&job.choice.subs));
        let parts: Vec<_> = [what, subs].into_iter().flatten().collect();
        (!parts.is_empty()).then(|| parts.join(DOT))
    }

    pub(super) fn picks(
        &self,
        job: &Job,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        // A post comes as it is. Only which of its files is the question.
        if job.is_post() {
            let many = self.is_playlist(job.id);
            return Vec::from_iter(many.then(|| self.all_files_in_row(job.id, cx)));
        }
        let (id, choice, room) = (job.id, &job.choice, self.room(job, window));
        if room == Room::Nothing {
            return Vec::new();
        }
        let video = choice.kind == Kind::Video;
        let height = height(job);
        let mut picks = Vec::new();
        if self.layout() == Layout::Wide {
            let shell = cx.weak_entity();
            let kinds = segmented(
                in_row("kind", id),
                &["Video", "Audio"],
                usize::from(!video),
                Size::Row,
                &self.palette,
                move |ix, _, cx| {
                    let _ = shell.update(cx, |this, cx| this.pick(id, Pick::Kind(KINDS[ix]), cx));
                },
            );
            picks.push(kinds.aria_label("Kind").into_any_element());
            if video {
                picks.push(self.chip("quality", "Quality", id, quality(height), quality_menu, cx));
            }
            if !(video && self.editing()) {
                let format = format(job, self.editing());
                picks.push(self.chip("format", "Format", id, format, format_menu, cx));
            }
        } else {
            let spoken = match video && self.editing() {
                true => "Quality",
                false => "Quality and format",
            };
            picks.push(self.chip(
                "all",
                spoken,
                id,
                self.whole_label(job),
                if room == Room::All {
                    whole_menu
                } else {
                    fullest_menu
                },
                cx,
            ));
        }
        if room == Room::All && has_subs(job) {
            let subs = subtitles(&choice.subs);
            picks.push(self.chip("subtitles", "Subtitles", id, subs, subtitle_menu, cx));
        }
        picks
    }

    fn chip(
        &self,
        name: &'static str,
        spoken: &'static str,
        id: JobId,
        label: String,
        menu: fn(JobId) -> Menu,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = in_row(name, id);
        let open = self.menu_open(&key);
        let button = list_button(key.clone(), spoken, label, Size::Row, open, &self.palette);
        // A long name of a language gives way to the button beside it.
        self.opens_menu(button, key, move || menu(id).named(spoken), cx)
            .when(name == "subtitles", |d| d.flex_shrink(1.).min_w_0())
            .into_any_element()
    }

    pub(super) fn pick(&mut self, id: JobId, pick: Pick, cx: &mut Context<Self>) {
        let Some(job) = self.jobs.get_mut(&id) else {
            return;
        };
        // The engine says the same in a moment.
        pick.apply(&mut job.choice, &self.settings);
        let choice = job.choice.clone();
        self.send(Command::Choose(id, choice));
        cx.notify();
    }
}

/// `items` also gets whether files are prepared for editing.
fn menu_of(
    name: &'static str,
    id: JobId,
    width: f32,
    items: fn(&Job, bool) -> Vec<Item<Pick>>,
) -> Menu {
    Menu::new(
        name,
        width,
        move |shell| {
            let job = shell.jobs.get(&id);
            job.map(|job| items(job, shell.editing()))
                .unwrap_or_default()
        },
        move |shell, pick, _, cx| shell.pick(id, pick, cx),
    )
}

fn quality_menu(id: JobId) -> Menu {
    menu_of("Quality", id, 236., qualities).most_rows(8.5)
}

fn format_menu(id: JobId) -> Menu {
    menu_of("Format", id, 236., formats)
}

fn subtitle_menu(id: JobId) -> Menu {
    menu_of("Subtitles", id, 236., |job, _| languages(job))
        .stays()
        .most_rows(8.5)
}

/// Everything but the subtitles.
fn whole_menu(id: JobId) -> Menu {
    menu_of("Quality and format", id, 248., whole).stays()
}

/// And with them.
fn fullest_menu(id: JobId) -> Menu {
    let items = |job: &Job, editing| {
        let mut items = whole(job, editing);
        if has_subs(job) {
            items.push(Item::Heading("Subtitles"));
            items.extend(languages(job));
        }
        items
    };
    menu_of("Quality, format and subtitles", id, 248., items).stays()
}

pub(super) fn whole(job: &Job, editing: bool) -> Vec<Item<Pick>> {
    let chosen = usize::from(job.choice.kind == Kind::Audio);
    let kinds = vec![
        (Pick::Kind(Kind::Video), "Video"),
        (Pick::Kind(Kind::Audio), "Audio"),
    ];
    let mut items = vec![Item::Choices(kinds, chosen)];
    if job.choice.kind == Kind::Video {
        items.push(Item::Heading("Quality"));
        items.extend(qualities(job, editing));
        if editing {
            return items;
        }
        items.push(Item::Heading("Format"));
    }
    items.extend(formats(job, editing));
    items
}

fn qualities(job: &Job, editing: bool) -> Vec<Item<Pick>> {
    let known = Some(heights(job, editing)).filter(|heights| !heights.is_empty());
    let guessed = known.is_none();
    let heights = known.unwrap_or_else(|| HEIGHTS.map(|height| (height, None)).into());
    let now = height(job);
    let entry = |(ix, (height, bytes)): (usize, (u32, Option<u64>))| {
        let best = ix == 0;
        let label = match best {
            true if guessed => "Best".into(),
            true => format!("Best ({height}p)"),
            false => format!("{height}p"),
        };
        let chosen = match job.choice.height {
            None => best,
            Some(_) if best && guessed => false,
            Some(_) => now == Some(height),
        };
        let about = [
            other_ending(job, Some(height), editing),
            bytes.map(|bytes| format!("about {}", size(bytes))),
        ];
        let about: Vec<_> = about.into_iter().flatten().collect();
        Entry::new(Pick::Height((!best).then_some(height)), label)
            .chosen(chosen)
            .remark(about.join(", "))
            .item()
    };
    heights.into_iter().enumerate().map(entry).collect()
}

fn formats(job: &Job, editing: bool) -> Vec<Item<Pick>> {
    let all: &[_] = match job.choice.kind {
        Kind::Video => &VIDEO,
        Kind::Audio => &AUDIO,
    };
    let height = height(job);
    let entry = |(format, about): &(Container, &'static str)| {
        let on = job.choice.container == *format;
        let other = other_ending(job, height, editing).filter(|_| on);
        let other = other.map(|other| format!("{} only as {other}", quality(height)));
        // What the programs for editing do not open is changed.
        let other = other.or(match format {
            Container::Opus if editing => Some("Becomes WAV".into()),
            Container::Original if editing => Some("WAV if needed".into()),
            _ => None,
        });
        Entry::new(Pick::Container(*format), container(*format))
            .chosen(on)
            .remark(other.unwrap_or_else(|| (*about).into()))
            .item()
    };
    all.iter().map(entry).collect()
}

pub(super) fn has_subs(job: &Job) -> bool {
    job.choice.kind == Kind::Video && !offered_subs(job).is_empty()
}

fn offered_subs(job: &Job) -> Vec<SubChoice> {
    let Some(media) = &job.media else {
        return Vec::new();
    };
    if !media.entries.is_empty() {
        let sub = |lang: &str| SubChoice {
            lang: lang.into(),
            auto: false,
        };
        return LANGUAGES.map(sub).into();
    }
    media.subs.clone()
}

pub(super) fn languages(job: &Job) -> Vec<Item<Pick>> {
    /// It does not change while the program runs.
    static OWN: LazyLock<Option<String>> = LazyLock::new(platform::language);
    // The user's own and English, and then as in a dictionary.
    let place = |lang: &str| match lang.split(['-', '_']).next() {
        main if main == OWN.as_deref() => 0,
        Some("en") => 1,
        _ => 2,
    };
    let mut subs: Vec<_> = offered_subs(job)
        .into_iter()
        .map(|sub| (place(&sub.lang), language(&sub.lang), sub))
        .collect();
    subs.sort_by(|(a, name, _), (b, other, _)| (a, name).cmp(&(b, other)));
    let entry = |(_, name, sub): (_, String, SubChoice)| {
        let ticked = job.choice.subs.contains(&sub);
        Entry::new(Pick::Subtitle(sub), name).ticked(ticked).item()
    };
    // Those made by people come first.
    let (auto, made): (Vec<_>, Vec<_>) = subs.into_iter().partition(|(.., sub)| sub.auto);
    let none = Entry::new(Pick::NoSubtitles, "No subtitles").ticked(job.choice.subs.is_empty());
    let mut items = vec![none.item()];
    items.extend(made.into_iter().map(entry));
    if !auto.is_empty() {
        items.push(Item::Heading("Automatic"));
        items.extend(auto.into_iter().map(entry));
    }
    items
}
