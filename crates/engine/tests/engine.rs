//! The whole engine with a played yt-dlp. Each test works in a temporary folder of its own.

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime};

use async_channel::Receiver;
use blinksave_engine::api::{Backend, Command, Deleted, HistoryCommand, Note, Update};
use blinksave_engine::app_update::{AppUpdateState, AppUpdater, Setup};
use blinksave_engine::engine::{Engine, Limits, Options};
use blinksave_engine::net::Net;
use blinksave_engine::paths::Paths;
use blinksave_engine::place::{is_media_ending, place};
use blinksave_engine::queue::{Job, JobId, SavedFile, State, Step, Unprepared};
use blinksave_engine::tools::Sources;
use blinksave_engine::ytdlp::{Choice, Container, Kind, Problem, SubChoice};
use serde_json::{Value, json};
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};

const LONG: Duration = Duration::from_secs(30);

struct Trial {
    dir: PathBuf,
    engine: Engine,
    updates: Receiver<Update>,
    jobs: HashMap<JobId, Job>,
    order: Vec<JobId>,
    /// Done and total of every update, in their order.
    progress: HashMap<JobId, Vec<(u64, Option<u64>)>>,
    notes: Vec<Note>,
    history: usize,
    deleted: Vec<(u64, Deleted)>,
    read_later: Option<u32>,
    limits: Limits,
    app: Vec<AppUpdateState>,
}

impl Trial {
    fn new(name: &str, firefox: bool, settings: Value) -> Trial {
        Trial::with(name, firefox, settings, Limits::default())
    }

