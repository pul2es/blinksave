//! What the scenes hold.

use std::{
    fs,
    path::PathBuf,
    sync::OnceLock,
    time::{Duration, SystemTime},
};

use blinksave_engine::{
    api::{FirefoxStatus, Note, Profile, Update},
    app_update::{AppUpdate, AppUpdateState},
    history::HistoryEntry,
    paths::Paths,
    queue::{Job, JobId, Refused, SavedFile, State, Step, Unprepared},
    settings::Settings,
    tools::{Busy, Tool, ToolStatus},
    ytdlp::{Choice, Container, Entry, Kind, Media, PostFile, Problem, SignIn, SubChoice},
};

use super::{World, files};

/// All names for `BLINKSAVE_SCENE`, with what they show.
pub const SCENES: &[(&str, &str)] = &[
    ("downloads", "the usual mixture, as in the mockup"),
    ("states", "each state once, all standing still"),
    ("reading", "links that are being looked up"),
    ("ready", "links that wait for a choice"),
    ("busy", "downloads that move, and some in line"),
    ("finishing", "each last step, and saved rows"),
    ("saved", "nothing but saved rows"),
    ("failed", "each problem"),
    ("playlist", "one to choose from and one that runs"),
    ("playlist-failed", "one of which some videos failed"),
    ("playlist-500", "one with 500 videos"),
    ("post", "a post with pictures to choose from"),
    ("post-busy", "posts that are fetched one by one"),
    ("post-saved", "posts that are saved, one not wholly"),
    ("prepare", "each state of preparing for editing"),
    ("prepare-moves", "some that are prepared, also a recording"),
    (
        "prepare-playlist",
        "playlists that are prepared for editing",
    ),
    ("wav", "sound for editing, also of recordings"),
    ("titles", "long and foreign titles"),
    ("first", "the tools arrive for the first time"),
    ("tools-failed", "the tools could not be fetched"),
    ("empty", "nothing at all, also no history"),
    ("history", "some days, with missing files"),
    ("history-500", "500 entries"),
    ("firefox-many", "several profiles"),
    ("firefox-missing", "Firefox is not installed"),
    ("firefox-used", "the note that the sign-in was used"),
];

const MB: u64 = 1_000_000;
const WARM: &str = "First warm week in the valley";

/// Title, picture, seconds, and MB at 1080p. All are open movies.
const FILMS: [(&str, usize, u64, u64); 12] = [
    ("Big Buck Bunny", 0, 596, 372),
    ("Sintel", 1, 888, 540),
    ("Tears of Steel", 2, 734, 468),
    ("Cosmos Laundromat: First Cycle", 3, 730, 455),
    ("Spring", 4, 464, 298),
    ("Caminandes: Llamigos", 3, 150, 96),
    ("Elephants Dream", 5, 654, 366),
    ("Agent 327: Operation Barbershop", 2, 232, 148),
    ("Glass Half", 4, 193, 118),
    ("Coffee Run", 3, 184, 112),
    ("Sprite Fright", 0, 630, 402),
    ("Charge", 5, 263, 170),
];

static PICTURES: OnceLock<Vec<PathBuf>> = OnceLock::new();

fn picture(ix: usize) -> Option<PathBuf> {
    let all = PICTURES.get()?;
    all.get(ix % all.len().max(1)).cloned()
}

