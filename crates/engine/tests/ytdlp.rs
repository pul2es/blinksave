use std::ffi::{OsStr, OsString};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use blinksave_engine::process::{Child, Line};
use blinksave_engine::ytdlp::{
    Choice, Container, DownloadSpec, Event, Kind, Media, Problem, Progress, SignIn, SubChoice,
    ToolSet, classify, download_args, read_line,
};
use serde_json::json;
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};

const LONG: Duration = Duration::from_secs(20);

fn helper(what: &str) -> (Child, mpsc::Receiver<String>) {
    let (send, lines) = mpsc::channel();
    let exe = Path::new(env!("CARGO_BIN_EXE_engine-test-child"));
    let child = Child::start(exe, &[OsString::from(what)], &[], move |line| {
        if let Line::Out(text) = line {
            let _ = send.send(text);
        }
    });
    (child.expect("the helper starts"), lines)
}

/// Holds the process by a handle, so that its number cannot pass to another one.
struct Watched(OwnedHandle);

impl Watched {
    fn open(id: &str) -> Watched {
        let id = id.parse().expect("a process id");
        // SAFETY: the new handle has no other owner.
        unsafe {
            let handle = OpenProcess(PROCESS_SYNCHRONIZE, false, id).expect("it runs");
            Watched(OwnedHandle::from_raw_handle(handle.0))
        }
    }

    fn is_alive(&self) -> bool {
        // SAFETY: the handle is open.
        let state = unsafe { WaitForSingleObject(HANDLE(self.0.as_raw_handle()), 0) };
        assert!(state == WAIT_OBJECT_0 || state == WAIT_TIMEOUT);
        state == WAIT_TIMEOUT
    }
}

#[test]
fn stop_ends_the_program_and_its_own_child() {
    let (child, lines) = helper("parent");
    let next = || Watched::open(&lines.recv_timeout(LONG).expect("a process id"));
    let (parent, grandchild) = (next(), next());
    assert!(parent.is_alive() && grandchild.is_alive());
    assert_eq!(child.wait(Duration::from_millis(20)), None);

    child.stop();
    assert!(!parent.is_alive());
    assert!(!grandchild.is_alive());
}

#[test]
fn wait_returns_after_the_last_line() {
    // The second one leaves a child behind that would hold the pipes for a minute.
    for what in ["lines", "orphan"] {
        let started = Instant::now();
        let (child, lines) = helper(what);
        assert_eq!(child.wait(LONG), Some(7));
        let lines: Vec<String> = lines.try_iter().collect();
        assert_eq!(lines.len(), 10_000, "{what}");
        assert_eq!(lines[9_999], "line 9999");
        assert!(started.elapsed() < LONG);
    }
}

#[test]
fn arguments_and_variables_reach_the_program_as_they_are() {
    let args = [
        "tell",
        "",
        "a b",
        "\"",
        r"end\",
        r"a b\",
        r#"\\"x\" y"#,
        "%PATH%",
        "😺\tö",
        "&|^",
    ];
    let (send, lines) = mpsc::channel();
    let exe = Path::new(env!("CARGO_BIN_EXE_engine-test-child"));
    let env = [("tmp", OsStr::new(r"C:\own temp"))];
    let child = Child::start(exe, &args.map(OsString::from), &env, move |line| {
        if let Line::Out(text) = line {
            let _ = send.send(text);
        }
    });
    assert_eq!(child.expect("the helper starts").wait(LONG), Some(0));
    let lines: Vec<String> = lines.try_iter().collect();
    assert_eq!(lines[0], format!("{:?}", &args[1..]));
    let parts: Vec<&str> = lines[1].split('|').collect();
    assert!(parts[0].to_lowercase().ends_with("system32"));
    assert_eq!(parts[1..], [r"C:\own temp", parts[0]]);
    assert_eq!(lines[2], "0");
}