    fn with(name: &str, firefox: bool, settings: Value, limits: Limits) -> Trial {
        let name = format!("blinksave-engine-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let mut active = json!({});
        for (tool, folder, programs) in [
            ("ytdlp", "yt-dlp", &["yt-dlp.exe"][..]),
            ("ffmpeg", "ffmpeg", &["ffmpeg.exe", "ffprobe.exe"]),
            ("deno", "deno", &["deno.exe"]),
            ("gallery", "gallery-dl", &["gallery-dl.exe"]),
        ] {
            let folder = dir.join("local/tools").join(folder).join("1");
            fs::create_dir_all(&folder).unwrap();
            let mut sizes = json!({});
            for program in programs {
                let fake = env!("CARGO_BIN_EXE_engine-test-ytdlp");
                sizes[program] = fs::copy(fake, folder.join(program)).unwrap().into();
            }
            fs::write(folder.join("files.json"), sizes.to_string()).unwrap();
            active[tool] = json!({"active": "1"});
        }
        fs::write(dir.join("local/tools/active.json"), active.to_string()).unwrap();

        if firefox {
            let profile = dir.join("firefox/Profiles/ab12.default");
            fs::create_dir_all(&profile).unwrap();
            fs::write(profile.join("cookies.sqlite"), "").unwrap();
        }
        let mut all = json!({
            "folder": dir.join("saved"),
            "start_at_once": true,
            "at_once": 5,
            "app_updates": false,
        });
        let settings = settings.as_object().unwrap().clone();
        all.as_object_mut().unwrap().extend(settings);
        fs::create_dir_all(dir.join("roaming")).unwrap();
        fs::write(dir.join("roaming/settings.json"), all.to_string()).unwrap();

        let engine = start(&dir, &limits);
        Trial {
            updates: engine.updates(),
            dir,
            engine,
            jobs: HashMap::new(),
            order: Vec::new(),
            progress: HashMap::new(),
            notes: Vec::new(),
            history: 0,
            deleted: Vec::new(),
            read_later: None,
            limits,
            app: Vec::new(),
        }
    }

    /// Starts the app again after `shut_down`.
    fn open_again(&mut self) {
        self.engine = start(&self.dir, &self.limits);
        self.updates = self.engine.updates();
        self.jobs.clear();
        self.history = 0;
    }

    fn send(&self, command: Command) {
        self.engine.send(command);
    }

    /// Adds a link and gives its job.
    fn add(&mut self, link: &str) -> JobId {
        self.send(Command::Add(vec![link.into()]));
        let find = |trial: &Trial| {
            let mut jobs = trial.jobs.values();
            jobs.find(|job| job.url == link).map(|job| job.id)
        };
        self.until(|trial| find(trial).is_some());
        find(self).unwrap()
    }

    fn until(&mut self, reached: impl Fn(&Trial) -> bool) {
        let started = Instant::now();
        while !reached(self) {
            assert!(started.elapsed() < LONG, "still {:#?}", self.jobs);
            let Ok(update) = self.updates.try_recv() else {
                sleep(Duration::from_millis(5));
                continue;
            };
            match update {
                Update::Job(job) => {
                    let progress = self.progress.entry(job.id).or_default();
                    progress.push((job.done, job.total));
                    self.jobs.insert(job.id, job);
                }
                Update::Gone(id) => drop(self.jobs.remove(&id)),
                Update::Order(order) => self.order = order,
                Update::Note(note) => self.notes.push(note),
                Update::FileDeleted { id, outcome } => self.deleted.push((id, outcome)),
                Update::SettingsRead(settings) => self.read_later = Some(settings.zoom),
                Update::App(state) => self.app.push(state),
                Update::History(entries) => self.history = entries.len(),
                _ => {}
            }
        }
    }

    /// Of a job the window does not know: `Ready`, which no caller waits for.
    fn state(&self, id: JobId) -> &State {
        self.jobs.get(&id).map_or(&State::Ready, |job| &job.state)
    }

    fn until_state(&mut self, id: JobId, state: State) {
        self.until(|trial| *trial.state(id) == state);
    }

    fn until_failed(&mut self, id: JobId) -> Problem {
        self.until(|trial| matches!(trial.state(id), State::Failed(_)));
        match self.state(id) {
            State::Failed(problem) => problem.clone(),
            _ => unreachable!(),
        }
    }

    fn until_saved(&mut self, id: JobId) -> SavedFile {
        self.until(|trial| matches!(trial.state(id), State::Saved(_)));
        match self.state(id) {
            State::Saved(file) => file.clone(),
            _ => unreachable!(),
        }
    }

    /// The starts ("start") or ends ("end") of yt-dlp for an address.
    fn runs(&self, what: &str, url: &str) -> Vec<Value> {
        let log = self.dir.join("local/tools/yt-dlp/1/runs.jsonl");
        let log = fs::read_to_string(log).unwrap_or_default();
        log.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .filter(|run: &Value| run["what"] == what && run["url"] == url)
            .collect()
    }

    fn saved_files(&self) -> Vec<String> {
        let files = fs::read_dir(self.dir.join("saved")).into_iter().flatten();
        let mut files: Vec<String> = files
            .map(|file| file.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        files
    }

    fn shut_down(&self) {
        let (answer, answered) = async_channel::bounded(1);
        self.send(Command::Shutdown(answer));
        answered.recv_blocking().expect("an answer");
    }

    /// What ffmpeg was to prepare, and with which encoder.
    fn prepared(&self) -> Vec<String> {
        let log = self.dir.join("local/tools/ffmpeg/1/runs.txt");
        let log = fs::read_to_string(log).unwrap_or_default();
        log.lines().map(str::to_owned).collect()
    }

    /// The jobs as they lie on the disk, without what `Queue::open` makes of them.
    fn stored_jobs(&self) -> Vec<Value> {
        let queue = fs::read(self.dir.join("roaming/queue.json")).unwrap();
        let queue: Value = serde_json::from_slice(&queue).unwrap();
        queue["jobs"].as_array().unwrap().clone()
    }
}

impl Drop for Trial {
    fn drop(&mut self) {
        let (answer, answered) = async_channel::bounded(1);
        self.send(Command::Shutdown(answer));
        // Closed if the test has shut it down.
        let _ = answered.recv_blocking();
        // The engine may still be deleting a work folder.
        for _ in 0..50 {
            if fs::remove_dir_all(&self.dir).is_ok() {
                break;
            }
            sleep(Duration::from_millis(20));
        }
    }
}

fn start(dir: &Path, limits: &Limits) -> Engine {
    let paths = Paths {
        roaming: dir.join("roaming"),
        local: dir.join("local"),
    };
    let setup = Setup {
        releases: "http://127.0.0.1:9".into(),
        ..Setup::default()
    };
    let updater = AppUpdater::with(&paths, Arc::new(Net::new()), setup);
    Engine::with(Options {
        paths,
        sources: Sources {
            github: "http://127.0.0.1:9".into(),
            codeberg: "http://127.0.0.1:9".into(),
            youtube: "http://127.0.0.1:9".into(),
            pictures: "http://127.0.0.1:9".into(),
        },
        firefox: vec![dir.join("firefox")],
        limits: limits.clone(),
        updater: Some(Arc::new(updater)),
        // The true Recycle Bin belongs to the user.
        recycle: Box::new(|file| {
            if fs::read(file).unwrap() == b"recorded" {
                return Deleted::Not("not deleted".into());
            }
            fs::remove_file(file).unwrap();
            Deleted::InBin
        }),
    })
}

fn has_arg(run: &Value, wanted: &str) -> bool {
    let args = run["args"].as_array().unwrap();
    args.iter().any(|arg| arg == wanted)
}

fn after_arg(run: &Value, name: &str) -> String {
    let args = run["args"].as_array().unwrap();
    let at = args.iter().position(|arg| arg == name).unwrap();
    args[at + 1].as_str().unwrap().to_owned()
}

fn with_account(run: &Value) -> bool {
    has_arg(run, "--cookies-from-browser")
}

#[test]
fn sign_in_is_tried_once_with_firefox() {
    let accounts = |trial: &Trial, link: &str| -> Vec<bool> {
        let runs = trial.runs("start", link);
        runs.iter().map(with_account).collect()
    };
    let (open, closed) = ("http://site.test/account/a", "http://site.test/closed/a");

    let mut trial = Trial::new("sign-in", true, json!({}));
    let (open_job, closed_job) = (trial.add(open), trial.add(closed));
    trial.until_saved(open_job);
    // Read without and with, then downloaded with what worked.
    assert_eq!(accounts(&trial, open), [false, true, true]);
    assert_eq!(trial.until_failed(closed_job), Problem::NeedsSignIn);
    assert_eq!(accounts(&trial, closed), [false, true]);
    trial.until(|trial| trial.notes.contains(&Note::UsedFirefox(open_job)));

    // Nobody knows this wording. It may mean that a guest may not see it.
    let odd = "http://site.test/odd/a";
    let odd_job = trial.add(odd);
    let words = Problem::Other("[site] x1: The cat sits on it".into());
    assert_eq!(trial.until_failed(odd_job), words);
    assert_eq!(accounts(&trial, odd), [false, true]);

    let mut trial = Trial::new("no-firefox", false, json!({}));
    let job = trial.add(closed);
    assert_eq!(trial.until_failed(job), Problem::FirefoxMissing);
    assert_eq!(accounts(&trial, closed), [false]);

    let mut trial = Trial::new("never", true, json!({"firefox": "Never"}));
    let job = trial.add(closed);
    assert_eq!(trial.until_failed(job), Problem::NeedsSignIn);
    assert_eq!(accounts(&trial, closed), [false]);
}

#[test]
fn a_video_of_youtube_is_read_once_and_the_quick_way() {
    // Of each start: whether it reads, goes the quick way, and uses what was read.
    let starts = |trial: &Trial, link: &str| -> Vec<[bool; 3]> {
        let what = ["-J", "--extractor-args", "--load-info-json"];
        let runs = trial.runs("start", link);
        runs.iter()
            .map(|run| what.map(|arg| has_arg(run, arg)))
            .collect()
    };
    let (quick, full) = ([true, true, false], [true, false, false]);
    let (reuse, anew) = ([false, false, true], [false; 3]);
    let link = |script: &str| format!("https://www.youtube.com/watch?v={script}");

    let mut trial = Trial::new("quick", true, json!({}));
    for (script, expected) in [
        ("quickvideo1", vec![quick, reuse]),
        // It had less to offer that way.
        ("quickwarns1", vec![quick, full, reuse]),
        ("quickstale1", vec![quick, reuse, anew]),
    ] {
        let link = link(script);
        let job = trial.add(&link);
        trial.until_saved(job);
        assert_eq!(starts(&trial, &link), expected, "{script}");
    }
    // The second half is added to the first one.
    let last = trial.runs("start", &link("quickstale1")).pop().unwrap();
    assert!(after_arg(&last, "-f").starts_with("22/"));

    // What an account is shown is never kept.
    let mut trial = Trial::new("quick-account", true, json!({"firefox": "Always"}));
    let job = trial.add(&link("quickvideo1"));
    trial.until_saved(job);
    let runs = trial.runs("start", &link("quickvideo1"));
    assert!(runs.iter().all(with_account));
    assert_eq!(starts(&trial, &link("quickvideo1")), [full, anew]);
}

#[test]
fn nothing_is_saved_without_a_file_and_a_good_end() {
    let mut trial = Trial::new("no-file", false, json!({}));
    let hanging = "http://site.test/hang/a";
    let other = trial.add(hanging);
    for link in ["http://site.test/nofile/a", "http://site.test/after/a"] {
        let job = trial.add(link);
        trial.until_failed(job);
    }
    let job = trial.add("http://site.test/picture/a");
    let reason = "the site gave a file that is neither video nor sound";
    assert_eq!(trial.until_failed(job), Problem::Other(reason.into()));
    assert_eq!(trial.saved_files(), [""; 0]);
    assert_eq!(trial.history, 0);
    // A failure is the matter of one job: only the reading of this one has ended.
    trial.until_state(other, State::Running);
    assert_eq!(trial.runs("end", hanging).len(), 1);

    // Nor is a lost connection a failure.
    let job = trial.add("http://site.test/network/a");
    trial.until(|trial| matches!(trial.state(job), State::Offline { .. }));
    match trial.state(job) {
        State::Offline { again_at } => {
            let left = again_at.duration_since(SystemTime::now()).unwrap();
            assert!(left <= Duration::from_secs(10) && left > Duration::from_secs(5));
        }
        _ => unreachable!(),
    }
}

#[test]
fn only_media_is_placed() {
    let folder = format!("blinksave-not-made-{}", std::process::id());
    let folder = std::env::temp_dir().join(folder);
    for name in ["a.mp4", "A.MKV", "a.b.opus", "a.en.srt"] {
        assert!(is_media_ending(Path::new(name)), "{name}");
    }
    for name in [
        "a",
        "mp4",
        "a.svg",
        "a.mhtml",
        "a.m3u",
        "a.asx",
        "a.mp4.exe",
        "a.mp4 ",
    ] {
        assert!(!is_media_ending(Path::new(name)), "{name}");
        assert!(place(Path::new(name), &[], &folder, "Cat", "x1").is_err());
        assert!(!folder.exists());
    }
}

#[test]
fn a_file_in_its_place_is_not_fetched_again() {
    let mut trial = Trial::new("placed", false, json!({}));
    let link = "http://site.test/two/a";
    let job = trial.add(link);
    trial.until_state(job, State::Running);
    // What waits would go on by itself later. From here on the queue on the disk learns nothing.
    trial.until(|trial| trial.stored_jobs()[0]["state"] == "Running");
    let queue = trial.dir.join("roaming/queue.json");
    let mut held = None;
    while held.is_none() {
        let mut options = fs::OpenOptions::new();
        held = options.read(true).share_mode(0).open(&queue).ok();
    }
    trial.until_saved(job);
    trial.shut_down();
    drop(held);
    assert!(trial.stored_jobs()[0]["state"]["Saved"].is_null());

    trial.open_again();
    trial.until_state(job, State::Paused);
    trial.send(Command::Resume(job));
    trial.until_saved(job);
    assert_eq!(trial.saved_files(), ["One title [x1].mp4"]);
    let mut runs = trial.runs("start", link);
    runs.retain(|run| !has_arg(run, "-J"));
    assert_eq!(runs.len(), 1);
    // Now that it is written, nobody needs the work folder.
    let work_dir = trial.dir.join("local/jobs").join(job.0.to_string());
    trial.until(|_| !work_dir.exists());
    trial.shut_down();
    let history = fs::read_to_string(trial.dir.join("roaming/history.jsonl")).unwrap();
    assert_eq!(history.lines().count(), 1);
}

#[test]
fn what_is_not_the_video_is_not_saved() {
    let mut trial = Trial::new("refused", false, json!({}));
    let link = "http://site.test/hotel/a";
    let job = trial.add(link);
    trial.until(|trial| matches!(trial.state(job), State::Failed(_)));
    assert!(matches!(trial.state(job), State::Failed(Problem::Other(why)) if !why.is_empty()));
    assert_eq!(trial.saved_files(), [""; 0]);

    // Files that cannot be joined are not joined once more.
    let after = "http://site.test/after/b";
    let failing = trial.add(after);
    trial.until_failed(failing);
    trial.send(Command::Retry(failing));
    let count = |trial: &Trial| trial.runs("end", after).len();
    trial.until(|trial| count(trial) == 3);
    assert_eq!(
        trial.runs("start", after).last().unwrap()["files"],
        json!([])
    );

    // Nothing of the wrong file is used again.
    trial.send(Command::Retry(job));
    assert_eq!(trial.until_saved(job).height, Some(1080));
    let runs = trial.runs("start", link);
    assert_eq!(runs.last().unwrap()["files"], json!([]));
}

#[test]
fn a_length_that_comes_twice_is_the_true_one() {
    let mut trial = Trial::new("length", false, json!({}));
    let downloads = |trial: &Trial, link: &str| {
        let mut runs = trial.runs("start", link);
        runs.retain(|run| !has_arg(run, "-J"));
        for run in &runs {
            assert_eq!(run["files"], json!([]), "each begins afresh");
        }
        runs.len()
    };
    let wrong = "http://site.test/wrong/a";
    let job = trial.add(wrong);
    assert_eq!(trial.until_saved(job).height, Some(1080));
    assert_eq!(downloads(&trial, wrong), 2);

    // Cut off at another place each time, until the third comes out like the second.
    let outage = "http://site.test/outage/b";
    let job = trial.add(outage);
    trial.until_failed(job);
    assert_eq!(downloads(&trial, outage), 2);
    trial.send(Command::Retry(job));
    trial.until_saved(job);
    assert_eq!(downloads(&trial, outage), 3);

    // The same twice, but the file breaks off.
    let broken = "http://site.test/broken/c";
    let job = trial.add(broken);
    trial.until_failed(job);
    assert_eq!(downloads(&trial, broken), 2);
    trial.send(Command::Retry(job));
    trial.until(|trial| downloads(trial, broken) == 3);
    trial.until_failed(job);
    assert_eq!(trial.saved_files().len(), 2);
}

#[test]
fn a_page_among_the_pieces_is_fetched_again() {
    let mut trial = Trial::new("page", false, json!({}));
    let link = "http://site.test/page/a";
    let job = trial.add(link);
    trial.until_saved(job);
    let mut runs = trial.runs("start", link);
    runs.retain(|run| !has_arg(run, "-J"));
    assert_eq!(runs.len(), 2);
    // The good pieces stay, the page and what was joined with it do not.
    let mut files: Vec<&str> = runs[1]["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|file| file.as_str())
        .collect();
    files.sort();
    assert_eq!(
        files,
        ["media.22.mp4.part-Frag1", "media.22.mp4.part-Frag3"]
    );
}

#[test]
fn a_stream_that_ends_early_counts_only_if_it_comes_twice() {
    let mut trial = Trial::new("uneven", false, json!({}));
    let downloads = |trial: &Trial, link: &str| {
        let mut runs = trial.runs("start", link);
        runs.retain(|run| !has_arg(run, "-J"));
        runs.len()
    };
    let uneven = "http://site.test/uneven/a";
    let job = trial.add(uneven);
    trial.until_saved(job);
    assert_eq!(downloads(&trial, uneven), 2);

    let holes = "http://site.test/holes/b";
    let job = trial.add(holes);
    trial.until_failed(job);
    assert_eq!(downloads(&trial, holes), 2);
    assert_eq!(trial.saved_files().len(), 1);
}

#[test]
fn a_file_without_a_known_ending_gets_the_one_that_fits() {
    let mut trial = Trial::new("unnamed", false, json!({}));
    let job = trial.add("http://site.test/unnamed/a");
    let saved = trial.until_saved(job);
    assert_eq!(saved.path.extension().unwrap(), "mp4");
}

#[test]
fn a_server_that_always_sends_too_little_is_told() {
    let limits = Limits {
        waits: vec![Duration::from_millis(50)],
        ..Limits::default()
    };
    let mut trial = Trial::with("short", false, json!({}), limits);
    let job = trial.add("http://site.test/short/a");
    let problem = trial.until_failed(job);
    assert!(matches!(problem, Problem::Other(why) if why.contains("less than it announces")));
}

#[test]
fn a_connection_that_was_back_for_a_moment_is_waited_for() {
    let limits = Limits {
        waits: vec![Duration::from_millis(50)],
        ..Limits::default()
    };
    let mut trial = Trial::with("moment", false, json!({}), limits);
    let link = "http://site.test/network/a";
    let job = trial.add(link);
    let tries = |trial: &Trial| trial.runs("start", link).len();
    trial.until(|trial| tries(trial) >= 3);
    // This one gets through once and no more.
    let other = trial.add("http://site.test/picture/b");
    trial.until(|trial| matches!(trial.state(other), State::Failed(_)));
    let before = tries(&trial);
    trial.until(|trial| tries(trial) >= before + 6);
    assert!(!matches!(trial.state(job), State::Failed(_)));
}

#[test]
fn a_retry_in_a_playlist_tries_the_account_again() {
    let mut trial = Trial::new("vain", true, json!({}));
    trial.add("http://site.test/listodd/1");
    trial.until(|trial| trial.order.len() == 2);
    let video = trial.order[1];
    let link = "http://site.test/odd/1";
    trial.until_failed(video);
    trial.send(Command::Retry(video));
    trial.until(|trial| trial.runs("end", link).len() == 4);
    let runs = trial.runs("start", link);
    let accounts: Vec<bool> = runs.iter().map(with_account).collect();
    assert_eq!(accounts, [false, true, false, true]);
}

#[test]
fn a_video_that_turns_out_to_be_live_is_recorded() {
    let mut trial = Trial::new("hidden", true, json!({"firefox": "Always"}));
    let list = trial.add("http://site.test/listhidden/1");
    trial.until(|trial| trial.order.len() == 2);
    let video = trial.order[1];
    assert_eq!(trial.jobs[&video].group, Some(list));
    trial.until_state(video, State::Live);
    let runs = trial.runs("start", "http://site.test/hidden/1");
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[1]["files"], json!([]));
    // ffmpeg would show the cookies on its command line, so it gets none unless it must.
    assert_eq!(
        [with_account(&runs[0]), with_account(&runs[1])],
        [true, false]
    );
    let recording = (trial.dir.join("local/jobs")).join(video.0.to_string());
    trial.until(|_| recording.join("media.91.mp4.part").exists());
    trial.send(Command::StopAndKeep(video));
    let file = trial.until_saved(video);
    assert_eq!(fs::read_to_string(file.path).unwrap(), "recorded");
}

#[test]
fn a_site_at_fault_is_given_up_and_a_lost_line_is_not() {
    let limits = Limits {
        waits: vec![Duration::from_millis(50)],
        ..Limits::default()
    };
    let mut trial = Trial::with("fault", false, json!({}), limits);
    let (dead, unknown) = ("http://site.test/dead/a", "http://site.test/network/a");
    let job = trial.add(unknown);
    let tries = |trial: &Trial, link: &str| {
        let mut runs = trial.runs("start", link);
        runs.retain(|run| has_arg(run, "-J") == (link == dead));
        runs.len()
    };
    // Nothing else gets through, so the line may be down.
    trial.until(|trial| tries(trial, unknown) > 6);
    assert!(!matches!(trial.state(job), State::Failed(_)));

    let dead_job = trial.add(dead);
    assert_eq!(trial.until_failed(dead_job), Problem::Network);
    assert_eq!(tries(&trial, dead), 4);
    // As long as other servers answer, the name is at fault.
    for number in 0.. {
        if let State::Failed(problem) = trial.state(job) {
            assert_eq!(*problem, Problem::Network);
            break;
        }
        assert!(number < 10);
        let other = trial.add(&format!("http://site.test/dead/{number}"));
        trial.until_failed(other);
    }
}

#[test]
fn one_title_gives_two_files_and_the_bar_never_falls() {
    let mut trial = Trial::new("title", false, json!({}));
    let jobs = [
        trial.add("http://site.test/two/a"),
        trial.add("http://site.test/two/b"),
    ];
    let files = jobs.map(|job| trial.until_saved(job));
    let names = ["One title [x1] (2).mp4", "One title [x1].mp4"];
    assert_eq!(trial.saved_files(), names);
    assert_ne!(files[0].path, files[1].path);
    for (job, file) in jobs.into_iter().zip(files) {
        assert_eq!(fs::read_to_string(&file.path).unwrap(), "film");
        assert_eq!(file.bytes, 4);

        let shares: Vec<f64> = (trial.progress[&job].iter())
            .filter_map(|(done, total)| Some(*done as f64 / (*total)? as f64))
            .collect();
        assert!(shares.is_sorted(), "{shares:?}");
        // The first part counts as 1000 of 1100 bytes, so the second does not start anew.
        assert!(shares.iter().any(|share| (0.9..0.93).contains(share)));

        // Forgetting a saved job leaves what it saved.
        trial.send(Command::Remove(job));
        trial.send(Command::Forget(job));
        trial.until(|trial| !trial.jobs.contains_key(&job));
    }
    trial.until(|trial| trial.history == 2);
    trial.shut_down();
    assert_eq!(trial.saved_files(), names);
}

#[test]
fn a_pause_goes_on_where_it_was() {
    let mut trial = Trial::new("pause", false, json!({}));
    let link = "http://site.test/hang/a";
    let job = trial.add(link);
    trial.until(|trial| trial.jobs[&job].done == 500);
    // Twice, as an impatient user does.
    trial.send(Command::Pause(job));
    trial.send(Command::Pause(job));
    trial.until_state(job, State::Paused);
    assert_eq!(trial.jobs[&job].done, 500);
    trial.send(Command::Resume(job));
    trial.send(Command::Resume(job));
    trial.until_state(job, State::Running);

    let mut runs = trial.runs("start", link);
    runs.retain(|run| !has_arg(run, "-J"));
    assert_eq!(runs.len(), 2);
    assert_eq!(after_arg(&runs[0], "-P"), after_arg(&runs[1], "-P"));
    assert!(!after_arg(&runs[0], "-f").starts_with("22/"));
    assert!(after_arg(&runs[1], "-f").starts_with("22/"));
    // The part of the first run was still there.
    assert_eq!(runs[1]["files"], json!(["media.22.mp4.part"]));
}

#[test]
fn a_shutdown_ends_everything_and_loses_nothing() {
    let mut trial = Trial::new("shutdown", false, json!({}));
    let links = ["http://site.test/hang/a", "http://site.test/live/a"];
    let [hanging, live] = links.map(|link| trial.add(link));
    trial.until_state(hanging, State::Running);
    trial.until_state(live, State::Live);
    // A recording has no pause.
    trial.send(Command::PauseAll);
    trial.until_state(hanging, State::Paused);
    trial.send(Command::Resume(hanging));
    trial.until_state(hanging, State::Running);
    assert_eq!(*trial.state(live), State::Live);

    // Held by their handles, so that a number cannot pass to another program.
    let runs = links.map(|link| trial.runs("start", link)).concat();
    let ids = runs.iter().map(|run| run["pid"].as_u64().unwrap() as u32);
    let programs: Vec<OwnedHandle> = ids.filter_map(open).collect();
    let alive = programs.iter().filter(|program| !has_ended(program));
    assert!(alive.count() >= 2);
    let started = Instant::now();
    trial.shut_down();
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(programs.iter().all(has_ended));

    let stored = trial.stored_jobs();
    assert_eq!(stored[1]["state"], "Paused");
    assert_eq!(stored[0]["state"], json!({"Finishing": "Joining"}));

    // The next start makes a file of the recording.
    trial.open_again();
    let file = trial.until_saved(live);
    assert_eq!(file.path.extension().unwrap(), "mkv");
    assert_eq!(fs::read_to_string(&file.path).unwrap(), "recorded");
    assert_eq!(*trial.state(hanging), State::Paused);
}

#[test]
fn refused_subtitles_do_not_cost_the_video() {
    let choice = Choice {
        subs: vec![SubChoice {
            lang: "en".into(),
            auto: false,
        }],
        ..Choice::default()
    };
    let mut trial = Trial::new("subs", false, json!({"last": choice}));
    let link = "http://site.test/subs/a";
    let job = trial.add(link);
    assert!(trial.until_saved(job).without_subs);
    // Read, tried with them, done without them.
    assert_eq!(trial.runs("start", link).len(), 3);

    // What was read is still good for the video.
    let link = "https://www.youtube.com/watch?v=quicksubs_1";
    let job = trial.add(link);
    assert!(trial.until_saved(job).without_subs);
    let runs = trial.runs("start", link);
    assert_eq!(runs.len(), 3);
    assert!(has_arg(&runs[2], "--load-info-json"));
}

#[test]
fn youtube_sees_one_job_of_an_account_at_a_time() {
    let mut trial = Trial::new("youtube", true, json!({}));
    let links =
        ["account", "account2"].map(|name| format!("https://www.youtube.com/watch?v={name}"));
    let jobs = links.each_ref().map(|link| trial.add(link));
    for job in jobs {
        trial.until_saved(job);
    }

    let mut times = Vec::new();
    for link in &links {
        let at = |what: &str| -> Vec<u64> {
            let mut runs = trial.runs(what, link);
            runs.retain(with_account);
            runs.iter().map(|run| run["at"].as_u64().unwrap()).collect()
        };
        times.extend(at("start").into_iter().zip(at("end")));
    }
    times.sort();
    assert_eq!(times.len(), 4);
    assert!(times.is_sorted_by(|a, b| a.1 <= b.0), "{times:?}");
}

#[test]
fn half_a_conversion_is_not_taken_for_a_whole_one() {
    let choice = Choice {
        kind: Kind::Audio,
        container: Container::Mp3,
        ..Choice::default()
    };
    let mut trial = Trial::new("convert", false, json!({"last": choice}));
    let link = "http://site.test/convert/a";
    let job = trial.add(link);
    trial.until_state(job, State::Finishing(Step::Converting));
    let work_dir = trial.dir.join("local/jobs").join(job.0.to_string());
    trial.until(|_| work_dir.join("media.251.temp.mp3").exists());
    trial.shut_down();

    trial.open_again();
    trial.until_state(job, State::Paused);
    trial.send(Command::Resume(job));
    let file = trial.until_saved(job);
    assert_eq!(fs::read_to_string(file.path).unwrap(), "song");
    let runs = trial.runs("start", link);
    assert_eq!(runs[2]["files"], json!(["media.251.webm"]));
}

/// The newest is at the top, and what was added first is downloaded first.
#[test]
fn new_links_come_at_the_top() {
    let settings = json!({"start_at_once": false, "at_once": 1});
    let mut trial = Trial::new("top", false, settings);
    let urls = ["a", "b", "c"].map(|name| format!("http://site.test/two/{name}"));
    let jobs = urls.each_ref().map(|url| trial.add(url));
    trial.until(|trial| trial.order == [jobs[2], jobs[1], jobs[0]]);
    trial.until(|trial| jobs.iter().all(|id| *trial.state(*id) == State::Ready));
    trial.send(Command::Remove(jobs[1]));
    trial.until(|trial| !trial.jobs.contains_key(&jobs[1]));
    let late = trial.add("http://site.test/hang/d");
    trial.send(Command::UndoRemove(jobs[1]));
    trial.until(|trial| trial.order == [late, jobs[2], jobs[1], jobs[0]]);
    // This one keeps the others waiting.
    trial.until_state(late, State::Ready);
    trial.send(Command::Start(late));
    trial.until_state(late, State::Running);
    for job in [jobs[2], jobs[1], jobs[0]] {
        trial.send(Command::Start(job));
    }
    trial.until(|trial| jobs.iter().all(|id| *trial.state(*id) == State::Waiting));
    trial.send(Command::Pause(late));
    for job in jobs {
        trial.until_saved(job);
    }
    let log = trial.dir.join("local/tools/yt-dlp/1/runs.jsonl");
    let log = fs::read_to_string(log).unwrap();
    let runs = log.lines().map(|line| serde_json::from_str(line).unwrap());
    let begun: Vec<String> = runs
        .filter(|run: &Value| run["what"] == "start" && !has_arg(run, "-J"))
        .map(|run| run["url"].as_str().unwrap().into())
        .collect();
    assert_eq!(begun[1..], urls);
}

#[test]
fn a_playlist_is_one_row_with_many_jobs() {
    let mut trial = Trial::new("list", false, json!({"start_at_once": false}));
    let list = trial.add("http://site.test/list/4");
    trial.until(|trial| trial.order.len() == 5);
    let videos = trial.order[1..].to_vec();
    trial.send(Command::Move(videos[2], 0));
    trial.send(Command::Pick(list, videos[..3].to_vec()));
    trial.until(|trial| trial.jobs.len() == 4);
    let order = [list, videos[2], videos[0], videos[1]];
    trial.until(|trial| trial.order.starts_with(&order));

    trial.send(Command::Remove(videos[1]));
    trial.until(|trial| !trial.jobs.contains_key(&videos[1]));
    trial.send(Command::UndoRemove(videos[1]));
    trial.until(|trial| trial.jobs.contains_key(&videos[1]));
    trial.send(Command::Start(list));
    trial.until(|trial| matches!(trial.state(list), State::Saved(_)));
    let progress = &trial.progress[&list];
    assert_eq!(progress.last(), Some(&(3000, Some(3000))));
    assert_eq!(trial.saved_files().len(), 3);

    trial.send(Command::ClearSaved);
    trial.until(|trial| trial.jobs.is_empty());
    trial.shut_down();
    assert_eq!(trial.saved_files().len(), 3);
    assert!(trial.stored_jobs().is_empty());
}

#[test]
fn the_app_looks_for_its_update_when_it_may() {
    let mut trial = Trial::new("app-on", false, json!({"app_updates": true}));
    trial.until(|trial| !trial.app.is_empty());

    let mut trial = Trial::new("app-off", false, json!({}));
    // Nothing comes by itself until everything else has.
    let job = trial.add("http://site.test/two/a");
    trial.until_saved(job);
    assert_eq!(trial.app, []);
    trial.send(Command::CheckApp);
    trial.until(|trial| !trial.app.is_empty());
    assert!(matches!(trial.app[..], [AppUpdateState::Failed(_)]));
}

#[test]
fn a_deleted_file_leaves_the_history() {
    let mut trial = Trial::new("delete", false, json!({}));
    let film = trial.add("http://site.test/two/a");
    trial.until_saved(film);
    let live = trial.add("http://site.test/live/a");
    trial.until_state(live, State::Live);
    let work_dir = trial.dir.join("local/jobs").join(live.0.to_string());
    trial.until(|_| work_dir.join("media.91.mp4.part").exists());
    trial.send(Command::StopAndKeep(live));
    trial.until_saved(live);
    trial.until(|trial| trial.history == 2);
    for id in [1, 2, 9] {
        trial.send(Command::History(HistoryCommand::DeleteFile(id)));
    }
    trial.until(|trial| trial.deleted.len() == 3 && trial.history == 1);
    let of = |id: u64| {
        let mut deleted = trial.deleted.iter();
        &deleted.find(|(other, _)| *other == id).unwrap().1
    };
    assert_eq!(*of(1), Deleted::InBin);
    assert_eq!(*of(2), Deleted::Not("not deleted".into()));
    assert!(matches!(of(9), Deleted::Not(_)));
    // The window may remove what is gone already, and can still take it back.
    trial.send(Command::History(HistoryCommand::Remove(1)));
    trial.send(Command::History(HistoryCommand::UndoRemove(1)));
    trial.until(|trial| trial.history == 2);
}

#[test]
fn settings_that_were_held_at_the_start_come_whole() {
    let mut trial = Trial::new("late", false, json!({"zoom": 130}));
    trial.shut_down();
    let file = trial.dir.join("roaming/settings.json");
    let held = (fs::OpenOptions::new().read(true).share_mode(0).open(&file)).unwrap();
    trial.open_again();
    trial.send(Command::CheckApp);
    trial.until(|trial| !trial.app.is_empty());
    assert_eq!(trial.read_later, None);
    drop(held);
    trial.until(|trial| trial.read_later == Some(130));
}

#[test]
fn hard_titles_become_names() {
    let dir = std::env::temp_dir().join(format!("blinksave-place-{}", std::process::id()));
    let folder = dir.join("saved");
    fs::create_dir_all(&folder).unwrap();
    let put = |title: &str, id: &str| {
        let (file, subs) = (dir.join("media.1.mp4"), dir.join("media.1.en.srt"));
        fs::write(&file, title).unwrap();
        fs::write(&subs, "words").unwrap();
        let path = place(&file, &[("en".into(), subs)], &folder, title, id).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), title);
        assert!(path.with_extension("en.srt").is_file());
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        // The name of the subtitles is the longest.
        let longest = name.replace(".mp4", ".en.srt");
        assert!(longest.encode_utf16().count() <= 180, "{longest}");
        name
    };
    assert_eq!(
        put("Котик 🐱 \"точит\": a/b?", "x1"),
        "Котик 🐱 'точит'_ a_b_ [x1].mp4"
    );
    assert_eq!(put("The end...", "x1"), "The end [x1].mp4");
    assert_eq!(put("The end. ", ""), "The end.mp4");
    assert_eq!(put("nul", ""), "_nul.mp4");
    assert_eq!(put("\u{202e}4pm.exe\n", "x1"), "4pm.exe [x1].mp4");
    assert_eq!(put("", "x1"), "video [x1].mp4");
    // Cut between two emoji, and the number still has its room.
    let long = "🐱".repeat(300);
    let (first, second) = (put(&long, "x1"), put(&long, "x1"));
    assert!(first.ends_with("🐱 [x1].mp4"));
    assert!(second.ends_with("🐱 [x1] (2).mp4"));

