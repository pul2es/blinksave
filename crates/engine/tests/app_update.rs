use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Cursor, Write};
use std::net::TcpListener;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use blinksave_engine::app_update::{
    AppUpdate, AppUpdateState, AppUpdater, Next, Setup, Started, UpdateError, settle, verify,
};
use blinksave_engine::net::Net;
use blinksave_engine::paths::Paths;
use blinksave_engine::settings::Settings;
use minisign::{KeyAlgorithm, KeyPair};
use sha2::{Digest, Sha256};
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

struct Signer(KeyPair);

impl Signer {
    fn new() -> Signer {
        Signer(KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap())
    }

    fn key(&self) -> String {
        self.0.pk.to_box().unwrap().into_string()
    }

    fn sign(&self, bytes: &[u8]) -> String {
        let signature = minisign::sign(None, &self.0.sk, bytes, Some("a trial"), None);
        signature.unwrap().into_string()
    }
}

fn manifest(version: &str, zip: &[u8]) -> Vec<u8> {
    let sha256: String = Sha256::digest(zip)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let size = zip.len();
    format!(
        r#"{{"version":"{version}","date":"2026-12-28","notes":"Better","asset":"blinksave-x64.zip",
            "size":{size},"sha256":"{sha256}","later":true}}"#
    )
    .into_bytes()
}

#[test]
fn only_a_newer_signed_manifest_is_taken() {
    let signer = Signer::new();
    let key = signer.key();
    let good = manifest("0.10.0", b"zip");
    let signature = signer.sign(&good);

    let found = verify(&good, &signature, &key, "0.9.9").unwrap();
    assert_eq!((&*found.version, &*found.notes), ("0.10.0", "Better"));

    for present in ["0.10.0", "0.10.1", "1.0.0"] {
        let refused = verify(&good, &signature, &key, present);
        assert!(matches!(refused, Err(UpdateError::NotNewer)), "{present}");
    }
    let changed = manifest("0.11.0", b"zip");
    let refused = verify(&changed, &signature, &key, "0.9.9");
    assert!(matches!(refused, Err(UpdateError::Signature)));
    let refused = verify(&good, &signature, &Signer::new().key(), "0.9.9");
    assert!(matches!(refused, Err(UpdateError::Signature)));
}

type Pages = Arc<Mutex<HashMap<String, Vec<u8>>>>;

/// Made-up releases on this computer. Returns their address.
fn site(pages: Pages) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let first = lines.next().unwrap().unwrap();
            while lines.next().is_some_and(|line| !line.unwrap().is_empty()) {}
            let page = first.split(' ').nth(1).unwrap();
            let page = pages.lock().unwrap().get(page).cloned();
            let status = page.as_ref().map_or("404 No", |_| "200 OK");
            let body = page.unwrap_or_default();
            let length = body.len();
            let head =
                format!("HTTP/1.1 {status}\r\ncontent-length: {length}\r\nconnection: close\r\n");
            // The other side may go away at any time.
            let _ = stream.write_all(&[head.as_bytes(), b"\r\n", &body].concat());
        }
    });
    address
}

/// A program folder and the data of the app, all in a temporary place.
struct Trial {
    dir: PathBuf,
    exe: PathBuf,
    paths: Paths,
    signer: Signer,
    pages: Pages,
    setup: Setup,
}