#[test]
fn a_missing_program_is_told_as_missing() {
    let exe = Path::new(r"C:\no such folder\x.exe");
    let error = Child::start(exe, &[], &[], |_| {}).err();
    assert_eq!(error.map(|e| e.kind()), Some(std::io::ErrorKind::NotFound));
}

#[test]
fn markers_are_read_on_both_pipes() {
    let both = |text: &str| {
        let event = read_line(&Line::Out(text.into()));
        assert_eq!(event, read_line(&Line::Err(text.into())), "{text}");
        event
    };
    let progress = |done, total, speed, finished| {
        Some(Event::Progress(Progress {
            part: "media.137+140.f137.mp4".into(),
            done,
            total,
            speed,
            finished,
        }))
    };

    assert_eq!(
        both(
            r#"2: @@DL {"status": "downloading", "downloaded_bytes": 1024, "total_bytes": null, "speed": null, "filename": "C:\\jobs\\7\\media.137+140.f137.mp4"}"#
        ),
        progress(1024, None, None, false)
    );
    assert_eq!(
        both(
            r#"@@DL {"status": "downloading", "downloaded_bytes": 10, "total_bytes_estimate": 99.7, "speed": 5.5, "filename": "media.137+140.f137.mp4"}"#
        ),
        progress(10, Some(99), Some(5.5), false)
    );
    assert_eq!(
        both(
            r#"@@DL {"status": "downloading", "downloaded_bytes": 10, "fragment_index": 1, "fragment_count": 4, "filename": "media.137+140.f137.mp4"}"#
        ),
        progress(10, Some(40), None, false)
    );
    // The first line of a stream in 123 pieces, as yt-dlp 2026.12.12 prints it.
    assert_eq!(
        both(
            r#"@@DL {"status": "downloading", "downloaded_bytes": 1024, "total_bytes_estimate": 1024, "speed": 0, "fragment_index": 0, "fragment_count": 123, "filename": "media.137+140.f137.mp4"}"#
        ),
        progress(1024, None, Some(0.0), false)
    );
    assert_eq!(
        both(
            r#"@@DL {"status": "finished", "total_bytes": 50, "filename": "media.137+140.f137.mp4"}"#
        ),
        progress(50, Some(50), None, true)
    );
    assert_eq!(
        both(r#"[Merger] @@PP {"status": "started", "postprocessor": "Merger"}"#),
        Some(Event::Post {
            name: "Merger".into(),
            started: true
        })
    );
    assert_eq!(
        both(
            r#"@@META [{"id": "abc", "title": "Cat \ud83d\ude3a @@DONE x", "format_id": "137+140", "protocol": "https+m3u8_native"},[{"format_id": "137", "filesize": 20000}, {"format_id": "140"}]]"#
        ),
        Some(Event::Formats {
            id: "abc".into(),
            title: "Cat 😺 @@DONE x".into(),
            format_id: "137+140".into(),
            parts: vec![Some(20000), None],
            in_pieces: true,
            exact: None,
        })
    );
    assert_eq!(both("@@LIVE true"), Some(Event::Live(true)));
    assert_eq!(both("@@LIVE NA"), Some(Event::Live(false)));
    assert_eq!(
        both(
            r#"@@META [{"id": "abc", "title": "Cat", "format_id": "18", "filesize_approx": 7.9},[]]"#
        ),
        Some(Event::Formats {
            id: "abc".into(),
            title: "Cat".into(),
            format_id: "18".into(),
            parts: vec![Some(7)],
            in_pieces: false,
            exact: None,
        })
    );
    assert_eq!(
        both(r#"x @@DONE "C:\\jobs\\7\\media.18.mp4""#),
        Some(Event::Done(PathBuf::from(r"C:\jobs\7\media.18.mp4")))
    );

    for broken in [
        r#"@@DL {"status": "downloading", "downloaded_by"#,
        "@@DL",
        "@@META NA",
        "@@DONE C:\\media.mp4",
        "[download] 12%",
    ] {
        assert_eq!(both(broken), None, "{broken}");
    }
}

#[test]
fn every_problem_is_recognised() {
    let mut names = Vec::new();
    for line in include_str!("fixtures/problems.txt").lines() {
        let (name, message) = line.split_once('|').expect("name|message");
        let found = classify(&["[debug] something before".into(), message.into()]);
        assert_eq!(format!("{found:?}"), name, "{message}");
        names.push(name);
    }
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), 18, "one line for each problem but Other");

    let other = classify(&[
        r"ERROR: Postprocessing: cannot join 'C:\\Users\\Some One\\Videos\\a.mp4' (C:/Users/someone/b) from https://me:pass@localhost/v/a.mp4?sig=SECRET, /v?sig=SECRET".into(),
        "WARNING: a later line".into(),
    ]);
    assert_eq!(
        other,
        Problem::Other(
            r"Postprocessing: cannot join '%USERPROFILE%\\Videos\\a.mp4' (%USERPROFILE%/b) from localhost /v"
                .into()
        )
    );

    // Once ffmpeg is at work, a warning of the site is not the reason.
    for warning in [
        "WARNING: [youtube] The provided YouTube account cookies are no longer valid.",
        "WARNING: [youtube] abc: YouTube is requiring account age-verification",
        "WARNING: [youtube] abc: some formats may be missing without authentication.",
    ] {
        let found = classify(&[
            warning.into(),
            "ERROR: Postprocessing: Conversion failed!".into(),
        ]);
        let expected = "Postprocessing: Conversion failed!";
        assert_eq!(found, Problem::Other(expected.into()), "{warning}");
    }

    // The reason stands above the error when a piece is missing.
    for (cause, expected) in [
        ("Connection aborted.", Problem::Network),
        ("HTTP Error 404: Not Found", Problem::SiteChanged),
    ] {
        let found = classify(&[
            format!("ERROR: \r[download] Got error: {cause}. Giving up after 10 retries"),
            "ERROR: fragment 15 not found, unable to continue".into(),
        ]);
        assert_eq!(found, expected);
    }

    // The marker lines share the pipe, but they are no message.
    let found = classify(&[
        "Conversion failed!".into(),
        r#"@@PP {"status": "started", "postprocessor": "Merger"}"#.into(),
        r#"1: @@DL {"status": "downloading"}"#.into(),
    ]);
    assert_eq!(found, Problem::Other("Conversion failed!".into()));
}

