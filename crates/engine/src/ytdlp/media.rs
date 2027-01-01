//! What a link holds, read from the answer to `-J`.

use std::collections::{BTreeMap, HashMap};

use serde::de::{DeserializeOwned, IgnoredAny};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use super::offer::{Codec, Stream, offers};
use super::output::Size;
use super::{LONGEST_TEXT, Problem, SubChoice, is_web_address, shorten};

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
    /// Written to disk only if it is surely not signed.
    #[serde(skip_serializing_if = "is_signed")]
    pub thumbnail: Option<String>,
    /// The heights on offer by their usual names, the largest first, each with the likely size of
    /// the whole MP4 with its sound, if the site tells enough. A wide film of 1920x804 is 1080 here, as an upright one of 1080x1920 is.
    pub heights: Vec<(u32, Option<u64>)>,
    /// Those of `heights` that do not come as MP4 when MP4 is chosen, with the ending they get, such
    /// as (2160, "mkv").
    pub other_endings: Vec<(u32, String)>,
    /// Those of `heights` that have another size when files are prepared for editing, because then
    /// a picture in SDR is taken first.
    pub sizes_for_editing: Vec<(u32, Option<u64>)>,
    /// What is spoken in it, if the site tells. Such as "en", see `language_name`.
    pub language: Option<String>,
    pub subs: Vec<SubChoice>,
    pub entries: Vec<Entry>,
    /// The address names a playlist too, but only its video was read.
    pub in_playlist: bool,
    /// Who posted it, such as "@name". Only of a post with pictures.
    pub author: Option<String>,
    /// What a post with pictures holds, if it is one file. Several are in `entries`.
    pub file: Option<PostFile>,
}

/// A picture or a clip of a post.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PostFile {
    pub picture: bool,
    /// Where it lies. Written to disk only if it is surely not signed; else the post is read again.
    #[serde(skip_serializing_if = "is_signed")]
    pub address: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub page: String,
    /// Set when `page` holds several videos: the place of this one, counted from 1, for
    /// `--playlist-items`.
    pub item: Option<u32>,
    pub title: String,
    pub seconds: Option<u64>,
    /// Written to disk only if it is surely not signed.
    #[serde(skip_serializing_if = "is_signed")]
    pub thumbnail: Option<String>,
    /// Set for what belongs to a post with pictures.
    pub file: Option<PostFile>,
}

impl Media {
    /// Whether it is a post with pictures, of one file or several.
    pub fn is_post(&self) -> bool {
        self.file.is_some() || self.entries.iter().any(|entry| entry.file.is_some())
    }

    /// Where a file of this post lies. `item` is as in `Entry`.
    pub(crate) fn address_of(&self, item: Option<u32>) -> Option<&str> {
        let file = match item {
            None => self.file.as_ref(),
            item => (self.entries.iter())
                .find(|entry| entry.item == item)
                .and_then(|entry| entry.file.as_ref()),
        };
        file?.address.as_deref()
    }

    /// Reads the line that `-J` prints. It takes the text and drops it, because it holds cookies
    /// and signed addresses. Only `quick::Reading` keeps one, in memory. The reason for a None is not told for the same cause.
    pub fn read(json: String) -> Option<Media> {
        Media::open(json).ok()
    }

    /// Whether an MP4 is what comes of the choice of MP4 at this height. No, if nothing is known.
    pub(crate) fn fits_mp4(&self, height: Option<u32>) -> bool {
        let mut offered = self.heights.iter().map(|(offered, _)| *offered);
        let taken = match height {
            Some(height) => offered.clone().find(|offered| *offered <= height),
            None => offered.next(),
        };
        // If all are higher, the lowest one is taken.
        let taken = taken.or(offered.next_back());
        taken.is_some_and(|taken| {
            self.other_endings
                .iter()
                .all(|(height, _)| *height != taken)
        })
    }

    /// `read` that also tells when there is nothing Blinksave could fetch.
    pub(crate) fn open(json: String) -> Result<Media, Problem> {
        let raw = serde_json::from_str::<Raw>(&json);
        drop(json);
        let raw = raw.map_err(|_| Problem::Other("the answer of yt-dlp cannot be read".into()))?;
        let formats = raw.formats.as_deref().unwrap_or_default();
        let is_rtmp = |format: &RawFormat| {
            let protocol = format.protocol.as_deref();
            protocol.is_some_and(|protocol| protocol.starts_with("rtmp"))
        };
        if !formats.is_empty() && formats.iter().all(is_rtmp) {
            return Err(Problem::Unsupported);
        }
        Ok(raw.into())
    }
}