pub fn set_up(world: &mut World, scene: &str, pictures: &[PathBuf]) {
    let _ = PICTURES.set(pictures.to_vec());
    match scene {
        "empty" => return,
        "first" => {
            world.tools = tools_arriving(43);
            film(world, 0, State::Waiting, 0);
        }
        "tools-failed" => {
            world.tools = tools_arriving(0);
            for tool in &mut world.tools {
                tool.busy = None;
                tool.problem = Some("Couldn't get the tools: no connection".into());
            }
            film(world, 0, State::Waiting, 0);
        }
        "states" => states(world),
        "reading" => {
            for ix in 0..2 {
                let id = film(world, ix, State::Reading, 0);
                change(world, id, |job| {
                    (job.media, job.thumb, job.total) = (None, None, None);
                });
            }
        }
        "ready" => {
            film(world, 0, State::Ready, 0);
            let audio = film(world, 1, State::Ready, 0);
            change(world, audio, |job| {
                job.choice.kind = Kind::Audio;
                job.choice.container = Container::M4a;
            });
            let part = film(world, 2, State::Ready, 0);
            change(world, part, |job| {
                if let Some(media) = &mut job.media {
                    media.in_playlist = true;
                }
                job.choice.subs = vec![subtitle("en", false)];
            });
        }
        "busy" => {
            for (ix, done) in [40, 227, 380].into_iter().enumerate() {
                let id = film(world, ix, State::Running, done);
                release(world, id);
            }
            for ix in 3..6 {
                let id = film(world, ix, State::Waiting, 0);
                release(world, id);
            }
        }
        "finishing" => {
            let steps = [Step::Joining, Step::Converting, Step::Subtitles];
            for (ix, step) in steps.into_iter().enumerate() {
                film(world, ix, State::Finishing(step), FILMS[ix].3);
            }
            saved(world, 4, false);
            saved(world, 10, true);
        }
        "saved" => {
            for ix in 0..FILMS.len() {
                saved(world, ix, ix == 2);
            }
        }
        "failed" => failed(world),
        "playlist" => {
            playlist(world, "Open movie shorts", 12, |_| State::Ready);
            running_playlist(world);
        }
        "playlist-failed" => {
            playlist(world, "Open movies", 12, |ix| match ix {
                2 => State::Failed(Problem::Private),
                7 => State::Failed(Problem::Network),
                _ => State::Saved(file(FILMS[ix].0, FILMS[ix].3)),
            });
        }
        "playlist-500" => {
            playlist(world, "Every open movie there is", 500, |_| State::Ready);
        }
        "post" => {
            let id = post(world, WARM, 0, false, &vec![State::Ready; 7]);
            // The sixth is the clip.
            let clip = world
                .rows
                .iter_mut()
                .filter(|row| row.job.group == Some(id));
            if let Some(media) = clip.skip(5).find_map(|row| row.job.media.as_mut()) {
                media.seconds = Some(14);
                media.file = Some(PostFile::default());
            }
        }
        "post-busy" => {
            let mut states = vec![State::Waiting; 8];
            states[..3].fill(State::Saved(file(WARM, 1)));
            states[3] = State::Running;
            post(world, "Above the clouds before sunrise", 6, false, &states);
            post(
                world,
                "A walk nobody else took",
                7,
                false,
                &vec![State::Waiting; 4],
            );
            post(world, WARM, 0, true, &vec![State::Saved(file(WARM, 1)); 5]);
        }
        "post-saved" => {
            let saved = State::Saved(file(WARM, 1));
            post(world, WARM, 0, true, &vec![saved.clone(); 5]);
            let mut states = vec![saved; 4];
            states[1] = State::Failed(Problem::Network);
            post(world, "A walk nobody else took", 5, false, &states);
            self::saved(world, 4, false);
        }
        "prepare" => prepare(world),
        "prepare-moves" => {
            for (ix, state, done) in [
                (1, State::Running, 525),
                (2, State::Finishing(Step::Preparing), FILMS[2].3),
                (5, State::Live, 84),
            ] {
                let id = film(world, ix, state, done);
                change(world, id, |job| {
                    if let Some(media) = job.media.as_mut().filter(|_| ix == 5) {
                        (media.live, media.seconds) = (true, None);
                        job.total = None;
                    }
                });
                release(world, id);
            }
        }
        "prepare-playlist" => prepare_playlists(world),
        "wav" => wav(world),
        "titles" => titles(world),
        "firefox-many" => world.firefox = firefox(3),
        "firefox-missing" => world.firefox = FirefoxStatus::Missing,
        "firefox-used" => {
            let id = film(world, 1, State::Running, 227);
            change(world, id, |job| {
                job.sign_in = SignIn::Firefox { profile: None };
            });
            world.tell(Update::Note(Note::UsedFirefox(id)));
        }
        "history" | "history-500" => {
            film(world, 1, State::Running, 227);
        }
        _ => {
            film(world, 0, State::Ready, 0);
            film(world, 1, State::Running, 227);
            film(world, 2, State::Paused, 150);
            film(world, 3, State::Failed(Problem::Network), 0);
            saved(world, 4, false);
            running_playlist(world);
        }
    }
    world.tools_held = scene == "first" || scene == "tools-failed";
    history(world, if scene == "history-500" { 500 } else { 8 });
    if scene.starts_with("post-") {
        let headers = world.rows.iter().filter(|row| row.job.group.is_none());
        let headers: Vec<_> = headers.map(|row| row.job.id).collect();
        for id in headers {
            remember_post(world, id);
        }
    }
    if scene == "saved"
        && let Some(State::Saved(file)) = world.rows.get(4).map(|row| &row.job.state)
    {
        let _ = fs::remove_file(&file.path);
    }
}

