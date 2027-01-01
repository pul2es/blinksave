//! Plays yt-dlp, and ffmpeg under that name, for the tests of the engine. The address says which
//! script is played: "http://site.test/<script>/<name>" or "https://youtube.com/watch?v=<script>".
//! Each start leaves a line in `runs.jsonl` beside the program.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{self, exit};
use std::thread::sleep;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.last().is_some_and(|arg| arg.ends_with("-version")) {
        return;
    }
    let this = std::env::current_exe().expect("own path");
    if this.file_stem().is_some_and(|name| name == "ffmpeg") {
        return ffmpeg(&args, &this.with_file_name("runs.txt"));
    }
    if this.file_stem().is_some_and(|name| name == "ffprobe") {
        return ffprobe(&args);
    }
    if this.file_stem().is_some_and(|name| name == "gallery-dl") {
        return gallery(&args, &this);
    }
    let run = Run::new(args, this.with_file_name("runs.jsonl"));
    run.log("start");
    if run.has("-J") {
        run.probe();
    } else {
        run.download();
    }
    run.end(0);
}

/// Answers with what the test has put beside it, for a guest and for an account.
fn gallery(args: &[String], this: &Path) {
    let has_account = args.iter().any(|arg| arg == "--cookies-from-browser");
    let line = json!({"url": args[args.len() - 1], "args": args});
    let log = this.with_file_name("runs.jsonl");
    let mut log = OpenOptions::new().create(true).append(true).open(log);
    let log = log.as_mut().expect("a log");
    log.write_all(format!("{line}\n").as_bytes())
        .expect("a line");
    let name = if has_account { "account" } else { "guest" };
    let answer = fs::read_to_string(this.with_file_name(name)).expect("an answer");
    println!("{answer}");
}

/// "-nostdin -y [...] -i <from> -c copy [-vn] <to>", or what prepares a file for editing.
fn ffmpeg(args: &[String], log: &Path) {
    let has = |arg: &str| args.iter().any(|other| other == arg);
    if has("lavfi") {
        // Only the card of NVIDIA is there.
        exit(i32::from(!has("h264_nvenc")));
    }
    assert_eq!(args[..2], ["-nostdin", "-y"]);
    let from = args.iter().position(|arg| arg == "-i").expect("a file") + 1;
    let (from, to) = (&args[from], &args[args.len() - 1]);
    if has("-progress") {
        return prepare(&fs::read_to_string(from).expect("a text"), args, to, log);
    }
    if has("-vn") {
        fs::write(to, "sound").expect("a sound");
        return;
    }
    fs::copy(from, to).expect("a copy");
}

/// The last word of the file says how it goes.
fn prepare(file: &str, args: &[String], to: &str, log: &Path) {
    let codec = args.iter().position(|arg| arg == "-c:v");
    let codec = codec.map_or("sound", |at| &args[at + 1]);
    let mut log = OpenOptions::new().create(true).append(true).open(log);
    let log = log.as_mut().expect("a log");
    log.write_all(format!("{file}: {codec}\n").as_bytes())
        .expect("a line");
    fs::write(to, "half").expect("a file");
    println!("out_time_us=N/A\nprogress=continue\nout_time_us=5000000\nprogress=continue");
    let again = Path::new(to).with_file_name("again");
    let is_first = !again.exists();
    match file.rsplit(' ').next().unwrap_or_default() {
        "slow" => sleep(Duration::from_secs(60)),
        "once" if is_first => {
            fs::write(again, "").expect("a file");
            sleep(Duration::from_secs(60));
        }
        "bad" => exit(1),
        "card" if codec == "h264_nvenc" => {
            eprintln!("[h264_nvenc @ 0000022678b36940] OpenEncodeSessionEx failed: out of memory");
            exit(1);
        }
        _ => {}
    }
    let made = match file {
        "vp9 short" => "film short",
        "sound" => "wav",
        _ => "film",
    };
    fs::write(to, made).expect("a file");
}