    // Only the subtitles are in the way, and the video follows them.
    let other = folder.join("Same [x1].en.srt");
    fs::write(&other, "not ours").unwrap();
    assert_eq!(put("Same", "x1"), "Same [x1] (2).mp4");
    assert_eq!(fs::read_to_string(&other).unwrap(), "not ours");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_video_is_prepared_for_editing() {
    let mut trial = Trial::new("edit", false, json!({"prepare_for_editing": true}));
    let list = trial.add("http://site.test/list/1");
    let jobs = [
        trial.add("http://site.test/edit/good"),
        trial.add("http://site.test/edit/card"),
    ];
    for job in jobs {
        let file = trial.until_saved(job);
        assert_eq!(fs::read_to_string(&file.path).unwrap(), "film");
        assert_eq!(file.path.extension().unwrap(), "mp4");
        assert_eq!((file.height, file.unprepared), (Some(1080), None));
        assert_eq!(trial.jobs[&job].prepared, None);
    }
    // This one opens as it is.
    trial.until_saved(list);
    let names = ["One-title-2.mp4", "One-title-3.mp4", "One-title.mp4"];
    assert_eq!(trial.saved_files(), names);
    let mut prepared = trial.prepared();
    prepared.sort();
    let expected = [
        "vp9 card: h264_nvenc",
        "vp9 card: libx264",
        "vp9 good: h264_nvenc",
    ];
    assert_eq!(prepared, expected);
}

#[test]
fn what_cannot_be_prepared_is_saved_as_it_came() {
    let mut trial = Trial::new("unprepared", false, json!({"prepare_for_editing": true}));
    let preparing = State::Finishing(Step::Preparing);
    let slow = trial.add("http://site.test/edit/slow");
    trial.until(|trial| trial.jobs[&slow].prepared == Some(0.5));
    assert_eq!(*trial.state(slow), preparing);
    assert_eq!(trial.jobs[&slow].done, 8);
    assert_eq!(trial.saved_files(), [""; 0]);
    // A pause is no skip.
    trial.send(Command::Pause(slow));
    trial.until_state(slow, State::Paused);
    trial.send(Command::Resume(slow));
    trial.until_state(slow, preparing);
    trial.send(Command::SkipPreparing(slow));
    let mut left = vec![(trial.until_saved(slow), "vp9 slow", Unprepared::Skipped)];
    for (how, why) in [
        ("bad", "ffmpeg could not change it"),
        ("short", "what was made of it was not whole"),
    ] {
        let job = trial.add(&format!("http://site.test/edit/{how}"));
        let file = trial.until_saved(job);
        let content = if how == "bad" { "vp9 bad" } else { "vp9 short" };
        left.push((file, content, Unprepared::Failed(why.into())));
    }
    for (file, content, unprepared) in left {
        assert_eq!(fs::read_to_string(&file.path).unwrap(), content);
        assert_eq!(file.path.extension().unwrap(), "webm");
        assert_eq!(file.unprepared, Some(unprepared));
    }
    let downloads = trial.runs("start", "http://site.test/edit/slow").len();
    assert_eq!(downloads, 2, "read and fetched once");
    // The card may be what makes half a film, but not what ffmpeg refuses for another reason.
    let mut tried = trial.prepared();
    tried.retain(|line| !line.starts_with("vp9 slow"));
    let expected = [
        "vp9 bad: h264_nvenc",
        "vp9 short: h264_nvenc",
        "vp9 short: libx264",
    ];
    assert_eq!(tried, expected);
}

#[test]
fn half_a_prepared_file_is_made_anew() {
    let mut trial = Trial::new("prepare-again", false, json!({"prepare_for_editing": true}));
    let links = ["http://site.test/edit/once", "http://site.test/edit/slow"];
    let [once, slow] = links.map(|link| trial.add(link));
    for job in [once, slow] {
        trial.until(|trial| trial.jobs[&job].prepared.is_some());
    }
    trial.shut_down();
    let work_dir = trial.dir.join("local/jobs").join(once.0.to_string());
    assert_eq!(trial.saved_files(), [""; 0]);
    // A killed app would not have deleted it.
    let half = work_dir.join("prepared.mp4");
    assert!(!half.exists());
    fs::write(&half, "half").unwrap();

    // It was finished with the setting on, and that counts.
    let settings = trial.dir.join("roaming/settings.json");
    let mut off: Value = serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
    off["prepare_for_editing"] = false.into();
    fs::write(&settings, off.to_string()).unwrap();
    trial.open_again();
    trial.until_state(once, State::Paused);
    trial.send(Command::Resume(once));
    let file = trial.until_saved(once);
    assert_eq!(fs::read_to_string(&file.path).unwrap(), "film");
    assert_eq!(trial.saved_files(), ["One-title.mp4"]);
    trial.shut_down();

    // Now there is no room for a second file.
    trial.limits.least_free = u64::MAX;
    trial.open_again();
    trial.until_state(slow, State::Paused);
    trial.send(Command::Resume(slow));
    let file = trial.until_saved(slow);
    let why = Unprepared::Failed("the disk is full".into());
    assert_eq!(file.unprepared, Some(why));
    assert_eq!(fs::read_to_string(&file.path).unwrap(), "vp9 slow");
    for link in links {
        assert_eq!(trial.runs("start", link).len(), 2, "read and fetched once");
    }
}

#[test]
fn a_recording_of_sound_ends_as_the_wav_that_was_chosen() {
    let choice = Choice {
        kind: Kind::Audio,
        container: Container::Wav,
        ..Choice::default()
    };
    let mut trial = Trial::new("live-wav", false, json!({"last": choice}));
    let job = trial.add("http://site.test/live/a");
    trial.until_state(job, State::Live);
    let work_dir = trial.dir.join("local/jobs").join(job.0.to_string());
    trial.until(|_| work_dir.join("media.91.mp4.part").exists());
    trial.send(Command::StopAndKeep(job));
    let file = trial.until_saved(job);
    assert_eq!(fs::read_to_string(&file.path).unwrap(), "wav");
    assert_eq!(trial.saved_files(), ["One title [x1].wav"]);
}

/// Gives the pictures and clips of posts. What begins with "old" is no longer there.
struct Shelf {
    address: String,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Shelf {
    fn open() -> Shelf {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = asked.clone();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let first = lines.next().unwrap().unwrap();
                while lines.next().is_some_and(|line| !line.unwrap().is_empty()) {}
                let name = first.split(' ').nth(1).unwrap().trim_start_matches('/');
                let name = name.split('?').next().unwrap();
                log.lock().unwrap().push(name.to_owned());
                let (status, body) = match name {
                    _ if name.starts_with("old") => ("403 Forbidden", vec![]),
                    _ if name.ends_with(".mp4") => ("200 OK", b"seconds 99.6".to_vec()),
                    _ if name.ends_with(".html") => ("200 OK", b"<html>".to_vec()),
                    _ => (
                        "200 OK",
                        [&[0xff, 0xd8, 0xff, 0xe0], name.as_bytes()].concat(),
                    ),
                };
                let length = body.len();
                let head = format!("HTTP/1.1 {status}\r\ncontent-length: {length}");
                let _ = write!(stream, "{head}\r\nconnection: close\r\n\r\n");
                let _ = stream.write_all(&body);
            }
        });
        Shelf { address, asked }
    }

    /// What gallery-dl says of a post with these files.
    fn post(&self, files: &[&str]) -> String {
        let file = |name: &&str| {
            let ending = name.rsplit('.').next().unwrap();
            let about = json!({
                "username": "wander", "description": "Warm week\nin the valley",
                "post_shortcode": "B0", "extension": ending,
            });
            json!([3, format!("{}/{name}?sig=1", self.address), about])
        };
        Value::from(files.iter().map(file).collect::<Vec<_>>()).to_string()
    }
}

