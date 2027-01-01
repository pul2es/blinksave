use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Cursor, Write};
use std::net::{TcpListener, TcpStream};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::Receiver;
use blinksave_engine::net::Net;
use blinksave_engine::tools::{Channel, CheckResult, Limits, Sources, Tool, ToolEvent, Tools, Why};
use blinksave_engine::ytdlp::ToolSet;
use sha2::{Digest, Sha256};
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

const YTDLP: &str = "/yt-dlp/yt-dlp/releases";
const NIGHTLY: &str = "/yt-dlp/yt-dlp-nightly-builds/releases";
const FFMPEG: &str = "/yt-dlp/FFmpeg-Builds/releases";
const DENO: &str = "/denoland/deno/releases";
const GALLERY: &str = "/mikf/gallery-dl/releases";

const HELD: Duration = Duration::from_secs(1);

/// A made-up GitHub on this computer.
struct Site {
    address: String,
    pages: Mutex<HashMap<String, Page>>,
    /// The path of each request, and from which byte on it was wanted.
    asked: Mutex<Vec<(String, Option<usize>)>>,
}

#[derive(Clone)]
enum Page {
    File(Vec<u8>),
    To(String),
    /// The connection ends after so many bytes, once.
    Cut(Vec<u8>, usize),
    /// Comes in twenty pieces, within about a second.
    Slow(Vec<u8>),
    /// Says that it is this long, and sends a little of it.
    Endless(u64),
}