#[test]
fn media_keeps_no_cookies() {
    let read = |json: &str| Media::read(json.into()).expect("a readable answer");
    let video = read(include_str!("fixtures/media.json"));
    let playlist = read(include_str!("fixtures/playlist.json"));
    let page = read(include_str!("fixtures/page.json"));

    for media in [&video, &playlist, &page] {
        let debug = format!("{media:?}");
        let stored = serde_json::to_string(media).expect("it can be stored");
        assert!(!debug.contains("SECRET-COOKIE") && !debug.contains("SECRET-ADDRESS"));
        assert!(!stored.contains("SECRET") && !stored.contains("thumbnail"));
        // What was stored can be read again; only the pictures are gone.
        let mut expected = media.clone();
        expected.thumbnail = None;
        expected.entries.iter_mut().for_each(|e| e.thumbnail = None);
        assert_eq!(serde_json::from_str::<Media>(&stored).unwrap(), expected);
    }

    assert_eq!(video.title, "Кошка 😺 \"plays\"");
    assert_eq!(video.site, "youtube.com");
    assert_eq!(video.seconds, Some(62));
    assert!(video.thumbnail.is_some());
    assert!(video.in_playlist);
    assert_eq!(
        video.heights,
        [(1080, Some(21000)), (360, Some(5000)), (240, None)]
    );
    let sub = |lang: &str, auto| SubChoice {
        lang: lang.into(),
        auto,
    };
    assert_eq!(video.subs, [sub("uz", false), sub("en", true)]);

    assert!(!playlist.in_playlist);
    let titles: Vec<&str> = playlist.entries.iter().map(|e| e.title.as_str()).collect();
    assert_eq!(titles, ["First 😺", "two"]);
    assert_eq!(
        playlist.entries[0].page,
        "https://www.youtube.com/watch?v=one"
    );
    assert!(playlist.entries[0].thumbnail.is_some());
    assert_eq!(playlist.entries[0].item, None);

    // A video is fetched by an address of its own, or by the page and its place there. In a
    // list inside a list only a place with the same number on both levels can be named.
    let found: Vec<_> = page
        .entries
        .iter()
        .map(|e| (e.title.as_str(), e.page.as_str(), e.item))
        .collect();
    assert_eq!(
        found,
        [
            ("a", "https://example.com/page", Some(1)),
            ("b", "https://example.com/page", Some(3)),
            ("c", "https://example.com/page", Some(4)),
            ("d", "https://example.com/other", Some(1)),
            ("e", "https://example.com/other", Some(2)),
            ("f", "https://example.com/page", Some(6)),
            ("g", "https://example.com/page", Some(7)),
            ("h", "https://example.com/h", None),
            ("i", "https://example.com/i", None),
            ("i", "https://example.com/i", None),
        ]
    );
    let items = |item| {
        let args = download_args(&tools(), &spec(item));
        let at = args.iter().position(|arg| arg == "--playlist-items")?;
        args[at + 1].to_str().map(str::to_owned)
    };
    assert_eq!(items(Some(3)).as_deref(), Some("3"));
    assert_eq!(items(None), None);
}