// ---- Rows ----

/// It stands still until a command touches it.
fn film(world: &mut World, ix: usize, state: State, done: u64) -> JobId {
    let id = world.new_id();
    let job = film_job(world, id, ix, state, done);
    world.put(job, true);
    id
}

fn film_job(world: &World, id: JobId, ix: usize, state: State, done: u64) -> Job {
    let (title, look, _, size) = FILMS[ix % FILMS.len()];
    let url = format!("https://example.com/watch/{}", id.0);
    let folder = world.settings.folder.clone();
    let choice = Choice {
        height: Some(1080),
        ..usual_choice(&world.settings)
    };
    let mut job = Job::new(id, url.clone(), choice, folder);
    job.media = Some(media(ix, title, url));
    job.thumb = picture(look);
    job.total = Some(size * MB);
    job.done = done * MB;
    job.speed = (state == State::Running).then_some(8.4e6);
    job.state = state;
    job
}

fn media(ix: usize, title: &str, page: String) -> Media {
    let (_, _, seconds, size) = FILMS[ix % FILMS.len()];
    let size = |share: f64| Some((size as f64 * share) as u64 * MB);
    Media {
        id: format!("film-{ix}"),
        title: title.into(),
        site: "youtube.com".into(),
        page,
        seconds: Some(seconds),
        heights: vec![
            (2160, size(4.1)),
            (1440, size(2.2)),
            (1080, size(1.)),
            (720, size(0.55)),
            (480, size(0.3)),
            (360, size(0.18)),
        ],
        other_endings: vec![(2160, "mkv".into()), (1440, "mkv".into())],
        sizes_for_editing: vec![(2160, size(3.6))],
        subs: vec![
            subtitle("en", false),
            subtitle("de", false),
            subtitle("es", false),
            subtitle("fr", false),
            subtitle("uz", true),
            subtitle("tr", true),
        ],
        ..Media::default()
    }
}

fn subtitle(lang: &str, auto: bool) -> SubChoice {
    SubChoice {
        lang: lang.into(),
        auto,
    }
}

/// What a pasted link turns out to be.
pub fn read_link(url: &str, ix: usize) -> (Media, Option<PathBuf>) {
    let (title, look, ..) = FILMS[ix % FILMS.len()];
    let mut media = media(ix, title, url.into());
    media.in_playlist = url.contains("list=");
    (media, picture(look))
}

pub fn usual_choice(settings: &Settings) -> Choice {
    Choice {
        kind: settings.kind,
        height: settings.quality,
        container: match settings.kind {
            Kind::Video => settings.video_container,
            Kind::Audio => settings.audio_container,
        },
        subs: Vec::new(),
    }
}

fn change(world: &mut World, id: JobId, change: impl FnOnce(&mut Job)) {
    if let Some(row) = world.rows.iter_mut().find(|row| row.job.id == id) {
        change(&mut row.job);
    }
}

fn release(world: &mut World, id: JobId) {
    for row in &mut world.rows {
        if row.job.id == id || row.job.group == Some(id) {
            row.held = false;
        }
    }
}

fn file(title: &str, mb: u64) -> SavedFile {
    SavedFile {
        path: made_file(title, Container::Mp4),
        bytes: mb * MB,
        without_subs: false,
        height: None,
        unprepared: None,
    }
}

/// Where the made files are.
pub fn made_folder() -> PathBuf {
    Paths::from_env().local.join("saved files")
}

/// An empty file, so that a saved row finds what it saved.
pub fn made_file(title: &str, container: Container) -> PathBuf {
    let end = match container {
        Container::Mkv => "mkv",
        Container::Webm => "webm",
        Container::M4a => "m4a",
        Container::Mp3 => "mp3",
        Container::Opus => "opus",
        Container::Wav => "wav",
        _ => "mp4",
    };
    let name = title.replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|'], "");
    let folder = made_folder();
    let path = folder.join(format!("{name}.{end}"));
    // Without it the row says that the file is gone, which is no matter.
    let _ = fs::create_dir_all(folder);
    let _ = fs::File::create(&path);
    path
}

