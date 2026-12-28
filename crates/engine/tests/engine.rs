//! The whole engine with a played yt-dlp. Each test works in a temporary folder of its own.

use std::collections::HashMap;
use std::fs;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime};

use async_channel::Receiver;
use blinksave_engine::api::{Backend, Command, Note, Update};
use blinksave_engine::app_update::{AppUpdateState, AppUpdater, Setup};
use blinksave_engine::engine::{Engine, Limits, Options};
use blinksave_engine::net::Net;
use blinksave_engine::paths::Paths;
use blinksave_engine::place::place;
use blinksave_engine::queue::{Job, JobId, SavedFile, State, Step};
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
    app: Vec<AppUpdateState>,
}

impl Trial {
    fn new(name: &str, firefox: bool, settings: Value) -> Trial {
        let name = format!("blinksave-engine-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let mut active = json!({});
        for (tool, folder, programs) in [
            ("ytdlp", "yt-dlp", &["yt-dlp.exe"][..]),
            ("ffmpeg", "ffmpeg", &["ffmpeg.exe", "ffprobe.exe"]),
            ("deno", "deno", &["deno.exe"]),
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

        let engine = start(&dir);
        Trial {
            updates: engine.updates(),
            dir,
            engine,
            jobs: HashMap::new(),
            order: Vec::new(),
            progress: HashMap::new(),
            notes: Vec::new(),
            history: 0,
            app: Vec::new(),
        }
    }

    /// Starts the app again after `shut_down`.
    fn open_again(&mut self) {
        self.engine = start(&self.dir);
        self.updates = self.engine.updates();
        self.jobs.clear();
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
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn start(dir: &Path) -> Engine {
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
        },
        firefox: vec![dir.join("firefox")],
        limits: Limits::default(),
        updater: Some(Arc::new(updater)),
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
fn nothing_is_saved_without_a_file_and_a_good_end() {
    let mut trial = Trial::new("no-file", false, json!({}));
    let hanging = "http://site.test/hang/a";
    let other = trial.add(hanging);
    for link in ["http://site.test/nofile/a", "http://site.test/after/a"] {
        let job = trial.add(link);
        trial.until_failed(job);
    }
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
    assert_eq!(stored[0]["state"], "Paused");
    assert_eq!(stored[1]["state"], json!({"Finishing": "Joining"}));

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