#[test]
fn mkv_comes_only_where_mp4_cannot_have_the_height() {
    let film = |ext, codec, width, height, protocol| {
        json!({"ext": ext, "vcodec": codec, "acodec": "none", "width": width, "height": height,
            "protocol": protocol, "filesize": u64::from(width) * 10})
    };
    let sound = |ext, codec| json!({"ext": ext, "vcodec": "none", "acodec": codec, "protocol": "https", "filesize": 7});
    // As YouTube has it, the best one last.
    let formats = json!([
        sound("m4a", "mp4a.40.2"),
        sound("webm", "opus"),
        film("mp4", "avc1.4D401E", 640_u32, 268, "https"),
        film("webm", "vp9", 640, 268, "https"),
        film("mp4", "vp09.00.40.0", 1920, 804, "m3u8_native"),
        film("mp4", "avc1.640028", 1920, 804, "https"),
        film("webm", "vp9", 1920, 804, "https"),
        film("mp4", "av01.0.08M.0", 1920, 804, "https"),
        film("webm", "vp9", 2560, 1072, "https"),
        film("mp4", "av01.0.12M.0", 2560, 1072, "https"),
        film("webm", "vp9", 3840, 1608, "https"),
    ]);
    let media = Media::read(json!({"id": "a", "formats": formats}).to_string()).unwrap();
    let size = |width: u64| Some(width * 10 + 7);
    assert_eq!(
        media.heights,
        [
            (2160, size(3840)),
            (1440, size(2560)),
            (1080, size(1920)),
            (360, size(640))
        ]
    );
    assert_eq!(media.other_endings, [(2160, "mkv".to_owned())]);
}

#[test]
fn for_editing_the_size_is_that_of_the_picture_in_sdr() {
    let film = |ext, codec, range, height, bytes| {
        json!({"ext": ext, "vcodec": codec, "acodec": "none", "dynamic_range": range,
            "width": height * 16 / 9, "height": height, "protocol": "https", "filesize": bytes})
    };
    let formats = json!([
        {"ext": "m4a", "vcodec": "none", "acodec": "mp4a.40.2", "protocol": "https", "filesize": 7},
        film("mp4", "avc1.640028", "SDR", 1080_u32, 100),
        film("mp4", "av01.0.09M.10", "HDR10", 1080, 120),
        film("webm", "vp9", "SDR", 2160, 300),
        film("mp4", "av01.0.13M.10", "HDR10", 2160, 400),
    ]);
    let media = Media::read(json!({"id": "a", "formats": formats}).to_string()).unwrap();
    assert_eq!(media.heights, [(2160, Some(407)), (1080, Some(107))]);
    // The other one is an SDR picture either way.
    assert_eq!(media.sizes_for_editing, [(2160, Some(307))]);
}