impl Trial {
    fn gallery(&self, who: &str, answer: &str) {
        fs::write(self.dir.join("local/tools/gallery-dl/1").join(who), answer).unwrap();
    }

    /// Whether the account was shown, for each start of gallery-dl.
    fn gallery_runs(&self) -> Vec<bool> {
        let log = self.dir.join("local/tools/gallery-dl/1/runs.jsonl");
        let log = fs::read_to_string(log).unwrap_or_default();
        let run = |line: &str| with_account(&serde_json::from_str(line).unwrap());
        log.lines().map(run).collect()
    }
}

const SHUT: &str = r#"[[-1, {"error": "HttpError", "message": "'401 Unauthorized' for 'x'"}]]"#;

fn in_a_hurry() -> Limits {
    Limits {
        between_posts: Duration::from_millis(50),
        ..Limits::default()
    }
}

#[test]
fn a_post_is_one_row_and_one_entry() {
    let shelf = Shelf::open();
    let settings = json!({"start_at_once": false, "last": {"kind": "Audio", "container": "Mp3"}});
    let mut trial = Trial::with("post", true, settings, in_a_hurry());
    trial.gallery("guest", SHUT);
    trial.gallery(
        "account",
        &shelf.post(&["1.jpg", "2.jpg", "3.mp4", "4.jpg"]),
    );
    let post = trial.add("https://www.instagram.com/p/B0/");
    trial.until(|trial| trial.order.len() == 5 && *trial.state(post) == State::Ready);
    let media = trial.jobs[&post].media.clone().unwrap();
    assert_eq!(media.title, "Warm week");
    assert_eq!(media.author.as_deref(), Some("@wander"));
    let files = trial.order[1..].to_vec();
    // No signed address is on the disk, so after a start the post has to be read again.
    trial.shut_down();
    assert!(
        !trial
            .stored_jobs()
            .iter()
            .any(|job| job.to_string().contains("sig=1"))
    );
    trial.open_again();
    trial.until(|trial| trial.jobs.len() == 5);

    trial.send(Command::Pick(post, files[..3].to_vec()));
    trial.send(Command::Start(post));
    trial.until(|trial| matches!(trial.state(post), State::Saved(_)));
    assert_eq!(
        trial.saved_files(),
        [
            "Warm week 1 [B0].jpg",
            "Warm week 2 [B0].jpg",
            "Warm week 3 [B0].mp4",
        ]
    );
    // Only what was picked is fetched, and each once. The thumbnails come from there too.
    let asked = shelf.asked.lock().unwrap().clone();
    assert!(asked.iter().filter(|name| *name == "3.mp4").count() == 1);
    // The guest, the account, and once more for all files together.
    assert_eq!(trial.gallery_runs(), [false, true, true]);
    trial.until(|trial| trial.history == 1);
    trial.until(|trial| trial.notes.contains(&Note::AllDone(1)));
    trial.send(Command::History(HistoryCommand::DeleteFile(1)));
    trial.until(|trial| trial.deleted == [(1, Deleted::InBin)]);
    assert!(trial.saved_files().is_empty());
}

