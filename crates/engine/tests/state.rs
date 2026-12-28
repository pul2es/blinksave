//! Settings, queue and history, as they come back from the disk.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use blinksave_engine::history::{History, HistoryEntry};
use blinksave_engine::queue::{Job, JobId, Queue, SavedFile, State, Step};
use blinksave_engine::settings::Settings;
use blinksave_engine::store::Recovered;
use blinksave_engine::ytdlp::{Choice, Media};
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
    })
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
}

#[test]
fn a_queue_of_a_newer_version_loads() {
    let folder = Folder::new("newer");
    let file = folder.file("queue.json");
    let (mut queue, _) = Queue::open(&folder.0);
    let known = add(&mut queue, State::Ready, false);
    let odd = add(&mut queue, State::Ready, false);
    change_json(&file, |value| {
        value["mood"] = json!("new");
        value["jobs"][0]["mood"] = json!({ "new": true });
        value["jobs"][1]["state"] = json!("Dreaming");
    });

    let (mut queue, opened) = Queue::open(&folder.0);
    assert_eq!((opened.recovered, opened.put_aside), (Recovered::No, 1));
    assert_eq!(queue.order(), [known]);
    // It outlives the next writes, is reported once, and comes back when it can be read.
    queue.save();
    queue.save();
    assert!(Queue::open(&folder.0).1.is_fine());
    change_json(&file, |value| {
        value["unread"][0]["state"] = json!("Paused");
    });
    assert_eq!(Queue::open(&folder.0).0.order(), [known, odd]);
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
    wanted.save(&folder.0).unwrap();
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
    let entry = |title: &str| HistoryEntry {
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
        },
        when: SystemTime::now(),
        thumbnail: None,
    };
    let titles = |history: &History| -> Vec<String> {
        let entries = history.entries().iter();
        entries.map(|entry| entry.title.clone()).collect()
    };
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