fn saved(world: &mut World, ix: usize, without_subs: bool) {
    let (title, _, _, size) = FILMS[ix];
    let file = SavedFile {
        without_subs,
        ..file(title, size)
    };
    film(world, ix, State::Saved(file), size);
}

fn states(world: &mut World) {
    let signed_in = film(world, 1, State::Running, 227);
    change(world, signed_in, |job| {
        job.sign_in = SignIn::Firefox { profile: None };
    });
    for (ix, state, done) in [(0, State::Running, 80), (2, State::Starting, 0)] {
        let again = film(world, ix, state, done);
        change(world, again, |job| {
            job.refused = Some(Refused {
                bytes: 90 * MB,
                millis: None,
            });
        });
    }
    film(world, 0, State::Waiting, 0);
    film(world, 2, State::Starting, 0);
    // It counts down by itself.
    let again_at = SystemTime::now() + Duration::from_secs(10);
    let offline = film(world, 4, State::Offline { again_at }, 180);
    release(world, offline);
    let live = film(world, 5, State::Live, 84);
    change(world, live, |job| {
        (job.total, job.speed, job.thumb) = (None, Some(0.6e6), picture(7));
        if let Some(media) = &mut job.media {
            media.title = "Open Movie Night".into();
            (media.live, media.seconds) = (true, None);
        }
    });
    film(world, 3, State::Finishing(Step::Joining), 455);
    let unknown = film(world, 6, State::Running, 84);
    change(world, unknown, |job| {
        job.total = None;
        if let Some(media) = &mut job.media {
            media.seconds = None;
        }
    });
    saved(world, 10, true);
    film(world, 9, State::Pausing, 60);
}

fn failed(world: &mut World) {
    let problems = [
        Problem::NeedsSignIn,
        Problem::Restricted,
        Problem::CookiesStale,
        Problem::FirefoxMissing,
        Problem::FirefoxBlocked,
        Problem::AgeCheck,
        Problem::Private,
        Problem::Gone,
        Problem::Region,
        Problem::Unsupported,
        Problem::NoVideo,
        Problem::Drm,
        Problem::RateLimited,
        Problem::Network,
        Problem::DiskFull,
        Problem::NoAccess,
        Problem::SiteChanged,
        Problem::Stuck,
        Problem::Other("Unable to extract the player response of this page".into()),
    ];
    for (ix, problem) in problems.into_iter().enumerate() {
        film(world, ix, State::Failed(problem), 0);
    }
}

fn titles(world: &mut World) {
    let titles = [
        "A very long title that goes on and on, with every guest, the place, the year and the \
         number of the episode, so that it never fits into one row of the window",
        "أفلام مفتوحة المصدر: كيف صُنع الفيلم القصير من البداية إلى النهاية",
        "オープンムービーの作り方 第三回 キャラクターの動きと光",
        "🎬 Making of 🐰 the big meadow 🌿 (4K, 60 fps) 🎧",
        "Averyveryverylongwordwithoutanyspaceinitthatcannotbebrokenanywhereatallinthewholeroworwindow",
        "Как снимали открытое кино",
        "How we say سلام and שלום (2 words) in one film",
        "أفضل 10 أفلام في 2024 (الجزء 3): Big Buck Bunny!",
        "איך צילמנו את הסרט הפתוח הראשון ב-2008, פרק 2",
        "פרק 12 🎬 כל מה שרציתם לדעת על Blender, על אנימציה, על תאורה ועל עריכה, מההתחלה ועד הסוף, עם כל האורחים וכל השאלות",
    ];
    for (ix, title) in titles.into_iter().enumerate() {
        let state = match ix {
            0 => State::Running,
            1 => State::Ready,
            2 => State::Paused,
            3 => State::Failed(Problem::Other(titles[0].into())),
            _ => State::Saved(file("Video", 120)),
        };
        let id = film(world, ix, state, 80);
        change(world, id, |job| {
            if let Some(media) = &mut job.media {
                media.title = title.into();
            }
        });
    }
}

// ---- Preparing for editing ----

/// A row that is prepared, `share` of it.
fn preparing(world: &mut World, ix: usize, share: Option<f64>) -> JobId {
    let state = State::Finishing(Step::Preparing);
    let id = film(world, ix, state, FILMS[ix].3);
    change(world, id, |job| prepared(job, share));
    id
}