/// The few fields that are read. Cookies and headers have no field, so they are never kept.
/// No `Debug`, because the addresses are here.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Raw {
    #[serde(rename = "_type", deserialize_with = "loose")]
    kind: Option<String>,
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
    language: Option<String>,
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
    ext: Option<String>,
    #[serde(default, deserialize_with = "loose")]
    preference: Option<f64>,
    #[serde(default, deserialize_with = "loose")]
    audio_channels: Option<u32>,
    #[serde(default, deserialize_with = "loose")]
    protocol: Option<String>,
    #[serde(default, deserialize_with = "loose")]
    width: Option<f64>,
    #[serde(default, deserialize_with = "loose")]
    height: Option<f64>,
    /// Such as "SDR" or "HDR10".
    #[serde(default, deserialize_with = "loose")]
    dynamic_range: Option<String>,
    #[serde(default, deserialize_with = "loose")]
    language: Option<String>,
    /// 10 for the sound the video was made with, less for others.
    #[serde(default, deserialize_with = "loose")]
    language_preference: Option<f64>,
    /// Can also be "maybe".
    has_drm: Option<Value>,
    #[serde(flatten)]
    size: Size,
}

/// A field of an unexpected type counts as missing, so that one odd value does not lose the rest.
fn loose<'de, D: Deserializer<'de>, T: DeserializeOwned>(from: D) -> Result<Option<T>, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(from)?).ok())
}

impl From<RawFormat> for Stream {
    fn from(raw: RawFormat) -> Stream {
        let codec = |name: Option<String>| match name.as_deref() {
            Some("none") => Codec::Missing,
            None | Some("") => Codec::Unknown,
            Some(name) => Codec::Named(name.to_ascii_lowercase()),
        };
        // What the site does not tell is SDR for yt-dlp too.
        let hdr = match raw.dynamic_range.as_deref() {
            None | Some("SDR") => 0,
            Some("HLG") => 2,
            Some("HDR10") => 3,
            Some("HDR10+") => 4,
            Some("HDR12") => 5,
            Some("DV") => 6,
            Some(_) => 1,
        };
        let side = |side: Option<f64>| side.filter(|side| *side >= 1.0).map(|side| side as u32);
        Stream {
            vcodec: codec(raw.vcodec),
            acodec: codec(raw.acodec),
            channels: raw.audio_channels,
            ext: raw.ext.unwrap_or_default(),
            protocol: raw.protocol.unwrap_or_default(),
            width: side(raw.width),
            height: side(raw.height),
            preference: raw.preference.map_or(-1, |preference| preference as i64),
            hdr,
            bytes: raw.size.bytes(),
        }
    }
}

impl From<Raw> for Media {
    fn from(raw: Raw) -> Media {
        let page = raw.page().unwrap_or_default();
        let is_list = raw.entries.is_some();
        let formats = raw.formats.unwrap_or_default();
        let language = language(raw.language, &formats);
        let streams: Vec<Stream> = formats
            .into_iter()
            .filter(|format| format.has_drm != Some(Value::Bool(true)))
            .map(Stream::from)
            .collect();
        let usual = offers(&streams, false);
        let heights: Vec<_> = usual.iter().map(|o| (o.height, o.bytes)).collect();
        let sizes_for_editing = offers(&streams, true)
            .into_iter()
            .map(|offer| (offer.height, offer.bytes))
            .filter(|size| !heights.contains(size))
            .collect();
        let mut found = Vec::new();
        collect(
            raw.entries.unwrap_or_default(),
            &page,
            Place::Top,
            &mut found,
        );
        Media {
            title: shorten(
                raw.title
                    .or_else(|| raw.id.clone())
                    .unwrap_or_else(|| page.clone()),
            ),
            id: shorten(raw.id.unwrap_or_default()),
            site: site(&raw.webpage_url_domain.unwrap_or_default()),
            seconds: seconds(raw.duration),
            live: raw.is_live == Some(true),
            thumbnail: picture(raw.thumbnail, raw.thumbnails),
            heights,
            sizes_for_editing,
            other_endings: usual
                .into_iter()
                .filter(|offer| offer.ending != "mp4" && !offer.ending.is_empty())
                .map(|offer| (offer.height, shorten(offer.ending)))
                .collect(),
            language,
            subs: subs(raw.subtitles, raw.automatic_captions),
            in_playlist: !is_list && raw.original_url.is_some_and(|url| names_playlist(&url)),
            entries: entries(found),
            page,
            author: None,
            file: None,
        }
    }
}

