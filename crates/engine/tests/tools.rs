use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Cursor, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use blinksave_engine::net::Net;
use blinksave_engine::tools::{CheckResult, Sources, Tool, Tools, Why};
use blinksave_engine::ytdlp::ToolSet;
use sha2::{Digest, Sha256};
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

const YTDLP: &str = "/yt-dlp/yt-dlp/releases";
const FFMPEG: &str = "/yt-dlp/FFmpeg-Builds/releases";
const DENO: &str = "/denoland/deno/releases";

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
        self.asked.lock().unwrap().push((path.clone(), from));

        let page = self.pages.lock().unwrap().get(&path).cloned();
        let (body, end) = match page {
            None => return stream.write_all(b"HTTP/1.1 404 No\r\ncontent-length: 0\r\n\r\n"),
            Some(Page::To(tag)) => {
                let head = "HTTP/1.1 302 Found\r\ncontent-length: 0\r\nconnection: close";
                return write!(stream, "{head}\r\nlocation: {tag}\r\n\r\n");
            }
            Some(Page::File(body)) => (body.clone(), body.len()),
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
        let sums = format!(
            "{}  yt-dlp_win.zip.sig\n{}  yt-dlp_win.zip\n",
            "0".repeat(64),
            sum(&archive)
        );
        let files = [("yt-dlp_win.zip", archive), ("SHA2-256SUMS", sums.into())];
        self.release(YTDLP, tag, files);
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
        let sources = Sources {
            github: self.site.address.clone(),
        };
        // Nobody listens, which must not matter.
        let (events, _) = async_channel::unbounded();
        Tools::open(self.dir.clone(), Arc::new(Net::new()), sources, events)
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

    let broken = zip(&[("yt-dlp.exe", program()), ("broken", vec![])]);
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