/// What is asked about a file for editing. It has 10 seconds.
fn look_into(file: &str, args: &[String]) {
    let is_sound = ["sound", "wav"].contains(&file);
    if args.iter().any(|arg| arg.starts_with("packet=")) {
        let frames = if file == "film short" { 125 } else { 250 };
        for frame in 0..frames {
            let at = f64::from(frame) / 25.0;
            println!("0,{at:.6},{at:.6},0.040000,K__");
        }
        return;
    }
    let (kind, codec) = match file {
        "sound" => ("matroska,webm", "aac"),
        "wav" => ("wav", "pcm_s16le"),
        _ if file.starts_with("vp9") => ("matroska,webm", "vp9"),
        _ => ("mov,mp4,m4a", "h264"),
    };
    let stream = json!({
        "index": 0, "codec_type": if is_sound { "audio" } else { "video" }, "codec_name": codec,
        "pix_fmt": "yuv420p", "width": 1920, "height": 1080, "r_frame_rate": "25/1",
    });
    println!(
        "{}",
        json!({"streams": [stream], "format": {"format_name": kind}})
    );
}

/// The content of a file says what it is.
fn ffprobe(args: &[String]) {
    let file = fs::read_to_string(&args[args.len() - 1]).expect("a text");
    if file == "hotel" || file.starts_with('<') {
        exit(1);
    }
    if args
        .iter()
        .any(|arg| arg.contains("pix_fmt") || arg.ends_with("flags"))
    {
        return look_into(&file, args);
    }
    // "uneven N": the sound ends there, and the picture goes on.
    let sound = file.strip_prefix("uneven ");
    if args.iter().any(|arg| arg.starts_with("packet=")) {
        let end = file.strip_prefix("seconds ").unwrap_or("99.6");
        let end = end.trim_end_matches(" cut");
        println!("0,{end},0.0");
        if let Some(sound) = sound.filter(|_| !args.iter().any(|arg| arg == "-read_intervals")) {
            println!("1,{sound},0.0");
        }
        return;
    }
    let seconds = file.strip_prefix("seconds ").unwrap_or("99.6");
    if file.ends_with("cut") && args.iter().any(|arg| arg == "-count_packets") {
        eprintln!("File ended prematurely");
    }
    let seconds = seconds.trim_end_matches(" cut");
    let mut streams = vec![json!({
        "index": 0, "codec_type": "video", "codec_name": "h264", "width": 1920, "height": 804,
    })];
    if sound.is_some() {
        streams.push(json!({"index": 1, "codec_type": "audio", "codec_name": "aac"}));
    }
    println!(
        "{}",
        json!({
            "streams": streams,
            "format": {"format_name": "mov,mp4,m4a", "duration": seconds},
        })
    );
}

struct Run {
    args: Vec<String>,
    log: PathBuf,
    url: String,
    script: String,
    dir: PathBuf,
}

impl Run {
    fn new(args: Vec<String>, log: PathBuf) -> Run {
        let mut url = args.last().expect("an address").clone();
        if args.ends_with(&["--load-info-json".into(), "-".into()]) {
            let reading: Value = serde_json::from_reader(std::io::stdin()).expect("a reading");
            url = reading["webpage_url"].as_str().expect("a page").to_owned();
        }
        let script = match url.split_once("watch?v=") {
            Some((_, script)) => script.to_owned(),
            None => url.split('/').nth(3).unwrap_or_default().to_owned(),
        };
        let dir = args.iter().find_map(|arg| arg.strip_prefix("home:"));
        let dir = PathBuf::from(dir.unwrap_or_default());
        Run {
            args,
            log,
            url,
            script,
            dir,
        }
    }

    fn has(&self, arg: &str) -> bool {
        self.args.iter().any(|other| other == arg)
    }

    fn log(&self, what: &str) {
        let files = fs::read_dir(&self.dir).into_iter().flatten().flatten();
        let files: Vec<String> = files
            .filter(|file| file.path().is_file())
            .map(|file| file.file_name().to_string_lossy().into_owned())
            .collect();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let line = json!({
            "what": what,
            "pid": process::id(),
            "url": self.url,
            "args": self.args,
            "files": files,
            "at": now.as_millis() as u64,
        });
        let mut log = OpenOptions::new();
        let mut log = log.create(true).append(true).open(&self.log).unwrap();
        log.write_all(format!("{line}\n").as_bytes()).unwrap();
    }

    fn end(&self, code: i32) -> ! {
        self.log("end");
        exit(code)
    }

    fn fail(&self, error: &str) -> ! {
        eprintln!("ERROR: {error}");
        self.end(1)
    }