#[test]
fn files_for_editing_are_asked_for_in_their_own_way() {
    let after = |kind, container, for_editing, live, name: &str| -> Vec<String> {
        let mut spec = spec(None);
        spec.choice.kind = kind;
        spec.choice.container = container;
        spec.for_editing = for_editing;
        spec.live = live;
        let args = download_args(&tools(), &spec);
        let args: Vec<&str> = args.iter().filter_map(|arg| arg.to_str()).collect();
        let pairs = args.windows(2).filter(|pair| pair[0] == name);
        pairs.map(|pair| pair[1].to_owned()).collect()
    };

    let video =
        |container, for_editing, name| after(Kind::Video, container, for_editing, false, name);
    let usual = "vext,proto,vcodec:h264,acodec:aac,channels:2";
    assert_eq!(video(Container::Mp4, false, "-S"), [format!("res,{usual}")]);
    assert_eq!(video(Container::Webm, false, "-S"), ["res,fps"]);
    for container in [Container::Mp4, Container::Mkv, Container::Webm] {
        assert_eq!(
            video(container, true, "-S"),
            [format!("res,hdr:SDR,{usual}")]
        );
        assert_eq!(
            video(container, true, "-f"),
            video(Container::Mp4, false, "-f")
        );
        assert_eq!(video(container, true, "--merge-output-format"), ["mp4/mkv"]);
    }
    let live = |for_editing| after(Kind::Video, Container::Mkv, for_editing, true, "-S");
    assert_eq!(
        (live(false), live(true)),
        (vec!["res".into()], vec!["res,hdr:SDR".into()])
    );

    let sound =
        |container, for_editing, name| after(Kind::Audio, container, for_editing, false, name);
    for for_editing in [false, true] {
        assert_eq!(
            sound(Container::Wav, for_editing, "--audio-format"),
            ["wav"]
        );
        assert_eq!(
            sound(Container::Wav, for_editing, "--postprocessor-args"),
            [
                "ExtractAudio+ffmpeg_o:-c:a pcm_s16le -ar 48000 -rf64 auto",
                "Metadata+ffmpeg_o:-rf64 auto"
            ]
        );
        assert!(sound(Container::Wav, for_editing, "--embed-thumbnail").is_empty());
        assert_eq!(
            sound(Container::Mp3, for_editing, "--embed-thumbnail").len(),
            1
        );
        assert!(sound(Container::Mp3, for_editing, "--postprocessor-args").is_empty());
    }
    assert_eq!(sound(Container::Mp3, false, "--audio-quality"), ["0"]);
    assert_eq!(sound(Container::Mp3, true, "--audio-quality"), ["320K"]);
}

fn tools() -> ToolSet {
    ToolSet {
        ytdlp: r"C:\tools\yt-dlp.exe".into(),
        ffmpeg_dir: r"C:\tools\ffmpeg".into(),
        gallery: None,
        deno: r"C:\tools\deno.exe".into(),
    }
}

fn spec(item: Option<u32>) -> DownloadSpec {
    DownloadSpec {
        url: "https://example.com/page".into(),
        item,
        choice: Choice::default(),
        sign_in: SignIn::None,
        work_dir: r"C:\jobs\7".into(),
        format_id: None,
        live: false,
        fits_mp4: false,
        gentle: false,
        for_editing: false,
        is_read: false,
    }
}
