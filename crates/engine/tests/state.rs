//! Settings, queue and history, as they come back from the disk.

use std::fs::{self, File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use blinksave_engine::history::{History, HistoryEntry};
use blinksave_engine::queue::{Job, JobId, Queue, SavedFile, State, Step};
use blinksave_engine::settings::{Settings, SettingsFile};
use blinksave_engine::store::{Recovered, Waits};
use blinksave_engine::ytdlp::{Choice, Media, SubChoice};
use serde_json::{Value, json};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let path = std::env::temp_dir().join(format!("blinksave-{name}-{}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Folder(path)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn kept_damaged(&self) -> usize {
        let names = fs::read_dir(&self.0).unwrap();
        names
            .filter(|entry| {
                let name = entry.as_ref().unwrap().file_name();
                name.to_string_lossy().starts_with("queue.damaged-")
            })
            .count()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn saved() -> State {
    State::Saved(SavedFile {
        path: PathBuf::from("C:\\Videos\\v.mp4"),
        bytes: 7,
        without_subs: false,
        height: Some(1080),
        unprepared: None,
    })
}

fn entry(title: &str) -> HistoryEntry {
    HistoryEntry {
        id: 0,
        page: "https://example.com/v".into(),
        item: None,
        title: title.into(),
        site: "example.com".into(),
        choice: Choice::default(),
        file: SavedFile {
            path: PathBuf::from("C:\\Videos\\v.mp4"),
            bytes: 7,
            without_subs: false,
            height: Some(1080),
            unprepared: None,
        },
        when: SystemTime::now(),
        thumbnail: None,
        files: Vec::new(),
        post: None,
    }
}

fn titles(history: &History) -> Vec<&str> {
    let entries = history.entries().iter();
    entries.map(|entry| entry.title.as_str()).collect()
}

/// The files of a post are saved in any order.
#[test]
fn a_post_grows_in_the_order_of_its_files() {
    let dir = Folder::new("post");
    let mut history = History::open(&dir.0);
    let file = |number: u32, ending: &str| SavedFile {
        path: format!("C:\\Videos\\week {number} [a].{ending}").into(),
        ..entry("").file
    };
    let first = file(10, "jpg");
    history.add(HistoryEntry {
        files: vec![first.clone()],
        file: first,
        post: Some(JobId(5)),
        ..entry("week")
    });
    assert!(history.grow(JobId(5), &file(2, "webp")));
    assert!(history.grow(JobId(5), &file(1, "mp4")));
    assert!(!history.grow(JobId(6), &file(1, "mp4")));
    let post = &history.entries()[0];
    let wanted = [file(1, "mp4"), file(2, "webp"), file(10, "jpg")];
    assert_eq!(post.files, wanted);
    assert_eq!((&post.file.path, post.file.bytes), (&wanted[0].path, 21));
}

const SHORT: Waits = Waits {
    held: Duration::from_millis(20),
    again: Duration::from_millis(60),
};

/// Opens the file as a program that shares it only for this. 0: for nothing.
fn hold(path: &Path, share: u32) -> File {
    let mut options = OpenOptions::new();
    options.read(true).share_mode(share).open(path).unwrap()
}

/// Adds a job in this state and gives its id.
fn add(queue: &mut Queue, state: State, live: bool) -> JobId {
    let id = queue.new_id();
    let url = format!("https://example.com/{}", id.0);
    let mut job = Job::new(id, url, Choice::default(), PathBuf::from("C:\\Videos"));
    job.state = state;
    job.media = Some(Media {
        live,
        ..Media::default()
    });
    queue.add([job]);
    assert!(queue.problem().is_none());
    id
}

fn cut_in_half(path: &Path) {
    let bytes = fs::read(path).unwrap();
    fs::write(path, &bytes[..bytes.len() / 2]).unwrap();
}

fn change_json(path: &Path, change: impl FnOnce(&mut Value)) {
    let mut value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    change(&mut value);
    fs::write(path, value.to_string()).unwrap();
}

#[test]
fn half_a_queue_file_gives_way_to_the_backup() {
    let folder = Folder::new("half");
    let (mut queue, opened) = Queue::open(&folder.0);
    assert!(opened.is_fine());
    let first = add(&mut queue, State::Ready, false);
    let second = add(&mut queue, State::Ready, false);
    cut_in_half(&folder.file("queue.json"));

    let (mut queue, opened) = Queue::open(&folder.0);
    assert_eq!(opened.recovered, Recovered::FromBackup);
    assert_eq!(queue.order(), [first]);
    assert_eq!(folder.kept_damaged(), 1);
    // The lost job may have left a work folder, so its number is not given again.
    assert!(queue.new_id() > second);
}

#[test]
fn two_damaged_queue_files_are_reported_and_kept() {
    let folder = Folder::new("both");
    let (mut queue, _) = Queue::open(&folder.0);
    add(&mut queue, State::Ready, false);
    add(&mut queue, State::Ready, false);
    cut_in_half(&folder.file("queue.json"));
    cut_in_half(&folder.file("queue.json.bak"));

    let (queue, opened) = Queue::open(&folder.0);
    assert_eq!(opened.recovered, Recovered::Lost);
    assert!(queue.jobs().is_empty());
    assert_eq!(folder.kept_damaged(), 1);
}

#[test]
fn what_ran_is_paused_and_a_recording_is_finished() {
    let again_at = SystemTime::now();
    let joining = || State::Finishing(Step::Joining);
    let cases = [
        (State::Running, false, State::Paused),
        (State::Starting, false, State::Paused),
        (State::Pausing, false, State::Paused),
        (State::Offline { again_at }, false, State::Paused),
        (State::Finishing(Step::Converting), false, State::Paused),
        (State::Live, true, joining()),
        (State::Finishing(Step::Converting), true, joining()),
        (State::Reading, false, State::Reading),
        (State::Waiting, false, State::Waiting),
        (saved(), false, saved()),
    ];
    let folder = Folder::new("states");
    let (mut queue, _) = Queue::open(&folder.0);
    for (before, live, _) in &cases {
        add(&mut queue, before.clone(), *live);
    }

    let (queue, opened) = Queue::open(&folder.0);
    assert!(opened.is_fine());
    assert_eq!(queue.jobs().len(), cases.len());
    for (job, (before, _, after)) in queue.jobs().iter().zip(cases) {
        assert_eq!(job.state, after, "from {before:?}");
    }
}

#[test]
fn clearing_takes_only_what_is_wholly_saved() {
    let folder = Folder::new("clear");
    let (mut queue, _) = Queue::open(&folder.0);
    let mut playlist = |videos: [State; 2]| {
        let header = add(&mut queue, State::Ready, false);
        let ids = videos.map(|state| {
            let id = add(&mut queue, state, false);
            queue.change(id, |job| job.group = Some(header));
            id
        });
        [header, ids[0], ids[1]]
    };
    playlist([saved(), saved()]);
    let half = playlist([saved(), State::Paused]);
    add(&mut queue, saved(), false);
    let ready = add(&mut queue, State::Ready, false);

    assert_eq!(queue.clear_saved().len(), 4);
    let left = [half[0], half[1], half[2], ready];
    assert_eq!(queue.order(), left);
    assert_eq!(Queue::open(&folder.0).0.order(), left);

    // A header without videos goes too, but not before: its videos can still be put back.
    let last = queue.remove(&[half[2]]);
    let first = queue.remove(&[half[1]]);
    queue.put_back(first);
    queue.put_back(last);
    assert_eq!(queue.get(half[2]).unwrap().group, Some(half[0]));
    assert!(queue.clear_saved().is_empty());
    queue.remove(&[half[1]]);
    queue.remove(&[half[2]]);
    let (mut queue, _) = Queue::open(&folder.0);
    assert_eq!(queue.order(), [half[0], ready]);
    queue.clear_saved();
    assert_eq!(queue.order(), [ready]);
}

#[test]
fn a_saved_job_forgets_what_could_be_chosen() {
    let folder = Folder::new("slim");
    let (mut queue, _) = Queue::open(&folder.0);
    let id = add(&mut queue, State::Running, false);
    queue.change(id, |job| {
        let media = job.media.as_mut().unwrap();
        media.title = "kept".into();
        media.heights = vec![(1080, None)];
        media.subs = vec![SubChoice::default()];
    });
    let media = |queue: &Queue| queue.get(id).unwrap().media.clone().unwrap();
    assert_eq!(media(&queue).heights.len(), 1);
    queue.change(id, |job| job.state = saved());
    let left = media(&queue);
    assert_eq!(left.title, "kept");
    assert!(left.heights.is_empty() && left.subs.is_empty());
}

#[test]
fn a_held_queue_file_is_read_later_and_not_lost() {
    let folder = Folder::new("held");
    let file = folder.file("queue.json");
    let (mut queue, _) = Queue::open(&folder.0);
    let [kept, removed, newest] = [(); 3].map(|()| add(&mut queue, State::Ready, false));

    let holder = hold(&file, 0);
    // While writing is known to fail, changes do not wait for the file.
    let held = Duration::from_millis(300);
    let again = Duration::from_secs(60);
    let (mut queue, _) = Queue::open_with(&folder.0, Waits { held, again });
    let started = Instant::now();
    queue.change(kept, |job| job.state = State::Waiting);
    queue.set_order(&[removed, kept, newest]);
    assert!(started.elapsed() < held);

    let (mut queue, opened) = Queue::open_with(&folder.0, SHORT);
    assert_eq!(opened.recovered, Recovered::Unreadable);
    // The backup does not know the newest yet.
    assert_eq!(queue.order(), [kept, removed]);
    queue.change(kept, |job| job.state = State::Paused);
    queue.remove(&[removed]);
    let id = queue.new_id();
    let url = "https://example.com/new".into();
    queue.add([Job::new(id, url, Choice::default(), PathBuf::from("C:\\"))]);
    queue.save();
    queue.save();
    assert!(queue.problem().is_some() && !queue.reread());
    drop(holder);
    thread::sleep(SHORT.again);
    queue.save_if_due();
    assert!(queue.problem().is_none() && queue.reread());

    let (queue, opened) = Queue::open(&folder.0);
    assert!(opened.is_fine());
    assert_eq!(queue.order(), [kept, newest, id]);
    assert_eq!(queue.get(kept).unwrap().state, State::Paused);
}

#[test]
fn a_file_that_stays_unreadable_is_moved_and_not_replaced() {
    const FILE_SHARE_DELETE: u32 = 4;
    let folder = Folder::new("moved");
    let file = folder.file("queue.json");
    let (mut queue, _) = Queue::open(&folder.0);
    add(&mut queue, State::Ready, false);
    add(&mut queue, State::Ready, false);
    let bytes = fs::read(&file).unwrap();

    let holder = hold(&file, FILE_SHARE_DELETE);
    let (mut queue, _) = Queue::open_with(&folder.0, SHORT);
    queue.save();
    queue.save();
    assert!(queue.problem().is_none());
    drop(holder);
    let kept = fs::read_dir(&folder.0).unwrap().find_map(|entry| {
        let path = entry.unwrap().path();
        let name = path.file_name()?.to_string_lossy().into_owned();
        name.starts_with("queue.damaged-").then_some(path)
    });
    assert_eq!(fs::read(kept.unwrap()).unwrap(), bytes);
}

#[test]
fn held_settings_and_history_are_read_later() {
    let folder = Folder::new("held-more");
    let (mut settings, _) = SettingsFile::open(&folder.0);
    let mut stored = settings.get().clone();
    stored.zoom = 130;
    stored.theme = Some("Sage".into());
    settings.set(stored.clone());
    let mut history = History::open(&folder.0);
    history.add(entry("one"));
    history.add(entry("two"));

    let holders = ["settings.json", "history.jsonl"].map(|name| hold(&folder.file(name), 0));
    let (mut settings, recovered) = SettingsFile::open_with(&folder.0, SHORT);
    assert_eq!(recovered, Recovered::Unreadable);
    let mut changed = settings.get().clone();
    changed.zoom = 90;
    settings.set(changed);
    let mut history = History::open_with(&folder.0, SHORT);
    let three = history.add(entry("three"));
    history.save();
    assert!(settings.problem().is_some() && history.problem().is_some());
    drop(holders);
    thread::sleep(SHORT.again);
    settings.save_if_due();
    history.save_if_due();
    assert!(settings.reread() && history.reread());

    stored.zoom = 90;
    assert_eq!(settings.get(), &stored);
    assert_eq!(Settings::open(&folder.0).0, stored);
    assert_eq!(titles(&history), ["one", "two", "three"]);
    assert_eq!(history.entries()[2].id, three);
    history.remove(1);
    assert_eq!(titles(&History::open(&folder.0)), ["two", "three"]);
}

#[test]
fn a_queue_of_a_newer_version_loads() {
    let folder = Folder::new("newer");
    let file = folder.file("queue.json");
    let (mut queue, _) = Queue::open(&folder.0);
    let known = add(&mut queue, State::Ready, false);
    let odd = add(&mut queue, State::Ready, false);
    let video = add(&mut queue, State::Ready, false);
    queue.change(video, |job| job.group = Some(odd));
    change_json(&file, |value| {
        value["mood"] = json!("new");
        value["jobs"][0]["mood"] = json!({ "new": true });
        value["jobs"][1]["state"] = json!("Dreaming");
    });

    let (mut queue, opened) = Queue::open(&folder.0);
    assert_eq!((opened.recovered, opened.put_aside), (Recovered::No, 1));
    assert_eq!(queue.order(), [known, video]);
    // Its header is not on the list, so it has to stand alone for now.
    assert_eq!(queue.get(video).unwrap().group, None);
    // The odd one outlives the next writes, is reported once, and comes back when it can be read.
    queue.save();
    queue.save();
    assert!(Queue::open(&folder.0).1.is_fine());
    change_json(&file, |value| {
        value["unread"][0]["state"] = json!("Paused");
    });
    let (queue, _) = Queue::open(&folder.0);
    assert_eq!(queue.order(), [known, video, odd]);
    assert_eq!(queue.get(video).unwrap().group, Some(odd));
}

#[test]
fn a_bad_setting_costs_only_itself() {
    let folder = Folder::new("settings");
    let mut wanted = Settings {
        zoom: 130,
        theme: Some("Sage".into()),
        start_at_once: true,
        ..Settings::default()
    };
    SettingsFile::open(&folder.0).0.set(wanted.clone());
    change_json(&folder.file("settings.json"), |value| {
        value["at_once"] = json!(9);
        value["start_at_once"] = json!("yes");
        value["channel"] = json!("Weekly");
        value["firefox_profile"] = json!("C:\\somewhere\\abcd.default");
        value["mood"] = json!("new");
    });

    let (settings, recovered) = Settings::open(&folder.0);
    assert_eq!(recovered, Recovered::No);
    wanted.at_once = 5;
    wanted.start_at_once = false;
    assert_eq!(settings, wanted);
}

#[test]
fn half_a_line_of_history_costs_only_itself() {
    let folder = Folder::new("history");
    let mut history = History::open(&folder.0);
    history.add(entry("one"));
    history.add(entry("two"));
    let file = folder.file("history.jsonl");
    let bytes = fs::read(&file).unwrap();
    fs::write(&file, &bytes[..bytes.len() - 20]).unwrap();

    let mut history = History::open(&folder.0);
    assert_eq!(titles(&history), ["one"]);
    let three = history.add(entry("three"));
    history.add(entry("four"));
    assert_eq!(titles(&History::open(&folder.0)), ["one", "three", "four"]);

    let removed = history.remove(three).unwrap();
    assert_eq!(titles(&History::open(&folder.0)), ["one", "four"]);
    history.put_back(removed);
    assert_eq!(titles(&History::open(&folder.0)), ["one", "three", "four"]);
    assert!(history.problem().is_none());
}
