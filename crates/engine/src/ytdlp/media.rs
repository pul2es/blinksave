//! What a link holds, read from the answer to `-J`.

use std::collections::BTreeMap;

use serde::de::{DeserializeOwned, IgnoredAny};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use super::output::Size;
use super::{SubChoice, is_web_address};

/// A video, or a playlist when `entries` is not empty.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Media {
    pub id: String,
    pub title: String,
    /// The host without "www.", such as "youtube.com".
    pub site: String,
    pub page: String,
    pub seconds: Option<u64>,
    /// On air right now.
    pub live: bool,
    /// Not written to disk, because the address can be signed.
    #[serde(skip_serializing)]
    pub thumbnail: Option<String>,
    /// The short sides on offer, the largest first, each with the likely size of the whole file.
    pub heights: Vec<(u32, Option<u64>)>,
    pub subs: Vec<SubChoice>,
    pub entries: Vec<Entry>,
    /// The address names a playlist too, but only its video was read.
    pub in_playlist: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub page: String,
    pub title: String,
    pub seconds: Option<u64>,
    /// Not written to disk, because the address can be signed.
    #[serde(skip_serializing)]
    pub thumbnail: Option<String>,
}

impl Media {
    /// Reads the line that `-J` prints. It takes the text and drops it, because it holds cookies
    /// and signed addresses. The reason for a None is not told for the same cause.
    pub fn read(json: String) -> Option<Media> {
        let raw: Raw = serde_json::from_str(&json).ok()?;
        drop(json);
        Some(raw.into())
    }
}

/// The few fields that are read. Cookies and headers have no field, so they are never kept.
/// No `Debug`, because the addresses are here.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Raw {
    #[serde(deserialize_with = "loose")]
    id: Option<String>,
    #[serde(deserialize_with = "loose")]
    title: Option<String>,
    #[serde(deserialize_with = "loose")]
    url: Option<String>,
    #[serde(deserialize_with = "loose")]
    webpage_url: Option<String>,
    #[serde(deserialize_with = "loose")]
    original_url: Option<String>,
    #[serde(deserialize_with = "loose")]
    webpage_url_domain: Option<String>,
    #[serde(deserialize_with = "loose")]
    duration: Option<f64>,
    #[serde(deserialize_with = "loose")]
    is_live: Option<bool>,
    #[serde(deserialize_with = "loose")]
    thumbnail: Option<String>,
    thumbnails: Option<Vec<RawThumbnail>>,
    formats: Option<Vec<RawFormat>>,
    subtitles: Option<BTreeMap<String, IgnoredAny>>,
    automatic_captions: Option<BTreeMap<String, IgnoredAny>>,
    /// There is a hole where a video of the playlist could not be read.
    entries: Option<Vec<Option<Raw>>>,
}

#[derive(Deserialize)]
struct RawThumbnail {
    url: Option<String>,
}

#[derive(Deserialize)]
struct RawFormat {
    vcodec: Option<String>,
    acodec: Option<String>,
    #[serde(default, deserialize_with = "loose")]
    width: Option<f64>,
    #[serde(default, deserialize_with = "loose")]
    height: Option<f64>,
    /// Can also be "maybe".
    has_drm: Option<Value>,
    #[serde(flatten)]
    size: Size,
}

/// A field of an unexpected type counts as missing, so that one odd value does not lose the rest.
fn loose<'de, D: Deserializer<'de>, T: DeserializeOwned>(from: D) -> Result<Option<T>, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(from)?).ok())
}

impl From<Raw> for Media {
    fn from(raw: Raw) -> Media {
        let page = raw.page().unwrap_or_default();
        let is_list = raw.entries.is_some();
        let mut entries = Vec::new();
        for entry in raw.entries.into_iter().flatten().flatten() {
            entry.collect_into(&mut entries);
        }
        Media {
            title: raw
                .title
                .or_else(|| raw.id.clone())
                .unwrap_or_else(|| page.clone()),
            id: raw.id.unwrap_or_default(),
            site: raw.webpage_url_domain.unwrap_or_default(),
            seconds: seconds(raw.duration),
            live: raw.is_live == Some(true),
            thumbnail: picture(raw.thumbnail, raw.thumbnails),
            heights: heights(raw.formats.as_deref().unwrap_or_default()),
            subs: subs(raw.subtitles, raw.automatic_captions),
            in_playlist: !is_list && raw.original_url.is_some_and(|url| names_playlist(&url)),
            entries,
            page,
        }
    }
}

