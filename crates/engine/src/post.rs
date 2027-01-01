//! Posts with pictures. gallery-dl tells once what is in a post, and the files themselves are
//! fetched without it, so that a site that watches an account sees one question for a whole post.

use std::ffi::OsString;

use serde_json::Value;

use crate::ytdlp::{
    Entry, Media, PostFile, Problem, SignIn, classify, is_web_address, seconds, shorten,
};

/// More than any of these sites lets into one post. An address can name a whole album too.
const MOST: usize = 100;
/// Of the title, in the name of each file, so that its number fits in behind.
const LONGEST_NAME: usize = 80;
const LONGEST_TITLE: usize = 200;
const CLIPS: [&str; 5] = ["mp4", "m4v", "mov", "webm", "mkv"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Site {
    Instagram,
    X,
    Bluesky,
    Facebook,
    Vk,
    ArtStation,
}

impl Site {
    /// The site of a single post. None for everything else, also for profiles and for addresses
    /// that always hold a video.
    fn of(url: &str) -> Option<Site> {
        if !is_web_address(url) {
            return None;
        }
        let (_, rest) = url.split_once("://")?;
        let (way, query) = rest.split_once(['?', '#']).unwrap_or((rest, ""));
        let mut parts = way.split('/').filter(|part| !part.is_empty());
        let host = parts.next()?.to_ascii_lowercase();
        let host = ["www.", "m.", "mobile."]
            .iter()
            .find_map(|start| host.strip_prefix(start))
            .unwrap_or(&host);
        let parts: Vec<&str> = parts.collect();
        let is_number = |text: &str| text.starts_with(|c: char| c.is_ascii_digit());
        match (host, &parts[..]) {
            ("instagram.com", ["p", _, ..] | [_, "p", _, ..]) => Some(Site::Instagram),
            ("x.com" | "twitter.com", [_, "status", id, ..]) if is_number(id) => Some(Site::X),
            ("x.com" | "twitter.com", ["i", "web", "status", id, ..]) if is_number(id) => {
                Some(Site::X)
            }
            ("bsky.app", ["profile", _, "post", _, ..]) => Some(Site::Bluesky),
            ("facebook.com", ["photo" | "photo.php", ..]) if query.contains("fbid=") => {
                Some(Site::Facebook)
            }
            (
                "facebook.com",
                ["permalink.php", ..] | [_, "photos", _, ..] | [_, "posts", _, ..],
            ) => Some(Site::Facebook),
            ("facebook.com", ["groups", _, "posts" | "permalink", _, ..]) => Some(Site::Facebook),
            ("vk.com" | "vk.ru", [wall, ..]) => {
                let post = wall.strip_prefix("wall")?;
                is_number(post.strip_prefix('-').unwrap_or(post)).then_some(Site::Vk)
            }
            ("artstation.com", ["artwork", _, ..]) => Some(Site::ArtStation),
            _ => None,
        }
    }

    /// To show, like `Media::site`.
    fn name(self) -> &'static str {
        match self {
            Site::Instagram => "instagram.com",
            Site::X => "x.com",
            Site::Bluesky => "bsky.app",
            Site::Facebook => "facebook.com",
            Site::Vk => "vk.com",
            Site::ArtStation => "artstation.com",
        }
    }
}

/// Whether gallery-dl is asked about this address first.
pub(crate) fn is_post(url: &str) -> bool {
    Site::of(url).is_some()
}

/// Whether the site limits an account that asks for much in a short time.
pub(crate) fn is_watchful(url: &str) -> bool {
    Site::of(url) == Some(Site::Instagram)
}

/// Asks what is in a post. The answer is for `read`.
pub(crate) fn args(url: &str, sign_in: &SignIn) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "--config-ignore",
        "--no-input",
        "--no-colors",
        "--retries",
        "1",
        "--http-timeout",
        "30",
        // Nothing is kept between two runs.
        "-o",
        "cache.file=",
        // One file with its sound, and not two that had to be joined.
        "-o",
        "extractor.instagram.videos=merged",
        "-o",
        "extractor.twitter.previews=true",
    ]
    .map(Into::into)
    .into();
    if let (SignIn::Firefox { profile }, Some(site)) = (sign_in, Site::of(url)) {
        // No other cookies than those of this site are read.
        let profile = profile.as_ref().map(|name| format!(":{name}"));
        args.push("--cookies-from-browser".into());
        args.push(format!("firefox/{}{}", site.name(), profile.unwrap_or_default()).into());
    }
    args.push("-j".into());
    args.push(url.into());
    args
}