impl Trial {
    fn new(name: &str) -> Trial {
        let name = format!("blinksave-update-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&dir);
        let paths = Paths {
            roaming: dir.join("data/roaming"),
            local: dir.join("data/local"),
        };
        let exe = dir.join("program/blinksave.exe");
        for folder in [&paths.roaming, &paths.local, exe.parent().unwrap()] {
            fs::create_dir_all(folder).unwrap();
        }
        fs::write(&exe, program("present")).unwrap();
        fs::write(paths.roaming.join("queue.json"), "the queue").unwrap();
        let signer = Signer::new();
        fs::write(paths.local.join("key.pub"), signer.key()).unwrap();
        let pages = Pages::default();
        let setup = Setup {
            releases: site(pages.clone()),
            key: signer.key(),
            present: "0.1.0".into(),
            start: Duration::from_secs(30),
            held: Duration::from_millis(200),
        };
        Trial {
            dir,
            exe,
            paths,
            signer,
            pages,
            setup,
        }
    }

    fn updater(&self) -> AppUpdater {
        AppUpdater::with(&self.paths, Arc::new(Net::new()), self.setup.clone())
    }

    /// Puts version 0.1.1 on the site. `named` is the file that the manifest describes.
    fn release(&self, zip: Vec<u8>, named: &[u8]) {
        let manifest = manifest("0.1.1", named);
        let signature = self.signer.sign(&manifest);
        let mut pages = self.pages.lock().unwrap();
        let latest = "/latest/download/latest.json";
        pages.insert(latest.into(), manifest);
        pages.insert(format!("{latest}.minisig"), signature.into());
        pages.insert("/download/v0.1.1/blinksave-x64.zip".into(), zip);
    }

    /// Fetches a version, and lets the running program put it in.
    fn swap(&self, version: &str, limit: Duration) -> Child {
        let zip = zip(&program(version));
        self.release(zip.clone(), &zip);
        assert_eq!(self.updater().check().unwrap(), Some(update()));
        self.start(&self.exe, &["swap", &limit.as_millis().to_string()])
    }

    fn start(&self, program: &Path, args: &[&str]) -> Child {
        let mut command = Command::new(program);
        command
            .args(args)
            .env("BLINKSAVE_DATA", self.dir.join("data"));
        command.spawn().unwrap()
    }

    /// Starts a program and returns what it and those that it starts say, up to the one that
    /// works.
    fn click(&self, program: &Path) -> Vec<String> {
        let before = self.log().len();
        self.start(program, &[]).wait().unwrap();
        let said = || self.log().split_off(before);
        let works = || said().last().is_some_and(|last| last.ends_with(": works"));
        assert!(until(works), "{:?}", said());
        said()
    }

    fn queue(&self) -> String {
        fs::read_to_string(self.paths.roaming.join("queue.json")).unwrap()
    }

    fn wait_for(&self, line: &str) {
        let said = || self.log().iter().any(|said| said == line);
        assert!(until(said), "{:?}", self.log());
    }

    fn log(&self) -> Vec<String> {
        let log = fs::read_to_string(self.paths.local.join("log.txt")).unwrap_or_default();
        log.lines().map(str::to_owned).collect()
    }

    fn beside(&self, ending: &str) -> PathBuf {
        self.exe.with_extension(ending)
    }
}

impl Drop for Trial {
    fn drop(&mut self) {
        // A program that has just ended holds its file for a moment.
        until(|| fs::remove_dir_all(&self.dir).is_ok() || !self.dir.exists());
    }
}

fn update() -> AppUpdate {
    AppUpdate {
        version: "0.1.1".into(),
        notes: "Better".into(),
    }
}

/// Windows does not mind what stands behind the end of a program.
fn program(version: &str) -> Vec<u8> {
    let mut program = fs::read(env!("CARGO_BIN_EXE_engine-test-app")).unwrap();
    program.extend(format!("{:#>40}", format!("#{version}")).bytes());
    program
}

fn is_version(file: &Path, version: &str) -> bool {
    fs::read(file).is_ok_and(|program| program.ends_with(format!("#{version}").as_bytes()))
}

fn zip(program: &[u8]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("blinksave.exe", SimpleFileOptions::default())
        .unwrap();
    zip.write_all(program).unwrap();
    zip.finish().unwrap().into_inner()
}

fn until(done: impl Fn() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(20) {
        if done() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    false
}

#[test]
fn a_download_is_ready_only_if_it_is_the_right_one() {
    let trial = Trial::new("download");
    let updater = trial.updater();
    assert_eq!(updater.check().unwrap(), None, "nothing is released yet");

    let good = zip(b"program");
    let mut wrong = good.clone();
    wrong[40] ^= 1;
    trial.release(wrong, &good);
    assert!(matches!(updater.check(), Err(UpdateError::Mismatch)));
    assert_eq!(updater.ready(), None);

    trial.release(good.clone(), &good);
    assert_eq!(updater.check().unwrap(), Some(update()));
    assert_eq!(trial.updater().ready(), Some(update()));

    // Changed on this computer afterwards, with the same size.
    let updates = fs::read_dir(trial.paths.local.join("updates")).unwrap();
    let mut updates = updates.map(|entry| entry.unwrap().path());
    let staged = updates.find(|path| path.extension().is_some_and(|kind| kind == "zip"));
    let mut bytes = good.clone();
    bytes[40] ^= 1;
    fs::write(staged.unwrap(), bytes).unwrap();
    assert!(matches!(
        updater.prepare(&trial.exe),
        Err(UpdateError::Mismatch)
    ));
    assert!(is_version(&trial.exe, "present"));

    // The new program cannot be written beside the old one.
    updater.check().unwrap();
    fs::create_dir(trial.beside("new.exe")).unwrap();
    assert!(matches!(
        updater.prepare(&trial.exe),
        Err(UpdateError::File(_))
    ));
}

#[test]
fn a_new_version_that_signals_stays() {
    let trial = Trial::new("good");
    let mut old = trial.swap("good", Duration::from_secs(30));
    assert_eq!(old.wait().unwrap().code(), Some(0));
    trial.wait_for("good: works");
    assert_eq!(
        trial.log(),
        ["present: swaps", "good: after update", "good: works"]
    );
    assert!(is_version(&trial.exe, "good"));
    assert!(is_version(&trial.beside("old.exe"), "present"));
    assert!(!trial.beside("new.exe").exists());

    assert_eq!(trial.click(&trial.exe), ["good: started", "good: works"]);
    assert!(!trial.beside("old.exe").exists());
    let mut setup = trial.setup.clone();
    setup.present = "0.1.1".into();
    let new = AppUpdater::with(&trial.paths, Arc::new(Net::new()), setup);
    assert_eq!(new.ready(), None);
    assert_eq!(new.check().unwrap(), None);
}

#[test]
fn a_new_version_that_quits_is_taken_back() {
    let trial = Trial::new("quits");
    let mut old = trial.swap("quits", Duration::from_secs(30));
    assert_eq!(old.wait().unwrap().code(), Some(0));
    trial.wait_for("present: works");
    assert_taken_back(&trial);
}

#[test]
fn a_new_version_that_hangs_is_taken_back() {
    let trial = Trial::new("hangs");
    let mut old = trial.swap("hangs", Duration::from_secs(2));
    // Meanwhile a second click, or a second start of the app, finds out that it has to leave.
    trial.wait_for("hangs: hangs");
    let second = settle(&trial.paths, &trial.exe, &Started::Normally, &trial.setup);
    assert_eq!(second, Next::Leave);
    assert!(matches!(
        trial.updater().prepare(&trial.exe),
        Err(UpdateError::Busy)
    ));
    assert_eq!(old.wait().unwrap().code(), Some(0));
    trial.wait_for("present: works");
    assert_taken_back(&trial);
}

#[test]
fn a_swap_that_was_cut_off_is_taken_back_at_the_next_start() {
    let trial = Trial::new("cut");
    let mut old = trial.swap("hangs", Duration::from_secs(60));
    trial.wait_for("hangs: hangs");
    old.kill().unwrap();
    old.wait().unwrap();
    let hangs = fs::read_to_string(trial.paths.local.join("hangs.txt")).unwrap();
    let ended = Command::new("taskkill")
        .args(["/F", "/PID", &hangs])
        .output();
    assert!(ended.unwrap().status.success());
    assert!(is_version(&trial.exe, "hangs"));

    assert_eq!(
        trial.click(&trial.exe),
        ["hangs: started", "present: update failed", "present: works"]
    );
    assert_taken_back(&trial);
}

#[test]
fn a_way_back_that_was_cut_off_does_not_bring_the_bad_version_again() {
    let trial = Trial::new("way-back");
    let bad = zip(&program("quits"));
    trial.release(bad.clone(), &bad);
    assert_eq!(trial.updater().check().unwrap(), Some(update()));
    // The old program is in its place already, and the app was killed right after that.
    let note = serde_json::json!({ "version": "0.1.1", "exe": trial.exe, "failed": true });
    let updates = trial.paths.local.join("updates");
    fs::write(updates.join("unconfirmed.json"), note.to_string()).unwrap();

    let next = settle(&trial.paths, &trial.exe, &Started::Normally, &trial.setup);
    assert_eq!(next, Next::GoOn);
    assert_eq!(trial.updater().ready(), None);
    assert_taken_back(&trial);
}

#[test]
fn a_program_that_could_not_be_renamed_back_is_put_back_later() {
    // By the shortcut, which leads to the bad version, and by the spare copy itself.
    for by_spare in [false, true] {
        let trial = Trial::new(&format!("held-{by_spare}"));
        let spare = trial.beside("old.exe");
        let queue = trial.paths.roaming.join("queue.json");
        let mut old = trial.swap("hangs", Duration::from_secs(1));
        trial.wait_for("hangs: hangs");
        let holder = hold(&trial.exe, 1);
        assert_eq!(old.wait().unwrap().code(), Some(0));
        // The old version works all the same, and keeps what it needs.
        trial.wait_for("present: works");
        assert!(is_version(&trial.exe, "hangs"));
        assert!(is_version(&spare, "present"));
        assert_eq!(trial.queue(), "the queue");
        fs::write(&queue, "a later queue").unwrap();

        drop(holder);
        let (program, first) = if by_spare {
            (&spare, "present: started")
        } else {
            (&trial.exe, "hangs: started")
        };
        assert_eq!(
            trial.click(program),
            [first, "present: update failed", "present: works"]
        );
        assert_eq!(trial.queue(), "a later queue");
        fs::write(&queue, "the queue").unwrap();
        assert_taken_back(&trial);
    }
}

#[test]
fn a_state_file_that_was_held_comes_back_at_the_next_start() {
    let trial = Trial::new("state");
    let mut old = trial.swap("hangs", Duration::from_secs(1));
    trial.wait_for("hangs: hangs");
    let holder = hold(&trial.paths.roaming.join("queue.json"), 0);
    assert_eq!(old.wait().unwrap().code(), Some(0));
    trial.wait_for("present: works");
    drop(holder);
    assert_eq!(trial.queue(), "nonsense");
    assert_eq!(
        trial.click(&trial.exe),
        ["present: started", "present: works"]
    );
    assert_taken_back(&trial);
}

/// As an antivirus does. `share` is what others may do meanwhile: 0 nothing, 1 read.
fn hold(file: &Path, share: u32) -> File {
    let mut options = OpenOptions::new();
    options.read(true).share_mode(share).open(file).unwrap()
}

fn assert_taken_back(trial: &Trial) {
    assert!(is_version(&trial.exe, "present"));
    assert_eq!(trial.queue(), "the queue");
    let (settings, _) = Settings::open(&trial.paths.roaming);
    assert_eq!(settings.bad_app_version.as_deref(), Some("0.1.1"));

    // It is over: from now on the app starts as ever.
    assert_eq!(
        trial.click(&trial.exe),
        ["present: started", "present: works"]
    );
    for ending in ["old.exe", "new.exe", "bad.exe"] {
        assert!(!trial.beside(ending).exists(), "{ending} is left");
    }

    // Only the user can bring the bad version back.
    let updater = Arc::new(trial.updater());
    assert_eq!(updater.ready(), None);
    assert_eq!(updater.check().unwrap(), None);
    let (tell, told) = mpsc::channel();
    let tell = move |state| {
        // Nobody listens any more after the end.
        let _ = tell.send(state);
    };
    updater.keep_current(true, tell).unwrap();
    let next = || told.recv_timeout(Duration::from_secs(20)).unwrap();
    assert_eq!(next(), AppUpdateState::DidNotStart("0.1.1".into()));
    updater.ask();
    let mut state = next();
    while let AppUpdateState::Downloading { .. } = state {
        state = next();
    }
    assert_eq!(state, AppUpdateState::Ready(update()));
    updater.close();
}