    fn sign_in(&self) {
        let account = self.has("--cookies-from-browser");
        let open = match self.script.as_str() {
            "account" | "account2" => account,
            "closed" => false,
            "odd" => self.fail("[site] x1: The cat sits on it"),
            _ => true,
        };
        if account {
            // Long enough for two of them to meet.
            sleep(Duration::from_millis(100));
        }
        if !open {
            self.fail("[site] x1: Sign in to confirm you're not a bot. Use --cookies-from-browser");
        }
    }

    fn probe(&self) {
        self.sign_in();
        if self.script == "dead" {
            self.fail(
                "[generic] Unable to download webpage: HTTP Error 500: Internal Server Error",
            );
        }
        let mut answer = json!({
            "id": "x1",
            "title": "One title",
            "webpage_url": self.url,
            "webpage_url_domain": "site.test",
            "is_live": self.script == "live",
            "duration": 100,
            "subtitles": {"en": []},
        });
        // "list" alone holds ordinary videos, "listhidden" those that play "hidden".
        if let Some(inner) = self.script.strip_prefix("list") {
            let inner = if inner.is_empty() { "two" } else { inner };
            let video = |n: u32| {
                let url = format!("http://site.test/{inner}/{n}");
                json!({"_type": "url", "url": url, "title": format!("Video {n}")})
            };
            // The last word of the address says how many.
            let count = self.url.rsplit('/').next().unwrap().parse().unwrap();
            answer["_type"] = "playlist".into();
            answer["entries"] = (1..=count).map(video).collect::<Vec<Value>>().into();
        }
        if self.script.starts_with("quick") {
            let is_quick = self.has("--extractor-args");
            if is_quick && self.script == "quickwarns1" {
                eprintln!("WARNING: [youtube] x1: some (or all) formats may be missing");
                self.hang();
            }
            let height = if is_quick { 1080 } else { 2160 };
            answer["formats"] = json!([{
                "vcodec": "avc1", "acodec": "mp4a", "ext": "mp4", "protocol": "https",
                "width": height * 16 / 9, "height": height,
            }]);
        }
        println!("{answer}");
    }

    fn formats(&self, id: &str, parts: &[u64]) {
        let video = json!({"id": "x1", "title": "One title", "format_id": id});
        let parts: Vec<Value> = parts
            .iter()
            .map(|n| json!({"filesize_approx": n}))
            .collect();
        println!("@@META {}", json!([video, parts]));
    }

    fn progress(&self, file: &str, done: u64, total: u64) {
        let status = if done == total {
            "finished"
        } else {
            "downloading"
        };
        let line = json!({
            "status": status,
            "downloaded_bytes": done,
            "total_bytes": total,
            "speed": 1000.0,
            "filename": self.dir.join(file),
        });
        println!("@@DL {line}");
    }

    fn post(&self, name: &str) {
        eprintln!(
            "@@PP {}",
            json!({"status": "started", "postprocessor": name})
        );
    }