fn prepared(job: &mut Job, share: Option<f64>) {
    job.prepared = share;
    job.left = share.map(|share| Duration::from_secs_f64(210. * (1. - share)));
}

fn unprepared(title: &str, container: Container, mb: u64, why: Unprepared) -> State {
    State::Saved(SavedFile {
        path: made_file(title, container),
        unprepared: Some(why),
        ..file(title, mb)
    })
}

fn no_room() -> Unprepared {
    Unprepared::Failed("the disk is full".into())
}

fn prepare(world: &mut World) {
    film(world, 1, State::Running, 227);
    preparing(world, 3, None);
    preparing(world, 2, Some(0.43));
    film(world, 0, State::Paused, FILMS[0].3);
    saved(world, 4, false);
    let skipped = unprepared("Sprite Fright", Container::Webm, 1900, Unprepared::Skipped);
    let skipped = film(world, 10, skipped, FILMS[10].3);
    change(world, skipped, |job| job.choice.height = Some(2160));
    let failed = unprepared("Coffee Run", Container::Mkv, FILMS[9].3, no_room());
    film(world, 9, failed, FILMS[9].3);
    let mut both = unprepared("Glass Half", Container::Mkv, FILMS[8].3, no_room());
    if let State::Saved(file) = &mut both {
        file.without_subs = true;
    }
    film(world, 8, both, FILMS[8].3);
    let sound = film(world, 11, State::Paused, FILMS[11].3);
    change(world, sound, |job| {
        job.choice.kind = Kind::Audio;
        job.choice.container = Container::Mp3;
    });
}

fn prepare_playlists(world: &mut World) {
    let done = |ix: usize| State::Saved(file(FILMS[ix].0, FILMS[ix].3));
    let not = |ix: usize, why| unprepared(FILMS[ix].0, Container::Mkv, FILMS[ix].3, why);
    let last = playlist(world, "Open movies", 6, |ix| match ix {
        1 => not(ix, Unprepared::Skipped),
        2 => not(ix, no_room()),
        5 => State::Finishing(Step::Preparing),
        _ => done(ix),
    });
    let first = playlist(world, "Open movie shorts", 6, |ix| match ix {
        0 => done(ix),
        1 => State::Finishing(Step::Preparing),
        2 => State::Running,
        _ => State::Waiting,
    });
    playlist(world, "Films with animals", 4, |ix| match ix {
        2 => not(ix, no_room()),
        _ => done(ix),
    });
    playlist(world, "Films without words", 3, |ix| {
        not(ix, Unprepared::Skipped)
    });
    for row in &mut world.rows {
        let job = &mut row.job;
        if job.group != Some(last) && job.group != Some(first) {
            continue;
        }
        match job.state {
            State::Finishing(_) => {
                job.done = job.total.unwrap_or(0);
                prepared(job, Some(0.43));
            }
            State::Running => job.done = job.total.unwrap_or(0) / 3,
            _ => {}
        }
    }
}

fn wav(world: &mut World) {
    let sound = |world: &mut World, id, container, live| {
        change(world, id, |job| {
            job.choice.kind = Kind::Audio;
            job.choice.container = container;
            if let Some(media) = job.media.as_mut().filter(|_| live) {
                media.title = "Open Movie Night".into();
                (media.live, media.seconds) = (true, None);
            }
        });
    };
    for (ix, container) in [Container::Wav, Container::Opus].into_iter().enumerate() {
        let id = film(world, ix, State::Ready, 0);
        sound(world, id, container, false);
    }
    let own = film(world, 2, State::Finishing(Step::Converting), 11);
    sound(world, own, Container::Wav, false);
    let live = film(world, 3, State::Finishing(Step::Converting), 84);
    sound(world, live, Container::Wav, true);
    let live = preparing(world, 5, Some(0.43));
    change(world, live, |job| {
        if let Some(media) = &mut job.media {
            media.title = "Open Movie Night, the second part".into();
            (media.live, media.seconds) = (true, None);
        }
    });
    let left = unprepared("Open Movie Night", Container::Mkv, 212, no_room());
    let left = film(world, 6, left, 212);
    sound(world, left, Container::Wav, true);
}

// ---- Playlists ----