impl Raw {
    fn is_link(&self) -> bool {
        matches!(self.kind.as_deref(), Some("url" | "url_transparent"))
    }

    /// The `url` of anything but a link is the media itself, often signed, so it is no page.
    fn page(&self) -> Option<String> {
        let url = self.url.as_ref().filter(|_| self.is_link());
        [self.webpage_url.as_ref(), url]
            .into_iter()
            .flatten()
            .find(|url| is_web_address(url))
            .cloned()
    }
}

/// Where a list stands in the page it came from.
#[derive(Clone, Copy)]
enum Place {
    /// It is all the page gives.
    Top,
    /// It lies inside other lists, at this number in each of them.
    Always(u32),
    /// The numbers on the way to it differ.
    Mixed,
}

impl Place {
    fn then(self, number: u32) -> Place {
        match self {
            Place::Top => Place::Always(number),
            Place::Always(before) if before == number => self,
            Place::Always(_) | Place::Mixed => Place::Mixed,
        }
    }
}

/// A video of a playlist, before it is settled by which address it is fetched.
struct Found {
    raw: Raw,
    own_page: Option<String>,
    /// The page of the list around it, and its place there.
    list_page: String,
    place: Place,
}

/// Lists inside lists become one. Holes count too, as yt-dlp numbers them.
fn collect(list: Vec<Option<Raw>>, list_page: &str, place: Place, found: &mut Vec<Found>) {
    for (number, raw) in (1..).zip(list) {
        let Some(mut raw) = raw else { continue };
        let place = place.then(number);
        let own_page = raw.page();
        if let Some(inner) = raw.entries.take() {
            // A list with a page of its own is numbered from there.
            match own_page.filter(|page| page != list_page) {
                Some(page) => collect(inner, &page, Place::Top, found),
                None => collect(inner, list_page, place, found),
            }
        } else {
            found.push(Found {
                raw,
                own_page,
                list_page: list_page.to_owned(),
                place,
            });
        }
    }
}

/// Gives each video the address that leads to it alone, or to its page and its place there.
///
/// yt-dlp uses `--playlist-items` again in every list inside a list. So a place in an inner list
/// can be named only if the number is the same on every level. Other videos are left out, since
/// a wrong one would be saved in their stead.
fn entries(found: Vec<Found>) -> Vec<Entry> {
    let mut uses: HashMap<String, usize> = HashMap::new();
    for page in found.iter().filter_map(|video| video.own_page.clone()) {
        *uses.entry(page).or_default() += 1;
    }
    let settle = |video: Found| {
        let Found { raw, place, .. } = video;
        // The same link twice is the same video twice, and a number would mean nothing there.
        let alone = |page: &String| {
            *page != video.list_page && (raw.is_link() || uses.get(page) == Some(&1))
        };
        let (page, item) = match (video.own_page.filter(alone), place) {
            (Some(page), _) => (page, None),
            (None, Place::Always(number)) if !video.list_page.is_empty() => {
                (video.list_page, Some(number))
            }
            (None, _) => return None,
        };
        Some(Entry {
            title: shorten(raw.title.or(raw.id).unwrap_or_else(|| page.clone())),
            seconds: seconds(raw.duration),
            thumbnail: picture(raw.thumbnail, raw.thumbnails),
            page,
            item,
            file: None,
        })
    };
    found.into_iter().filter_map(settle).collect()
}

/// The host without a name and a password before it: "me:secret@host".
fn site(host: &str) -> String {
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    shorten(host.into())
}

pub(crate) fn seconds(duration: Option<f64>) -> Option<u64> {
    duration
        .filter(|seconds| *seconds >= 0.0)
        .map(|seconds| seconds.round() as u64)
}

/// Whether an address may hold more than the way to a picture. A signature stands behind a question
/// mark, or in the path as "name=value".
fn is_signed(url: &Option<String>) -> bool {
    url.as_ref()
        .is_none_or(|url| url.contains(['?', '#', '@', '=', ';', '~', '%', ',']))
}

/// A video with several sound tracks names the one it was made with.
fn language(of_video: Option<String>, formats: &[RawFormat]) -> Option<String> {
    let original = formats
        .iter()
        .filter(|format| format.language_preference >= Some(10.0))
        .find_map(|format| format.language.clone());
    let plain = |code: &String| !code.is_empty() && code.len() <= LONGEST_TEXT;
    original.or(of_video).filter(plain)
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
            .filter(|lang| lang != "live_chat" && lang.len() <= LONGEST_TEXT)
            .map(move |lang| SubChoice { lang, auto })
    };
    list(normal, false).chain(list(auto, true)).collect()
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