/// What gallery-dl has answered.
pub(crate) enum Answer {
    Post(Box<Media>),
    /// It was read, and it has no pictures. yt-dlp knows more about videos.
    NoPictures,
    Failed(Problem),
}

/// Takes the text and drops it, because it holds signed addresses.
pub(crate) fn read(url: &str, answer: String, errors: &[String]) -> Answer {
    let parsed = serde_json::from_str::<Vec<Value>>(&answer);
    drop(answer);
    let Some(site) = Site::of(url) else {
        return Answer::Failed(Problem::Unsupported);
    };
    let Ok(messages) = parsed else {
        let error = errors.iter().rev().find(|line| line.contains("[error]"));
        let words = error.and_then(|line| line.split_once("[error]"));
        let words = words.map_or("the answer of gallery-dl cannot be read", |(_, words)| {
            words
        });
        return Answer::Failed(problem("", words.trim()));
    };
    let mut found = Found::default();
    for message in &messages {
        let kind = message.get(0).and_then(Value::as_i64);
        match (kind, message.get(1), message.get(2)) {
            (Some(-1), Some(about), _) => {
                let text = |name| about.get(name).and_then(Value::as_str).unwrap_or_default();
                found.failed = Some(problem(text("error"), text("message")));
            }
            (Some(3), Some(Value::String(address)), Some(about)) => {
                found.take(site, address, about)
            }
            _ => {}
        }
    }
    found.end(site, url)
}

/// One file of a post.
struct File {
    picture: bool,
    address: String,
    small: Option<String>,
    seconds: Option<u64>,
}

#[derive(Default)]
struct Found {
    files: Vec<File>,
    title: Option<String>,
    author: Option<String>,
    id: Option<String>,
    failed: Option<Problem>,
}

impl Found {
    fn take(&mut self, site: Site, address: &str, about: &Value) {
        if !address.starts_with("https://") && !is_here(address) {
            // Such as "ytdl:", for a video that lies on another site.
            return;
        }
        let small = small(site, address, about);
        if about.get("type").and_then(Value::as_str) == Some("preview") {
            if let Some(clip) = self.files.last_mut().filter(|file| !file.picture) {
                clip.small = clip.small.take().or(small);
            }
            return;
        }
        let ending = about.get("extension").and_then(Value::as_str);
        let ending = ending.unwrap_or_default().to_ascii_lowercase();
        let picture = crate::place::is_picture_name(&ending);
        if !picture && !CLIPS.contains(&&*ending) || self.files.len() >= MOST {
            return;
        }
        if self.files.is_empty() {
            self.title = title(site, about);
            self.author = author(site, about);
            self.id = id(site, about);
        }
        self.files.push(File {
            picture,
            address: address.into(),
            small,
            seconds: seconds(about.get("duration").and_then(Value::as_f64)).filter(|_| !picture),
        });
    }

    fn end(self, site: Site, url: &str) -> Answer {
        if !self.files.iter().any(|file| file.picture) {
            // What came before the failure is no whole post.
            return self.failed.map_or(Answer::NoPictures, Answer::Failed);
        }
        if let Some(problem) = self.failed {
            return Answer::Failed(problem);
        }
        let by = || match &self.author {
            Some(author) => format!("Post by {author}"),
            None => format!("Post on {}", site.name()),
        };
        let title = self.title.clone().unwrap_or_else(by);
        let mut media = Media {
            id: shorten(self.id.unwrap_or_default()),
            site: site.name().into(),
            page: url.into(),
            author: self.author,
            thumbnail: self.files.iter().find_map(|file| file.small.clone()),
            ..Media::default()
        };
        let own = |file: &File| PostFile {
            picture: file.picture,
            address: Some(file.address.clone()),
        };
        if let [file] = &self.files[..] {
            media.file = Some(own(file));
        } else {
            let name = cut(&title, LONGEST_NAME);
            let entry = |(number, file): (u32, &File)| Entry {
                page: url.into(),
                item: Some(number),
                title: format!("{name} {number}"),
                seconds: file.seconds,
                thumbnail: file.small.clone(),
                file: Some(own(file)),
            };
            media.entries = (1..).zip(&self.files).map(entry).collect();
        }
        media.title = title;
        Answer::Post(Box::new(media))
    }
}

/// The engine is tried with a server on this computer.
fn is_here(address: &str) -> bool {
    cfg!(debug_assertions) && address.starts_with("http://127.0.0.1:")
}