impl Site {
    fn open() -> Arc<Site> {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a free port");
        let site = Arc::new(Site {
            address: format!("http://{}", listener.local_addr().unwrap()),
            pages: Mutex::default(),
            asked: Mutex::default(),
        });
        let server = site.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                // The other side may go away at any time.
                let _ = server.answer(stream);
            }
        });
        site
    }

    fn answer(&self, mut stream: TcpStream) -> std::io::Result<()> {
        let mut lines = BufReader::new(stream.try_clone()?).lines();
        let first = lines.next().unwrap_or(Ok(String::new()))?;
        let path = first.split(' ').nth(1).unwrap_or_default().to_owned();
        let mut from = None;
        for line in lines {
            let line = line?.to_ascii_lowercase();
            if let Some(range) = line.strip_prefix("range: bytes=") {
                from = range.trim_end_matches('-').parse().ok();
            }
            if line.is_empty() {
                break;
            }
        }
        let page = self.pages.lock().unwrap().get(&path).cloned();
        if first.starts_with("HEAD ") {
            let length = match page {
                Some(Page::File(body) | Page::Cut(body, _) | Page::Slow(body)) => body.len() as u64,
                Some(Page::Endless(length)) => length,
                Some(Page::To(_)) | None => 0,
            };
            let head = "HTTP/1.1 200 OK\r\nconnection: close";
            return write!(stream, "{head}\r\ncontent-length: {length}\r\n\r\n");
        }
        self.asked.lock().unwrap().push((path.clone(), from));
        let (body, end) = match page {
            None => return stream.write_all(b"HTTP/1.1 404 No\r\ncontent-length: 0\r\n\r\n"),
            Some(Page::To(tag)) => {
                let head = "HTTP/1.1 302 Found\r\ncontent-length: 0\r\nconnection: close";
                return write!(stream, "{head}\r\nlocation: {tag}\r\n\r\n");
            }
            Some(Page::File(body)) => (body.clone(), body.len()),
            Some(Page::Slow(body)) => {
                let head = "HTTP/1.1 200 OK\r\nconnection: close";
                write!(stream, "{head}\r\ncontent-length: {}\r\n\r\n", body.len())?;
                for piece in body.chunks(body.len() / 20 + 1) {
                    stream.write_all(piece)?;
                    thread::sleep(Duration::from_millis(50));
                }
                return Ok(());
            }
            Some(Page::Endless(length)) => {
                let head = "HTTP/1.1 200 OK\r\nconnection: close";
                write!(stream, "{head}\r\ncontent-length: {length}\r\n\r\n")?;
                return stream.write_all(&[0; 1000]);
            }
            Some(Page::Cut(body, end)) => {
                self.put(&path, Page::File(body.clone()));
                (body, end)
            }
        };
        let all = body.len();
        let start = from.unwrap_or(0);
        let head = match from {
            Some(from) => format!("206 Part\r\ncontent-range: bytes {from}-{}/{all}", all - 1),
            None => "200 OK".into(),
        };
        let length = all - start;
        write!(
            stream,
            "HTTP/1.1 {head}\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n"
        )?;
        stream.write_all(&body[start..end])
    }

    fn put(&self, path: &str, page: Page) {
        self.pages.lock().unwrap().insert(path.into(), page);
    }

    fn release(&self, releases: &str, tag: &str, files: [(&str, Vec<u8>); 2]) {
        let to = format!("{}{releases}/tag/{tag}", self.address);
        self.put(&format!("{releases}/latest"), Page::To(to));
        for (name, bytes) in files {
            let path = format!("{releases}/download/{tag}/{name}");
            self.put(&path, Page::File(bytes));
        }
    }

    fn ytdlp(&self, tag: &str, archive: Vec<u8>) {
        self.ytdlp_from(YTDLP, tag, archive);
    }

    fn ytdlp_from(&self, releases: &str, tag: &str, archive: Vec<u8>) {
        let sums = format!(
            "{}  yt-dlp_win.zip.sig\n{}  yt-dlp_win.zip\n",
            "0".repeat(64),
            sum(&archive)
        );
        let files = [("yt-dlp_win.zip", archive), ("SHA2-256SUMS", sums.into())];
        self.release(releases, tag, files);
    }

    fn ytdlp_sums(&self, tag: &str, text: &str) {
        let path = format!("{YTDLP}/download/{tag}/SHA2-256SUMS");
        self.put(&path, Page::File(text.into()));
    }

    fn deno(&self, tag: &str, listing: impl FnOnce(&str) -> String) {
        let archive = zip(&[("deno.exe", program())]);
        let listing = listing(&sum(&archive).to_ascii_uppercase());
        let name = "deno-x86_64-pc-windows-msvc.zip";
        let sums = format!("{name}.sha256sum");
        self.release(DENO, tag, [(name, archive), (&sums, listing.into())]);
    }

    /// The first version of all three.
    fn first_versions(&self) {
        self.ytdlp("2026.01.01", good_ytdlp());
        self.deno("v2.9.10", |sum| {
            format!(
                "\r\nAlgorithm : SHA256\r\nHash      : {sum}\r\nPath      : C:\\a\\d.zip\r\n\r\n"
            )
        });
        let top = "ffmpeg-master-latest-win64-gpl-shared";
        let archive = zip(&[
            (&format!("{top}/bin/ffmpeg.exe"), program()),
            (&format!("{top}/bin/ffprobe.exe"), program()),
            (&format!("{top}/lib/avcodec.lib"), b"not needed".into()),
        ]);
        let sums = format!("{}  {top}.zip\n", sum(&archive));
        let name = format!("{top}.zip");
        let files = [(&*name, archive), ("checksums.sha256", sums.into())];
        self.release(FFMPEG, "latest", files);
        let sums = format!("{} *gallery-dl.exe\n", sum(&program()));
        let files = [("gallery-dl.exe", program()), ("SHA256SUMS", sums.into())];
        self.release(GALLERY, "v1.32.23", files);
    }

    fn times_asked(&self, ending: &str) -> usize {
        let asked = self.asked.lock().unwrap();
        asked
            .iter()
            .filter(|(path, _)| path.ends_with(ending))
            .count()
    }
}

struct Trial {
    site: Arc<Site>,
    dir: PathBuf,
}