    fn write(&self, name: &str, bytes: &str) -> PathBuf {
        let path = self.dir.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    fn done(&self, file: &Path) {
        println!("@@DONE {}", json!(file));
    }

    fn hang(&self) -> ! {
        sleep(Duration::from_secs(60));
        exit(9)
    }

    fn download(&self) {
        self.sign_in();
        match self.script.as_str() {
            "hang" => {
                self.formats("22", &[1000]);
                self.write("media.22.mp4.part", "half");
                self.progress("media.22.mp4", 500, 1000);
                self.hang();
            }
            // The addresses of the reading do not hold any more.
            "quickstale1" if self.has("--load-info-json") => {
                self.formats("22", &[1000]);
                self.write("media.22.mp4.part", "half");
                self.fail("unable to download video data: HTTP Error 403: Forbidden")
            }
            "network" => self.fail("Unable to download webpage: getaddrinfo failed"),
            "nofile" => {}
            "picture" => {
                self.formats("0", &[4]);
                let file = self.write("media.0.svg", "<svg>");
                self.done(&file);
            }
            "after" => {
                self.formats("22", &[4]);
                let file = self.write("media.22.mp4", "film");
                self.done(&file);
                self.fail("Postprocessing: something went wrong");
            }
            // The first time something else comes than the video.
            "hotel" => {
                let again = self.dir.with_extension("again");
                let film = if again.exists() { "film" } else { &self.script };
                self.formats("22", &[4]);
                let file = self.write("media.22.mp4", film);
                fs::write(again, "").unwrap();
                self.done(&file);
            }
            // Shorter than said, each time as it stands here, then always the last one.
            "wrong" | "outage" | "broken" => {
                let lengths: &[&str] = match &*self.script {
                    "wrong" => &["30.5"],
                    "outage" => &["30.5", "44.5", "44.6"],
                    _ => &["30.5 cut"],
                };
                let count = self.dir.with_extension("count");
                let before = fs::read_to_string(&count).map_or(0, |count| count.len());
                fs::write(&count, "x".repeat(before + 1)).unwrap();
                let length = lengths[before.min(lengths.len() - 1)];
                self.formats("22", &[4]);
                let file = self.write("media.22.mp4", &format!("seconds {length}"));
                self.done(&file);
            }
            // The sound is shorter, always or at another place each time.
            "uneven" | "holes" => {
                let count = self.dir.with_extension("count");
                let before = fs::read_to_string(&count).map_or(0, |count| count.len());
                fs::write(&count, "x".repeat(before + 1)).unwrap();
                let end = if self.script == "holes" {
                    40 + 5 * before
                } else {
                    40
                };
                self.formats("22", &[4]);
                let file = self.write("media.22.mp4", &format!("uneven {end}"));
                self.done(&file);
            }
            // The last word of the address says how it can be prepared.
            "edit" => {
                self.formats("22", &[8]);
                self.progress("media.22.webm", 8, 8);
                let how = self.url.rsplit('/').next().unwrap();
                let file = self.write("media.22.webm", &format!("vp9 {how}"));
                self.done(&file);
            }
            "unnamed" => {
                self.formats("22", &[4]);
                let file = self.write("media.22.unknown_video", "film");
                self.done(&file);
            }
            // The first time the second of three pieces is a page.
            "page" => {
                self.formats("22", &[12]);
                for n in 1..=3 {
                    let name = format!("media.22.mp4.part-Frag{n}");
                    if !self.dir.join(&name).exists() {
                        let again = self.dir.with_extension("again").exists();
                        let is_page = n == 2 && !again;
                        self.write(&name, if is_page { "<html>sign in" } else { "film" });
                    }
                }
                fs::write(self.dir.with_extension("again"), "").unwrap();
                let file = self.write("media.22.mp4", "film");
                self.progress("media.22.mp4", 12, 12);
                sleep(Duration::from_millis(300));
                self.done(&file);
            }
            "short" => {
                self.formats("22", &[1000]);
                self.write("media.22.mp4.part", "half");
                self.fail("unable to download video data: 4 bytes read, 996 more expected");
            }
            "convert" => self.convert(),
            // Live, but its playlist does not say so.
            "hidden" if !self.has("b[protocol^=m3u8]/b[protocol!^=rtmp]") => {
                println!("@@LIVE true");
                self.write("media.22.mp4.part", "not to be cut");
                self.hang();
            }
            "live" | "hidden" => {
                self.formats("91", &[]);
                self.write("media.91.mp4.part", "recorded");
                self.hang();
            }
            "subs" | "quicksubs_1" if self.has("--write-subs") => {
                self.fail("Unable to download video subtitles for 'en': HTTP Error 429")
            }
            _ => self.two_parts(),
        }
    }

    fn two_parts(&self) {
        self.formats("137+140", &[1000, 100]);
        for done in [250, 500, 1000] {
            self.progress("media.137+140.f137.mp4", done, 1000);
            sleep(Duration::from_millis(110));
        }
        for done in [10, 100] {
            self.progress("media.137+140.f140.m4a", done, 100);
            sleep(Duration::from_millis(110));
        }
        self.post("Merger");
        let file = self.write("media.137+140.mp4", "film");
        self.done(&file);
    }

    /// The first time it is caught in the middle of the conversion.
    fn convert(&self) {
        let is_first = !self.dir.join("media.251.webm").exists();
        self.formats("251", &[4]);
        self.write("media.251.webm", "song");
        self.progress("media.251.webm", 4, 4);
        self.post("ExtractAudio");
        if is_first {
            self.write("media.251.mp3", "so");
            self.write("media.251.temp.mp3", "s");
            self.hang();
        }
        let file = self.write("media.251.mp3", "song");
        self.done(&file);
    }
}