impl Raw {
    fn page(&self) -> Option<String> {
        [&self.webpage_url, &self.url]
            .into_iter()
            .flatten()
            .find(|url| is_web_address(url))
            .cloned()
    }

    /// Lists inside lists become one list.
    fn collect_into(self, entries: &mut Vec<Entry>) {
        let page = self.page();
        if let Some(inner) = self.entries {
            for entry in inner.into_iter().flatten() {
                entry.collect_into(entries);
            }
        } else if let Some(page) = page {
            entries.push(Entry {
                title: self.title.or(self.id).unwrap_or_else(|| page.clone()),
                seconds: seconds(self.duration),
                thumbnail: picture(self.thumbnail, self.thumbnails),
                page,
            });
        }
    }
}

fn seconds(duration: Option<f64>) -> Option<u64> {
    duration
        .filter(|seconds| *seconds >= 0.0)
        .map(|seconds| seconds.round() as u64)
}

/// yt-dlp puts the best picture last.
fn picture(one: Option<String>, many: Option<Vec<RawThumbnail>>) -> Option<String> {
    let last = || many?.into_iter().rev().find_map(|picture| picture.url);
    one.or_else(last).filter(|url| is_web_address(url))
}

fn subs(
    normal: Option<BTreeMap<String, IgnoredAny>>,
    auto: Option<BTreeMap<String, IgnoredAny>>,
) -> Vec<SubChoice> {
    let list = |langs: Option<BTreeMap<String, IgnoredAny>>, auto| {
        langs
            .unwrap_or_default()
            .into_keys()
            // Listed among the subtitles, but it is a file of messages.
            .filter(|lang| lang != "live_chat")
            .map(move |lang| SubChoice { lang, auto })
    };
    list(normal, false).chain(list(auto, true)).collect()
}

/// The sizes are those of H.264 with AAC where a site has them, since MP4 is the usual choice.
fn heights(formats: &[RawFormat]) -> Vec<(u32, Option<u64>)> {
    let usable = || {
        formats
            .iter()
            .filter(|format| format.has_drm != Some(Value::Bool(true)))
    };
    let is = |codec: &Option<String>, names: [&str; 2]| {
        codec
            .as_deref()
            .is_some_and(|codec| names.iter().any(|name| codec.starts_with(name)))
    };
    let none = |codec: &Option<String>| codec.as_deref() == Some("none");

    // yt-dlp puts the best format last, and `max_by_key` takes the last of equals.
    let sound = usable()
        .filter(|format| none(&format.vcodec) && !none(&format.acodec))
        .max_by_key(|format| is(&format.acodec, ["mp4a", "aac"]))
        .and_then(|format| format.size.bytes());

    let mut found: BTreeMap<u32, (bool, Option<u64>)> = BTreeMap::new();
    for format in usable().filter(|format| !none(&format.vcodec)) {
        let Some(side) = short_side(format) else {
            continue;
        };
        let h264 = is(&format.vcodec, ["avc", "h264"]);
        if found.get(&side).is_some_and(|(better, _)| *better && !h264) {
            continue;
        }
        let missing_sound = sound.filter(|_| none(&format.acodec)).unwrap_or(0);
        let size = format.size.bytes().map(|size| size + missing_sound);
        found.insert(side, (h264, size));
    }
    found
        .into_iter()
        .rev()
        .map(|(side, (_, size))| (side, size))
        .collect()
}

/// The smaller of width and height, or the one that is known, as yt-dlp's `res` has it.
fn short_side(format: &RawFormat) -> Option<u32> {
    [format.width, format.height]
        .into_iter()
        .flatten()
        .filter(|side| *side >= 1.0)
        .min_by(f64::total_cmp)
        .map(|side| side as u32)
}

/// yt-dlp does not tell that it left a playlist aside, so the address has to. YouTube is where
/// such addresses come from.
fn names_playlist(url: &str) -> bool {
    let Some((_, rest)) = url.split_once("://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.to_ascii_lowercase();
    let youtube = ["youtube.com", "youtu.be"].iter().any(|site| {
        host.strip_suffix(site)
            .is_some_and(|before| before.is_empty() || before.ends_with('.'))
    });
    let query = rest.split('#').next().unwrap_or_default();
    let query = query.split_once('?').map_or("", |(_, query)| query);
    youtube
        && query
            .split('&')
            .any(|pair| pair.strip_prefix("list=").is_some_and(|id| !id.is_empty()))
}