impl Trial {
    fn new(name: &str) -> Trial {
        let name = format!("blinksave-tools-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let site = Site::open();
        site.first_versions();
        Trial { site, dir }
    }

    fn open(&self) -> Arc<Tools> {
        // Nobody listens, which must not matter.
        self.open_and_listen().0
    }

    fn open_and_listen(&self) -> (Arc<Tools>, Receiver<ToolEvent>) {
        let sources = Sources {
            github: self.site.address.clone(),
            codeberg: self.site.address.clone(),
            youtube: "http://127.0.0.1:9".into(),
            pictures: "http://127.0.0.1:9".into(),
        };
        let limits = Limits {
            held: HELD,
            second_start: Duration::from_millis(100),
        };
        let (events, heard) = async_channel::unbounded();
        let net = Arc::new(Net::new());
        let tools = Tools::open_with(self.dir.clone(), net, sources, events, limits);
        (tools, heard)
    }

    /// The archive of the first yt-dlp takes about a second.
    fn slow_down(&self) {
        let path = format!("{YTDLP}/download/2026.01.01/yt-dlp_win.zip");
        self.site.put(&path, Page::Slow(good_ytdlp()));
    }

    fn open_with_tools(&self) -> (Arc<Tools>, ToolSet) {
        let tools = self.open();
        assert!(tools.lease().is_none());
        assert_eq!(tools.check(Why::Start), CheckResult::Updated);
        let set = lease(&tools);
        (tools, set)
    }

    fn ytdlp(&self, version: &str) -> PathBuf {
        self.dir.join("yt-dlp").join(version).join("yt-dlp.exe")
    }
}

impl Drop for Trial {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn lease(tools: &Tools) -> ToolSet {
    let lease = tools.lease().expect("all three tools");
    for file in [
        &lease.ytdlp,
        &lease.deno,
        &lease.ffmpeg_dir.join("ffmpeg.exe"),
        &lease.ffmpeg_dir.join("ffprobe.exe"),
    ] {
        assert!(file.is_file(), "{}", file.display());
    }
    lease.clone()
}

fn program() -> Vec<u8> {
    fs::read(env!("CARGO_BIN_EXE_engine-test-child")).expect("the helper")
}

fn good_ytdlp() -> Vec<u8> {
    zip(&[
        ("yt-dlp.exe", program()),
        ("_internal/base_library.zip", b"inner".into()),
    ])
}

fn zip(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in files {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn sum(bytes: &[u8]) -> String {
    let hash = Sha256::digest(bytes);
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn failed(result: CheckResult) -> String {
    match result {
        CheckResult::Failed(problem) => problem,
        other => panic!("{other:?}"),
    }
}

fn until(what: &str, is_true: impl Fn() -> bool) {
    let started = Instant::now();
    while !is_true() {
        assert!(started.elapsed() < Duration::from_secs(50), "{what}");
        thread::sleep(Duration::from_millis(10));
    }
}

/// Like a program that lets nobody else at the file.
fn hold(path: &Path) -> fs::File {
    let mut options = fs::OpenOptions::new();
    options.read(true).share_mode(0).open(path).expect("free")
}

fn cut_in_half(file: &Path) {
    let bytes = fs::read(file).unwrap();
    fs::write(file, &bytes[..bytes.len() / 2]).unwrap();
}

#[test]
fn without_the_right_checksum_nothing_changes() {
    let trial = Trial::new("checksum");
    let (tools, first) = trial.open_with_tools();

    trial.site.ytdlp("2026.02.02", good_ytdlp());
    let wrong = format!("{}  yt-dlp_win.zip\n", "a".repeat(64));
    // The right checksum of another file, and no file with checksums at all.
    let other = format!("{}  yt-dlp_win.zip.sig\n", sum(&good_ytdlp()));
    for sums in [Some(wrong), Some(other), None] {
        match sums {
            Some(sums) => trial.site.ytdlp_sums("2026.02.02", &sums),
            None => trial
                .site
                .release(YTDLP, "2026.02.03", [("a", vec![]), ("b", vec![])]),
        }
        let problem = failed(tools.check(Why::Asked));
        assert!(problem.starts_with("Couldn't update yt-dlp: "), "{problem}");
        assert!(problem.contains("checksum"), "{problem}");
        assert_eq!(lease(&tools), first);
        assert!(!trial.ytdlp("2026.02.02").exists());
    }

    trial.site.ytdlp("2026.01.01", good_ytdlp());
    trial.site.deno("v2.10.0", |sum| {
        format!("Hash : {sum}\r\nHash : {}\r\n", "B".repeat(64))
    });
    let problem = failed(tools.check(Why::Asked));
    assert_eq!(problem, "Couldn't update Deno: its checksum is missing");
    assert_eq!(lease(&tools), first);
}

#[test]
fn a_cut_download_goes_on_where_it_stopped() {
    let trial = Trial::new("cut");
    let archive = good_ytdlp();
    let path = format!("{YTDLP}/download/2026.01.01/yt-dlp_win.zip");
    trial.site.put(&path, Page::Cut(archive, 5000));

    trial.open_with_tools();
    let asked = trial.site.asked.lock().unwrap();
    let parts: Vec<_> = asked.iter().filter(|(asked, _)| *asked == path).collect();
    assert_eq!(parts, [&(path.clone(), None), &(path.clone(), Some(5000))]);
}

#[test]
fn a_version_that_does_not_start_is_not_tried_again() {
    let trial = Trial::new("bad");
    let (tools, first) = trial.open_with_tools();

    let broken = zip(&[("yt-dlp.exe", program()), ("code", b"3".into())]);
    let escaping = zip(&[("yt-dlp.exe", program()), ("../../escaped.txt", vec![1])]);
    for (tag, archive) in [("2026.02.02", broken), ("2026.03.03", escaping)] {
        trial.site.ytdlp(tag, archive);
        failed(tools.check(Why::Asked));
        assert_eq!(lease(&tools), first);
        failed(tools.check(Why::Asked));
        // It is remembered after the app was closed, too.
        let tools = trial.open();
        failed(tools.check(Why::Asked));
        assert_eq!(lease(&tools), first);
        let archive = format!("{tag}/yt-dlp_win.zip");
        assert_eq!(trial.site.times_asked(&archive), 1);
        assert!(!trial.ytdlp(tag).exists());
    }
    assert!(!trial.dir.join("escaped.txt").exists());

    trial.site.ytdlp("2026.04.04", good_ytdlp());
    assert_eq!(tools.check(Why::JobFailed), CheckResult::Updated);
    assert_eq!(lease(&tools).ytdlp, trial.ytdlp("2026.04.04"));
}

#[test]
fn a_lease_keeps_its_tools_through_updates() {
    let trial = Trial::new("lease");
    let (tools, first) = trial.open_with_tools();
    let held = tools.lease().expect("a lease");
    let update = |version: &str| {
        trial.site.ytdlp(version, good_ytdlp());
        assert_eq!(tools.check(Why::Timer), CheckResult::Same, "not due yet");
        assert_eq!(tools.check(Why::Asked), CheckResult::Updated);
        assert_eq!(lease(&tools).ytdlp, trial.ytdlp(version));
    };

    update("2026.02.02");
    update("2026.03.03");
    assert_eq!(*held, first);
    assert!(first.ytdlp.is_file());
    assert_eq!(tools.status()[0].tool, Tool::YtDlp);
    assert_eq!(tools.status()[0].version.as_deref(), Some("2026.03.03"));

    drop(held);
    update("2026.04.04");
    assert!(!trial.ytdlp("2026.01.01").exists());
    assert!(!trial.ytdlp("2026.02.02").exists());
    assert!(
        trial.ytdlp("2026.03.03").exists(),
        "the last good one stays"
    );
}

#[test]
fn a_damaged_list_of_versions_comes_back() {
    let trial = Trial::new("damaged");
    let (tools, first) = trial.open_with_tools();
    trial.site.ytdlp("2026.02.02", good_ytdlp());
    assert_eq!(tools.check(Why::Asked), CheckResult::Updated);
    let newest = lease(&tools);
    // Back to the first one, so that the list and the age of the folders tell different things.
    trial.site.ytdlp("2026.01.01", good_ytdlp());
    assert_eq!(tools.check(Why::Asked), CheckResult::Updated);
    assert_eq!(lease(&tools), first);
    drop(tools);
    let list = trial.dir.join("active.json");
    let backup = trial.dir.join("active.json.bak");
    let good = fs::read(&list).unwrap();

    cut_in_half(&list);
    assert_eq!(lease(&trial.open()), first, "from the backup");

    // Only the folders are left to tell which versions there are.
    fs::write(&list, good).unwrap();
    cut_in_half(&list);
    cut_in_half(&backup);
    assert_eq!(lease(&trial.open()), newest, "from the folders");
}

#[test]
fn a_single_failure_bans_no_version() {
    let trial = Trial::new("once");
    let with =
        |name: &str, text: &str| zip(&[("yt-dlp.exe", program()), (name, text.as_bytes().into())]);
    let bad = || fs::read_to_string(trial.dir.join("active.json")).unwrap_or_default();

    // The second takes a file with it each time, the others are Windows' own codes for a missing
    // library and for one that did not begin.
    let vanishing = with("vanishing", "");
    let no_library = with("code", &0xC000_0135_u32.cast_signed().to_string());
    let no_begin = with("code", &0xC000_0142_u32.cast_signed().to_string());
    for (tag, archive) in [("1", vanishing), ("2", no_library), ("3", no_begin)] {
        trial.site.ytdlp(tag, archive);
        failed(trial.open().check(Why::Start));
        assert!(!bad().contains(&format!("\"{tag}\"")), "{}", bad());
    }

    trial.site.ytdlp("4", with("once", ""));
    let tools = trial.open();
    assert_eq!(tools.check(Why::Start), CheckResult::Updated);
    assert_eq!(lease(&tools).ytdlp, trial.ytdlp("4"));
}

#[test]
fn after_close_nothing_comes() {
    let trial = Trial::new("close");
    trial.slow_down();
    let (tools, heard) = trial.open_and_listen();
    tools.keep_current().unwrap();
    heard.recv_blocking().expect("the download has begun");
    tools.close();
    while heard.try_recv().is_ok() {}
    thread::sleep(Duration::from_millis(500));
    assert_eq!(heard.len(), 0);
    // The thread and what it did have ended, although nobody dropped the tools.
    until("the thread ends", || Arc::weak_count(&tools) == 0);
    failed(tools.check(Why::Asked));
    assert_eq!(heard.len(), 0);
}

#[test]
fn a_version_that_lost_a_file_is_not_lent() {
    let trial = Trial::new("lost");
    let (tools, first) = trial.open_with_tools();
    let inner = |version: &str| {
        let folder = trial.dir.join("yt-dlp").join(version);
        folder.join("_internal").join("base_library.zip")
    };

    // There is no other version, so it counts as missing and is fetched anew.
    fs::remove_file(inner("2026.01.01")).unwrap();
    assert!(tools.lease().is_none());
    assert_eq!(tools.status()[0].version, None);
    assert_eq!(tools.check(Why::Timer), CheckResult::Updated);
    let anew = lease(&tools);
    assert_ne!(anew, first);

    // Now there is a last good one, and the newest comes again without a wait.
    trial.site.ytdlp("2026.02.02", good_ytdlp());
    assert_eq!(tools.check(Why::Asked), CheckResult::Updated);
    fs::write(inner("2026.02.02"), "cut").unwrap();
    assert_eq!(lease(&tools), anew);
    assert_eq!(tools.check(Why::Timer), CheckResult::Updated);
    let newest = lease(&tools);
    assert_eq!(newest.ytdlp, trial.ytdlp("2026.02.02~2"));

    // The same for a DLL of ffmpeg while the app is closed.
    let list = trial.dir.join("active.json");
    let ffmpeg = newest.ffmpeg_dir.join("ffprobe.exe");
    drop(tools);
    fs::remove_file(ffmpeg).unwrap();
    let tools = trial.open();
    assert!(tools.lease().is_none());
    assert_eq!(tools.check(Why::Start), CheckResult::Updated);
    lease(&tools);

    // A folder left from before is not used if it has a hole.
    trial.site.ytdlp("2026.03.03", good_ytdlp());
    assert_eq!(tools.check(Why::Asked), CheckResult::Updated);
    trial.site.ytdlp("2026.02.02", good_ytdlp());
    let before = fs::read(&list).unwrap();
    let left = trial.dir.join("yt-dlp").join("2026.02.02");
    fs::create_dir_all(&left).unwrap();
    fs::write(left.join("yt-dlp.exe"), program()).unwrap();
    assert_eq!(tools.check(Why::Asked), CheckResult::Updated);
    assert_ne!(lease(&tools).ytdlp, trial.ytdlp("2026.02.02"));
    assert_ne!(fs::read(&list).unwrap(), before);
}

#[test]
fn a_channel_chosen_during_a_check_counts() {
    let trial = Trial::new("channel");
    trial.slow_down();
    trial.site.ytdlp_from(NIGHTLY, "2026.05.05.1", good_ytdlp());
    let (tools, heard) = trial.open_and_listen();
    tools.keep_current().unwrap();
    heard.recv_blocking().expect("the download has begun");
    tools.set_channel(Channel::Nightly);
    until("the nightly version comes", || {
        tools.status()[0].version.as_deref() == Some("2026.05.05.1")
    });
    tools.close();
}

#[test]
fn a_link_that_waits_ends_the_pause() {
    let trial = Trial::new("now");
    // Deno is not there at first.
    let sums = "deno-x86_64-pc-windows-msvc.zip.sha256sum";
    let path = format!("{DENO}/download/v2.9.10/{sums}");
    let good = trial.site.pages.lock().unwrap().remove(&path).unwrap();
    let tools = trial.open();
    tools.keep_current().unwrap();
    // By itself it would try again after a minute. The first wish comes while the check still
    // runs, the second during the pause.
    until("Deno fails", || trial.site.times_asked(sums) == 1);
    tools.try_now();
    until("Deno fails again", || trial.site.times_asked(sums) == 2);
    until("the others are there", || {
        tools.status()[2].version.is_some()
    });
    thread::sleep(Duration::from_millis(500));
    assert_eq!(trial.site.times_asked(sums), 2);
    trial.site.put(&path, good);
    tools.try_now();
    until("Deno comes", || tools.lease().is_some());
    tools.close();
}

#[test]
fn a_download_without_end_is_refused() {
    let trial = Trial::new("endless");
    let path = format!("{YTDLP}/download/2026.01.01/yt-dlp_win.zip");
    trial.site.put(&path, Page::Endless(600 * 1024 * 1024));
    let problem = failed(trial.open().check(Why::Start));
    assert!(problem.contains("larger"), "{problem}");
    assert_eq!(trial.site.times_asked("2026.01.01/yt-dlp_win.zip"), 1);
    let left = fs::read_dir(trial.dir.join("yt-dlp").join(".download")).unwrap();
    assert_eq!(left.count(), 0);
}

#[test]
fn a_held_list_is_not_written_over() {
    let trial = Trial::new("held");
    let (tools, first) = trial.open_with_tools();
    let list = trial.dir.join("active.json");
    let old = fs::read(&list).unwrap();
    trial.site.ytdlp("2026.02.02", good_ytdlp());
    assert_eq!(tools.check(Why::Asked), CheckResult::Updated);
    let newest = lease(&tools);
    drop(tools);
    // The backup knows only the first version.
    fs::write(trial.dir.join("active.json.bak"), old).unwrap();
    let good = fs::read(&list).unwrap();

    let held = hold(&list);
    let tools = trial.open();
    assert_eq!(lease(&tools), first);
    failed(tools.check(Why::Start));
    assert!(tools.status()[0].problem.is_some());
    drop(held);
    assert_eq!(fs::read(&list).unwrap(), good);
    assert!(newest.ytdlp.is_file());

    assert_eq!(tools.check(Why::Start), CheckResult::Updated);
    assert_eq!(lease(&tools), newest);
    assert_eq!(tools.status()[0].problem, None);
    assert_eq!(trial.site.times_asked("2026.02.02/yt-dlp_win.zip"), 1);
}

#[test]
fn nobody_waits_for_a_held_list() {
    let trial = Trial::new("waits");
    let (tools, _) = trial.open_with_tools();
    trial.site.ytdlp("2026.02.02", good_ytdlp());
    let longest = || {
        let held = hold(&trial.dir.join("active.json"));
        let checking = {
            let tools = tools.clone();
            thread::spawn(move || tools.check(Why::Asked))
        };
        let mut longest = Duration::ZERO;
        while !checking.is_finished() {
            let started = Instant::now();
            assert!(tools.lease().is_some());
            tools.status();
            tools.set_automatic(true);
            longest = longest.max(started.elapsed());
            thread::sleep(Duration::from_millis(5));
        }
        failed(checking.join().unwrap());
        drop(held);
        longest
    };
    // A busy computer can be slow once, but a lock that is held would show each time.
    assert!((0..3).any(|_| longest() < HELD * 3 / 4));
}