/// The videos for the header `of`.
pub fn videos(world: &mut World, of: &Job, count: usize) -> Vec<Job> {
    let video = |ix| {
        let id = world.new_id();
        let mut job = film_job(world, id, ix, State::Ready, 0);
        // Others for each round, if there are more.
        job.thumb = picture(FILMS[ix % FILMS.len()].1 + ix / FILMS.len() * 6);
        job.group = Some(of.id);
        job.choice = of.choice.clone();
        job
    };
    (0..count).map(video).collect()
}

pub fn entry_of(video: &Job) -> Entry {
    let media = video.media.clone().unwrap_or_default();
    Entry {
        page: video.url.clone(),
        item: None,
        title: media.title,
        seconds: media.seconds,
        thumbnail: None,
        file: media.file,
    }
}

// ---- Posts with pictures ----

/// `states` has one for each file. `clip`: the last one is a video.
fn post(world: &mut World, title: &str, from: usize, clip: bool, states: &[State]) -> JobId {
    let header = world.new_id();
    let url = format!("https://www.instagram.com/p/{}/", header.0);
    let count = states.len();
    let (mut files, mut entries) = (Vec::new(), Vec::new());
    for (ix, state) in states.iter().enumerate() {
        let is_clip = clip && ix + 1 == count;
        let bytes = 1_400_000 + 130_000 * ix as u64;
        let id = world.new_id();
        let mut job = film_job(world, id, 0, state.clone(), 0);
        job.media = Some(Media {
            id: header.0.to_string(),
            title: format!("{title} {}", ix + 1),
            site: "instagram.com".into(),
            page: url.clone(),
            seconds: is_clip.then_some(14),
            file: Some(PostFile {
                picture: !is_clip,
                address: None,
            }),
            ..Media::default()
        });
        (job.url, job.item, job.group) = (url.clone(), Some(ix as u32 + 1), Some(header));
        (job.thumb, job.total, job.speed) = (picture(from + ix), None, None);
        if let State::Saved(file) = &mut job.state {
            let kind = if is_clip { "mp4" } else { "jpg" };
            let name = format!("{title} {} [{}].{kind}", ix + 1, header.0);
            file.path = files::make(&name).unwrap_or(made_folder().join(name));
            (file.bytes, job.done, job.total) = (bytes, bytes, Some(bytes));
        }
        entries.push(entry_of(&job));
        files.push(job);
    }
    let mut job = film_job(world, header, 0, states[0].clone(), 0);
    job.media = Some(Media {
        title: title.into(),
        site: "instagram.com".into(),
        page: url.clone(),
        author: Some("@wander.frames".into()),
        entries,
        ..Media::default()
    });
    job.sign_in = SignIn::Firefox { profile: None };
    (job.url, job.thumb) = (url, picture(from));
    world.put(job, true);
    for job in files {
        world.put(job, true);
    }
    header
}

/// What the history has of a post that is saved.
fn remember_post(world: &mut World, header: JobId) {
    let rows = world
        .rows
        .iter()
        .filter(|row| row.job.group == Some(header));
    let files: Vec<_> = rows
        .filter_map(|row| match &row.job.state {
            State::Saved(file) => Some(file.clone()),
            _ => None,
        })
        .collect();
    let Some(row) = world.rows.iter().find(|row| row.job.id == header) else {
        return;
    };
    let (media, thumbnail) = (
        row.job.media.clone().unwrap_or_default(),
        row.job.thumb.clone(),
    );
    let Some(mut file) = files.first().cloned() else {
        return;
    };
    file.bytes = files.iter().map(|file| file.bytes).sum();
    let entry = HistoryEntry {
        id: world.new_id().0,
        page: media.page,
        item: None,
        title: media.title,
        site: media.site,
        choice: usual_choice(&world.settings),
        file,
        when: SystemTime::now(),
        thumbnail,
        files,
        post: Some(header),
    };
    world.history.push(entry);
}

fn playlist(world: &mut World, title: &str, count: usize, state: impl Fn(usize) -> State) -> JobId {
    let id = world.new_id();
    let mut header = film_job(world, id, 4, state(0), 0);
    let mut videos = videos(world, &header, count);
    for (ix, video) in videos.iter_mut().enumerate() {
        video.state = state(ix);
        if let State::Saved(_) = video.state {
            video.done = video.total.unwrap_or(0);
        }
    }
    if let Some(media) = &mut header.media {
        media.title = title.into();
        media.seconds = None;
        media.entries = videos.iter().map(entry_of).collect();
    }
    world.put(header, true);
    for video in videos {
        world.put(video, true);
    }
    id
}

