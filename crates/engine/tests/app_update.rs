use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Cursor, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use blinksave_engine::app_update::{AppUpdate, AppUpdater, Setup, UpdateError, verify};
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
        fs::write(dir.join("key.pub"), signer.key()).unwrap();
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
        Command::new(&self.exe)
            .arg("swap")
            .arg(self.dir.join("key.pub"))
            .arg(limit.as_millis().to_string())
            .env("BLINKSAVE_DATA", self.dir.join("data"))
            .spawn()
            .unwrap()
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
    assert!(!updater.is_swapping());
}

#[test]
fn a_new_version_that_signals_stays() {
    let trial = Trial::new("good");
    let mut old = trial.swap("good", Duration::from_secs(30));
    assert_eq!(old.wait().unwrap().code(), Some(0));
    assert_eq!(trial.log(), ["present: swaps", "good: after update"]);
    assert!(is_version(&trial.exe, "good"));
    assert!(is_version(&trial.beside("old.exe"), "present"));
    assert!(!trial.beside("new.exe").exists());

    // A later start of the new version.
    let mut setup = trial.setup.clone();
    setup.present = "0.1.1".into();
    let new = AppUpdater::with(&trial.paths, Arc::new(Net::new()), setup);
    assert!(until(|| {
        new.clean_up(&trial.exe);
        !trial.beside("old.exe").exists()
    }));
    assert_eq!(new.ready(), None);
    assert_eq!(new.check().unwrap(), None);
}

#[test]
fn a_new_version_that_quits_is_taken_back() {
    let trial = Trial::new("quits");
    let mut old = trial.swap("quits", Duration::from_secs(30));
    assert_eq!(old.wait().unwrap().code(), Some(0));
    assert_taken_back(&trial, "quits");
}

#[test]
fn a_new_version_that_hangs_is_taken_back() {
    let trial = Trial::new("hangs");
    let mut old = trial.swap("hangs", Duration::from_secs(3));
    // Meanwhile a second click, or a second start of the app, finds out that it has to leave.
    assert!(until(|| trial
        .log()
        .contains(&"hangs: after update".into())));
    assert!(trial.updater().is_swapping());
    assert!(matches!(
        trial.updater().prepare(&trial.exe),
        Err(UpdateError::Busy)
    ));
    assert_eq!(old.wait().unwrap().code(), Some(0));
    assert_taken_back(&trial, "hangs");
}

fn assert_taken_back(trial: &Trial, version: &str) {
    assert!(until(|| trial.log().len() == 3), "{:?}", trial.log());
    assert_eq!(
        trial.log(),
        [
            "present: swaps".to_owned(),
            format!("{version}: after update"),
            "present: update failed".to_owned()
        ]
    );
    assert!(is_version(&trial.exe, "present"));
    assert!(is_version(&trial.beside("bad.exe"), version));
    let queue = fs::read_to_string(trial.paths.roaming.join("queue.json"));
    assert_eq!(queue.unwrap(), "the queue");
    let (settings, _) = Settings::open(&trial.paths.roaming);
    assert_eq!(settings.bad_app_version.as_deref(), Some("0.1.1"));

    let updater = trial.updater();
    assert!(!updater.is_swapping());
    assert_eq!(updater.ready(), None);
    assert!(matches!(updater.check(), Err(UpdateError::Bad(_))));
}
