//! What is known of YouTube that saves time.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::{Media, shorten};

/// The addresses in an answer hold for six hours.
const FRESH: Duration = Duration::from_secs(5 * 60 * 60);

/// The whole answer about one video, to download it without asking again. It holds signed
/// addresses, so it is never written to the disk, and it is made only of what a guest was told.
pub(crate) struct Reading {
    pub json: Arc<str>,
    at: Instant,
}

impl Reading {
    pub fn new(json: &str) -> Reading {
        Reading {
            json: json.into(),
            at: Instant::now(),
        }
    }

    pub fn age(&self) -> Duration {
        self.at.elapsed()
    }

    pub fn is_fresh(&self) -> bool {
        self.age() < FRESH
    }
}

/// Whether the quick answer can stand for the full one. Videos for which it has less to offer come
/// with a warning, see `is_doubt`.
pub(crate) fn is_enough(media: &Media) -> bool {
    !media.live && !media.heights.is_empty() && media.entries.is_empty()
}

/// Something is missing in a quick answer, for instance most heights of a video with an age limit.
/// Words about yt-dlp itself, such as its age, do not count.
pub(crate) fn is_doubt(line: &str) -> bool {
    line.starts_with("WARNING: [youtube]")
}

pub(crate) fn is_youtube(url: &str) -> bool {
    host_and_rest(url).is_some()
}

/// The id of the one video that an address of YouTube names.
pub(crate) fn video_id(url: &str) -> Option<&str> {
    let (is_short, rest) = host_and_rest(url)?;
    let rest = rest.split('#').next().unwrap_or_default();
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let mut path = path.split('/').filter(|part| !part.is_empty());
    let first = path.next();
    let id = match first {
        Some(id) if is_short => id,
        Some("watch") => query.split('&').find_map(|pair| pair.strip_prefix("v="))?,
        Some("shorts" | "embed" | "live" | "v") => path.next()?,
        _ => return None,
    };
    let is_plain = |c: u8| c.is_ascii_alphanumeric() || c == b'-' || c == b'_';
    (id.len() == 11 && id.bytes().all(is_plain)).then_some(id)
}

/// What stands behind the host, and whether it is the host for short addresses.
fn host_and_rest(url: &str) -> Option<(bool, &str)> {
    let (_, rest) = url.split_once("://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, rest) = rest.split_at(end);
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    let host = host.split(':').next()?.to_ascii_lowercase();
    let is = |site: &str| {
        host.strip_suffix(site)
            .is_some_and(|before| before.is_empty() || before.ends_with('.'))
    };
    let is_short = is("youtu.be");
    (is_short || is("youtube.com") || is("youtube-nocookie.com")).then_some((is_short, rest))
}

/// Tells the title of a video, and nothing else of use.
pub(crate) fn title_address(youtube: &str, id: &str) -> String {
    format!("{youtube}/oembed?format=json&url=https%3A%2F%2Fwww.youtube.com%2Fwatch%3Fv%3D{id}")
}

pub(crate) fn title(answer: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Answer {
        title: String,
    }
    let answer: Answer = serde_json::from_str(answer).ok()?;
    Some(shorten(answer.title)).filter(|title| !title.trim().is_empty())
}

/// As wide as a picture in the list may be, and without bars.
pub(crate) fn picture_address(pictures: &str, id: &str) -> String {
    format!("{pictures}/vi/{id}/mqdefault.jpg")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_video_is_known_by_its_address() {
        for url in [
            "https://www.youtube.com/watch?v=aqz-KE-bpKQ",
            "https://YouTube.com/watch?list=PL1&v=aqz-KE-bpKQ&t=3#a",
            "http://youtu.be/aqz-KE-bpKQ?si=x",
            "https://m.youtube.com/shorts/aqz-KE-bpKQ/",
            "https://www.youtube-nocookie.com/embed/aqz-KE-bpKQ",
        ] {
            assert_eq!(video_id(url), Some("aqz-KE-bpKQ"), "{url}");
        }
        for url in [
            "https://www.youtube.com/playlist?list=PL6B3937A5D230E335",
            "https://www.youtube.com/@Blender",
            "https://www.youtube.com/watch?v=short",
            "https://www.youtube.com/watch?v=aqz%2FKE%2FbKQ",
            "https://notyoutube.com/watch?v=aqz-KE-bpKQ",
            "https://example.com/?u=youtube.com/watch?v=aqz-KE-bpKQ",
            "https://youtu.be.example.com/aqz-KE-bpKQ",
        ] {
            assert_eq!(video_id(url), None, "{url}");
        }
    }
}