#[test]
fn an_address_that_is_out_of_date_is_asked_anew() {
    let shelf = Shelf::open();
    let mut trial = Trial::with("old", false, json!({"start_at_once": false}), in_a_hurry());
    trial.gallery("guest", &shelf.post(&["old.jpg"]));
    let job = trial.add("https://www.instagram.com/p/B1/");
    trial.until_state(job, State::Ready);
    trial.gallery("guest", &shelf.post(&["new.jpg"]));
    trial.send(Command::Start(job));
    trial.until_saved(job);
    assert_eq!(trial.saved_files(), ["Warm week [B0].jpg"]);
    assert_eq!(trial.gallery_runs(), [false, false]);

    // What is no picture is not saved as one.
    trial.gallery(
        "guest",
        &shelf
            .post(&["a.html", "b.jpg"])
            .replace("\"html\"", "\"jpg\""),
    );
    let post = trial.add("https://www.instagram.com/p/B2/");
    trial.until_state(post, State::Ready);
    trial.send(Command::Start(post));
    assert!(matches!(trial.until_failed(post), Problem::Other(_)));
    assert_eq!(trial.saved_files().len(), 2);
}

#[test]
fn a_link_without_pictures_goes_to_yt_dlp() {
    let mut trial = Trial::with("no-pictures", false, json!({}), in_a_hurry());
    let clip = r#"[[3, "https://a.example/1.mp4", {"extension": "mp4"}]]"#;
    for (number, answer) in [clip, SHUT].into_iter().enumerate() {
        trial.gallery("guest", answer);
        let job = trial.add(&format!("https://vk.com/wall{number}_2/two"));
        trial.until_saved(job);
    }
    trial.until(|trial| trial.history == 2);
}