/// The address of a picture that is large enough for the list.
fn small(site: Site, address: &str, about: &Value) -> Option<String> {
    let own = |way: &str| {
        about
            .pointer(way)
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let small = match site {
        Site::X if address.contains("name=orig") => {
            Some(address.replacen("name=orig", "name=small", 1))
        }
        Site::Instagram => own("/display_url"),
        Site::ArtStation => own("/asset/image_url"),
        _ => None,
    };
    let ending = about.get("extension").and_then(Value::as_str);
    let is_picture = ending.is_some_and(crate::place::is_picture_name);
    small
        .filter(|url| is_web_address(url))
        .or_else(|| is_picture.then(|| address.to_owned()))
}

/// The first line of its text that says something.
fn title(site: Site, about: &Value) -> Option<String> {
    let names: &[&str] = match site {
        Site::X => &["content"],
        Site::Bluesky => &["text"],
        // `title` is that of the album.
        Site::Facebook => &["caption"],
        Site::Instagram | Site::Vk => &["description"],
        Site::ArtStation => &["title", "description"],
    };
    names.iter().find_map(|name| {
        let text = about.get(name)?.as_str()?;
        let mut lines = text.lines().map(|line| without_link(site, line));
        let line = lines.find(|line| line.chars().any(char::is_alphanumeric))?;
        Some(cut(line, LONGEST_TITLE))
    })
}

/// X ends a text with the address of its own pictures.
fn without_link(site: Site, line: &str) -> &str {
    let mut line = line.trim();
    while let Some((rest, last)) = line.rsplit_once(' ').or(Some(("", line)))
        && site == Site::X
        && (last.starts_with("https://t.co/") || last.starts_with("http://t.co/"))
    {
        line = rest.trim_end();
    }
    line
}

fn author(site: Site, about: &Value) -> Option<String> {
    let (ways, is_handle): (&[&str], bool) = match site {
        Site::Instagram => (&["/username"], true),
        Site::X => (&["/author/name"], true),
        Site::Bluesky => (&["/author/handle"], true),
        Site::Facebook => (&["/username"], false),
        Site::Vk => (&["/user/group", "/user/name", "/user/nick"], false),
        Site::ArtStation => (&["/user/full_name", "/user/username"], false),
    };
    let found = ways.iter().find_map(|way| about.pointer(way)?.as_str());
    let name = found.map(str::trim).filter(|name| !name.is_empty())?;
    let name = cut(name, LONGEST_NAME);
    Some(if is_handle { format!("@{name}") } else { name })
}

fn id(site: Site, about: &Value) -> Option<String> {
    let way = match site {
        Site::Instagram => "/post_shortcode",
        Site::X => "/tweet_id",
        Site::Bluesky => "/post_id",
        Site::Facebook => "/id",
        Site::Vk => "/wall/id",
        Site::ArtStation => "/hash_id",
    };
    match about.pointer(way)? {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// The start of a text, up to the end of a word if one is near.
fn cut(text: &str, most: usize) -> String {
    let Some((end, _)) = text.char_indices().nth(most) else {
        return text.to_owned();
    };
    let start = &text[..end];
    let word = start.rfind(' ').filter(|at| *at > end / 2).unwrap_or(end);
    start[..word].trim_end().to_owned()
}

/// What an error of gallery-dl means. `kind` is the name it has there.
fn problem(kind: &str, message: &str) -> Problem {
    let plain = message.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|words| plain.contains(words));
    let status = |code: &str| plain.trim_start_matches('\'').starts_with(code);
    if kind == "ChallengeError" || has(&["challenge", "checkpoint"]) {
        let why = "the site wants to check your account, so open it in Firefox first";
        return Problem::Other(why.into());
    }
    let is_shut = matches!(
        kind,
        "AuthRequired" | "AuthorizationError" | "AuthenticationError"
    );
    if is_shut || status("401") || has(&["login", "log in", "sign in"]) {
        return Problem::NeedsSignIn;
    }
    if status("429") || has(&["rate limit"]) {
        return Problem::RateLimited;
    }
    if kind == "NotFoundError" || status("404") || status("410") || has(&["unavailable"]) {
        return Problem::Gone;
    }
    if status("5") && kind == "HttpError" {
        return Problem::Network;
    }
    if status("4") && kind == "HttpError" {
        return Problem::SiteChanged;
    }
    classify(&[format!("ERROR: {message}")])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_posts_go_to_gallery_dl() {
        for url in [
            "https://www.instagram.com/p/BoHk1haB5tM/?igsh=abc",
            "https://www.instagram.com/some.one/p/BoHk1haB5tM/",
            "https://x.com/a/status/894001459754180609",
            "https://mobile.twitter.com/a/status/894001459754180609/photo/1",
            "https://bsky.app/profile/a.bsky.social/post/3kkzc3xaf5m2w",
            "https://www.facebook.com/photo/?fbid=101&set=a.1",
            "https://www.facebook.com/some.one/posts/pfbid0abc",
            "https://m.vk.com/wall-213352498_2115",
            "https://www.artstation.com/artwork/Db3dy",
        ] {
            assert!(is_post(url), "{url}");
        }
        for url in [
            "https://www.instagram.com/reel/BoHk1haB5tM/",
            "https://www.instagram.com/some.one/",
            "https://x.com/a",
            "https://x.com/i/broadcasts/1",
            "https://www.facebook.com/watch/?v=1",
            "https://vk.com/video-1_2",
            "https://vk.com/wallpapers",
            "https://notx.com/a/status/1",
            "https://www.youtube.com/watch?v=aqz-KE-bpKQ",
        ] {
            assert!(!is_post(url), "{url}");
        }
    }

    fn answer(url: &str, messages: Value) -> Answer {
        read(url, messages.to_string(), &[])
    }

    #[test]
    fn a_post_holds_its_files_in_order() {
        let about = |more: Value| {
            let mut about = json!({
                "content": "\n🌸\nFirst warm week https://t.co/a https://t.co/b\nin the valley", "tweet_id": 12,
                "author": {"name": "wander"}, "extension": "jpg",
            });
            let more = more.as_object().unwrap().clone();
            about.as_object_mut().unwrap().extend(more);
            about
        };
        let clip = json!({"extension": "mp4", "duration": 13.6, "type": "video"});
        let url = "https://x.com/wander/status/12";
        let messages = json!([
            [2, {}],
            [
                3,
                "https://a.example/1?format=jpg&name=orig",
                about(json!({}))
            ],
            [3, "https://a.example/2.mp4", about(clip)],
            [
                3,
                "https://a.example/2?format=jpg&name=orig",
                about(json!({"type": "preview"}))
            ],
            [
                3,
                "ytdl:https://b.example/3",
                about(json!({"extension": "mp4"}))
            ],
            [3, "https://a.example/3", about(json!({"extension": "exe"}))],
        ]);
        let Answer::Post(post) = answer(url, messages) else {
            panic!("no post");
        };
        assert_eq!(post.title, "First warm week");
        assert_eq!(post.author.as_deref(), Some("@wander"));
        assert_eq!((&*post.id, &*post.site), ("12", "x.com"));
        let [picture, clip] = &post.entries[..] else {
            panic!("{:?}", post.entries);
        };
        assert_eq!(
            (&*picture.title, picture.item),
            ("First warm week 1", Some(1))
        );
        assert!(picture.file.as_ref().unwrap().picture);
        assert!(!clip.file.as_ref().unwrap().picture);
        assert_eq!(clip.seconds, Some(14));
        let small = "https://a.example/2?format=jpg&name=small";
        assert_eq!(clip.thumbnail.as_deref(), Some(small));
        // A signed address is not written down.
        let stored = serde_json::to_string(&post).unwrap();
        assert!(!stored.contains("name=orig"), "{stored}");

        let only_clip = json!([[3, "https://a.example/2.mp4", {"extension": "mp4"}]]);
        assert!(matches!(answer(url, only_clip), Answer::NoPictures));
    }

    #[test]
    fn errors_of_gallery_dl_are_understood() {
        for (kind, message, wanted) in [
            (
                "HttpError",
                "'401 Unauthorized' for 'https://a.example/'",
                Problem::NeedsSignIn,
            ),
            (
                "AbortExtraction",
                "HTTP redirect to login page (https://a.example/accounts/login/)",
                Problem::NeedsSignIn,
            ),
            ("AuthRequired", "cookies needed", Problem::NeedsSignIn),
            ("HttpError", "'404 Not Found' for 'x'", Problem::Gone),
            ("AbortExtraction", "'Unavailable'", Problem::Gone),
            (
                "HttpError",
                "'429 Too Many Requests' for 'x'",
                Problem::RateLimited,
            ),
            ("HttpError", "'403 Forbidden' for 'x'", Problem::SiteChanged),
            ("HttpError", "'502 Bad Gateway' for 'x'", Problem::Network),
            (
                "HttpError",
                "ConnectionError: Failed to resolve 'a.example'",
                Problem::Network,
            ),
        ] {
            let messages = json!([[-1, {"error": kind, "message": message}]]);
            let Answer::Failed(problem) = answer("https://x.com/a/status/1", messages) else {
                panic!("{message}");
            };
            assert_eq!(problem, wanted, "{message}");
        }
    }
}