fn running_playlist(world: &mut World) {
    let id = playlist(world, "Open movies", 12, |ix| match ix {
        0..3 => State::Saved(file(FILMS[ix].0, FILMS[ix].3)),
        3 => State::Running,
        _ => State::Waiting,
    });
    let running =
        |row: &&mut super::Row| row.job.group == Some(id) && row.job.state == State::Running;
    if let Some(row) = world.rows.iter_mut().find(running) {
        row.job.done = row.job.total.unwrap_or(0) * 38 / 100;
        row.job.speed = Some(3.6e6);
    }
}

// ---- History, tools, Firefox ----

fn history(world: &mut World, count: usize) {
    const DAY: u64 = 24 * 60 * 60;
    let now = SystemTime::now();
    let mut entries: Vec<_> = (0..count)
        .map(|n| {
            let ix = (n * 5 + 4) % FILMS.len();
            let (title, look, _, size) = FILMS[ix];
            let id = world.new_id().0;
            // Three a day. Every fifth file is missing.
            let days = n as u64 / 3;
            let page = format!("https://example.com/watch/{id}");
            let mut file = file(title, size);
            if n % 5 != 4 {
                let made = files::make(&format!("{title} {id}.mp4"));
                file.path = made.unwrap_or(file.path);
            }
            HistoryEntry {
                id,
                page,
                item: None,
                title: title.into(),
                site: ["youtube.com", "archive.org", "vimeo.com"][n % 3].into(),
                choice: Choice {
                    height: Some([1080, 720, 2160][n % 3]),
                    ..usual_choice(&world.settings)
                },
                file,
                when: now - Duration::from_secs(days * DAY + n as u64 * 60),
                thumbnail: picture(look),
                files: Vec::new(),
                post: None,
            }
        })
        .collect();
    entries.reverse();
    world.history = entries;
}

/// `BLINKSAVE_UPDATE` (downloading, ready, failed or did-not-start) says what the updater of
/// the app tells at the start, in every scene.
pub fn app_update() -> Option<AppUpdateState> {
    Some(match std::env::var("BLINKSAVE_UPDATE").as_deref() {
        Ok("downloading") => AppUpdateState::Downloading {
            done: 4 * MB,
            total: 11 * MB,
        },
        Ok("ready") => AppUpdateState::Ready(AppUpdate {
            version: "0.1.1".into(),
            notes: String::new(),
        }),
        Ok("failed") => AppUpdateState::Failed(
            "Couldn't update Blinksave: there is no internet connection".into(),
        ),
        Ok("did-not-start") => AppUpdateState::DidNotStart("0.1.1".into()),
        _ => return None,
    })
}

pub fn version(tool: Tool) -> &'static str {
    match tool {
        Tool::YtDlp => "2026.12.20",
        Tool::Ffmpeg => "8.0.1",
        Tool::Deno => "2.6.3",
        Tool::GalleryDl => "1.32.23",
    }
}

fn tool(tool: Tool) -> ToolStatus {
    ToolStatus {
        tool,
        version: Some(version(tool).into()),
        checked: Some(SystemTime::now() - Duration::from_secs(3 * 60 * 60)),
        size: None,
        busy: None,
        problem: None,
    }
}

pub fn tools_ready() -> Vec<ToolStatus> {
    Tool::ALL.map(tool).into()
}

/// `mb` of 124 have come.
pub fn tools_arriving(mb: u64) -> Vec<ToolStatus> {
    let sizes = [18, 40, 54, 12];
    let mut left = mb;
    let arriving = Tool::ALL.into_iter().zip(sizes).map(|(kind, size)| {
        let done = left.min(size);
        left -= done;
        ToolStatus {
            version: None,
            checked: None,
            // As with a server that tells the size of the last one late.
            busy: Some(Busy::Fetching {
                done: done * MB,
                total: (mb > 0 || kind != Tool::Deno).then_some(size * MB),
            }),
            ..tool(kind)
        }
    });
    arriving.collect()
}

pub fn firefox(count: usize) -> FirefoxStatus {
    let names = ["default-release", "Work", "Old"];
    let profile = |(ix, name): (usize, &&str)| Profile {
        name: (*name).into(),
        folder: format!("abcd123{ix}.{}", name.to_lowercase()),
        store: ix != 2,
    };
    FirefoxStatus::Found(names.iter().take(count).enumerate().map(profile).collect())
}