/// One answer holds for all files, or the site would be asked for each of them.
#[test]
fn a_post_that_is_gone_is_asked_for_once() {
    let shelf = Shelf::open();
    let mut trial = Trial::with("gone", false, json!({"start_at_once": false}), in_a_hurry());
    trial.gallery("guest", &shelf.post(&["1.jpg", "2.jpg", "3.jpg"]));
    let post = trial.add("https://www.instagram.com/p/B3/");
    trial.until(|trial| trial.order.len() == 4);
    trial.shut_down();
    trial.open_again();
    trial.until(|trial| trial.jobs.len() == 4);
    let gone = r#"[[-1, {"error": "HttpError", "message": "'404 Not Found' for 'x'"}]]"#;
    trial.gallery("guest", gone);
    trial.send(Command::Start(post));
    assert_eq!(trial.until_failed(post), Problem::Gone);
    assert_eq!(trial.gallery_runs().len(), 2);
}

fn open(id: u32) -> Option<OwnedHandle> {
    // SAFETY: the new handle has no other owner.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, false, id).ok()?;
        Some(OwnedHandle::from_raw_handle(handle.0))
    }
}

fn has_ended(program: &OwnedHandle) -> bool {
    // SAFETY: the handle is open.
    unsafe { WaitForSingleObject(HANDLE(program.as_raw_handle()), 0) == WAIT_OBJECT_0 }
}
