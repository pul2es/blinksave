//! Whether what the server sent is a page, or breaks off, told by its own first bytes and sizes. This
//! is done before anything is joined, since a joined file hides it, and then only the bad pieces
//! have to be fetched again.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use super::stream::{self, PACKET, ends_early, is_stream};
use super::work_dir::{PIECE, files, size};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fault {
    /// A network that asks for a sign-in answers everything with a page of its own.
    Page,
    Cut,
    Empty,
    /// A few bytes too many after the pieces, which nothing can be joined to. They are cut off.
    Rest,
}

/// What has to be fetched again.
pub(super) struct Bad {
    pub fault: Fault,
    /// The file it belongs to. Picture and sound can be two.
    pub media: String,
    /// To be deleted.
    pub files: Vec<PathBuf>,
    /// The file as a whole is meant, not some of its pieces.
    pub all: bool,
}

/// The pieces that seemed to break off, by their names.
#[derive(Default)]
pub(super) struct Cuts {
    seen: BTreeMap<String, Seen>,
    /// The clock of the site jumps between some pieces.
    has_jump: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Seen {
    /// Its bytes, or for a gap where it is in time: a server can make a piece anew with another
    /// size.
    mark: u64,
    /// Told by the piece alone. Otherwise the next one only does not follow on it.
    is_sure: bool,
}

impl Cuts {
    /// A piece came broken twice in the same way.
    pub fn are_broken(&self) -> bool {
        self.seen.values().any(|seen| seen.is_sure)
    }

    /// A gap came twice in the same place, or the clock jumps, so it is the site's own.
    pub fn are_gaps(&self) -> bool {
        self.has_jump || self.seen.values().any(|seen| !seen.is_sure)
    }
}

/// Looks at a file that yt-dlp calls finished, and at its pieces if there are any. If a piece that
/// seems to break off comes with the same size again, or with a gap in the same place, the site has
/// it so, and the joined file decides. Only such pieces stay in `cuts`.
pub(super) fn inspect(dir: &Path, media: &str, cuts: &mut Cuts) -> Option<Bad> {
    let ending = media.rsplit('.').next().unwrap_or_default();
    if SUBTITLES.contains(&ending) {
        return None;
    }
    let joined = dir.join(media);
    let pieces = pieces(dir, media);
    let bad = |fault, files: Vec<PathBuf>, all| {
        let files = files.into_iter().chain([joined.clone()]).collect();
        let media = media.to_owned();
        Some(Bad {
            fault,
            media,
            files,
            all,
        })
    };

    let pages = pieces.iter().filter(|piece| piece.look == Look::Page);
    let pages: Vec<PathBuf> = pages.map(|piece| piece.path.clone()).collect();
    if !pages.is_empty() {
        return bad(Fault::Page, pages, false);
    }
    let whole = look(&joined, false);
    let (mut broken, has_jump) = broken(&pieces, &joined);
    cuts.has_jump |= has_jump;
    // Some sites split a file wherever it suits them.
    let odd = broken.values().filter(|(_, seen)| seen.is_sure).count();
    if pieces.len() > 3 && odd * 2 > pieces.len() && whole == Look::Fine {
        broken.retain(|_, (_, seen)| !seen.is_sure);
    }
    cuts.seen
        .retain(|name, _| broken.contains_key(name) || !name.starts_with(media));
    let has_sure = broken.values().any(|(_, seen)| seen.is_sure);
    let new: Vec<PathBuf> = broken
        .into_iter()
        .filter(|(name, (_, seen))| cuts.seen.insert(name.clone(), *seen) != Some(*seen))
        .map(|(_, (path, _))| path)
        .collect();
    if !new.is_empty() {
        return bad(Fault::Cut, new, false);
    }
    // A few bytes after each piece of a stream add up.
    let has_rest = pieces
        .iter()
        .any(|piece| piece.kind == Kind::Stream && piece.has_rest());
    let all: Vec<PathBuf> = pieces.into_iter().map(|piece| piece.path).collect();
    match whole {
        Look::Page => bad(Fault::Page, all, true),
        Look::Cut if !has_rest => bad(Fault::Cut, all, true),
        // A piece that breaks off swallows the beginning of the next one.
        Look::Odd if has_sure => bad(Fault::Cut, all, true),
        Look::Odd if drop_rests(&all) => bad(Fault::Rest, Vec::new(), false),
        _ => None,
    }
}

/// Looks for the piece that yt-dlp could not join to the others.
pub(super) fn inspect_unjoined(dir: &Path) -> Option<Bad> {
    let files = files(dir);
    let media: BTreeSet<&str> = (files.iter())
        .filter_map(|(name, _)| Some(&name[..name.find(PIECE)?]))
        .collect();
    media.into_iter().find_map(|media| {
        let pieces = pieces(dir, media);
        let find = |is_bad: &dyn Fn(&Piece) -> bool| -> Vec<PathBuf> {
            let found = pieces.iter().filter(|piece| is_bad(piece));
            found.map(|piece| piece.path.clone()).collect()
        };
        let pages = find(&|piece| piece.look == Look::Page);
        let (fault, files) = if pages.is_empty() {
            // If it is encrypted, it comes in blocks.
            let is_cut = |piece: &Piece| {
                piece.bytes == 0
                    || (piece.kind == Kind::Other && !piece.bytes.is_multiple_of(BLOCK))
            };
            (Fault::Cut, find(&is_cut))
        } else {
            (Fault::Page, pages)
        };
        // They come to light one after the other, so each counts for itself.
        let media = files.first()?.to_string_lossy().into_owned();
        Some(Bad {
            fault,
            media,
            files,
            all: false,
        })
    })
}

struct Piece {
    name: String,
    path: PathBuf,
    bytes: u64,
    look: Look,
    kind: Kind,
}

impl Piece {
    fn has_rest(&self) -> bool {
        (1..=REST).contains(&(self.bytes % PACKET as u64))
    }
}

/// What a piece begins like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Stream,
    Boxes,
    /// Also what is encrypted.
    Other,
}

fn kind(path: &Path) -> Kind {
    let mut start = Vec::new();
    let read = File::open(path).and_then(|file| file.take(512).read_to_end(&mut start));
    match read {
        Ok(_) if is_stream(&start) => Kind::Stream,
        Ok(_) if start.get(4..8).is_some_and(is_box) => Kind::Boxes,
        _ => Kind::Other,
    }
}

/// In their order.
fn pieces(dir: &Path, media: &str) -> Vec<Piece> {
    let mut found: Vec<(u64, Piece)> = files(dir)
        .into_iter()
        .filter_map(|(name, path)| {
            let number = name.strip_prefix(media)?.strip_prefix(PIECE)?;
            let number = number.parse().ok()?;
            let piece = Piece {
                bytes: size(&path).unwrap_or(0),
                look: look(&path, true),
                kind: kind(&path),
                name,
                path,
            };
            Some((number, piece))
        })
        .collect();
    found.sort_by_key(|(number, _)| *number);
    found.into_iter().map(|(_, piece)| piece).collect()
}

/// Bytes in one block of AES.
const BLOCK: u64 = 16;

/// All that seem to break off.
fn broken(pieces: &[Piece], joined: &Path) -> (BTreeMap<String, (PathBuf, Seen)>, bool) {
    let most = |of: Kind| pieces.iter().filter(|p| p.kind == of).count() * 2 > pieces.len();
    let usual = [Kind::Stream, Kind::Boxes].into_iter().find(|of| most(*of));
    // What was encrypted is a stream only when it is joined.
    let is_locked = usual.is_none() && kind(joined) == Kind::Stream;
    let packet = PACKET as u64;
    let is_sure = |piece: &Piece| {
        // One to sixteen bytes are added.
        let fits = (piece.bytes.max(1) - 1) / packet * packet + BLOCK >= piece.bytes;
        let fits = fits && piece.bytes.is_multiple_of(BLOCK);
        // A list can have encrypted and clear pieces.
        let is_mixed = usual == Some(Kind::Stream) && piece.kind == Kind::Other && fits;
        piece.look == Look::Cut
            || usual.is_some_and(|usual| piece.kind != usual) && !is_mixed
            || is_locked && piece.kind != Kind::Stream && !fits
    };
    let mut found = BTreeMap::new();
    let mut add = |piece: &Piece, mark, is_sure| {
        let seen = (piece.path.clone(), Seen { mark, is_sure });
        found.entry(piece.name.clone()).or_insert(seen);
    };
    for piece in pieces.iter().filter(|piece| is_sure(piece)) {
        add(piece, piece.bytes, true);
    }
    let mut has_jump = false;
    if usual == Some(Kind::Stream) {
        // One that cannot be read counts as none, and then nothing is compared with it.
        let read = |piece: &Piece| stream::Piece::open(&piece.path).unwrap_or_default();
        let streams: Vec<stream::Piece> = pieces.iter().map(read).collect();
        let (early, jumps) = ends_early(&streams);
        has_jump = jumps;
        for at in early {
            add(&pieces[at], streams[at].end(), false);
        }
    }
    (found, has_jump)
}

/// Subtitles can be pages of their own.
const SUBTITLES: [&str; 13] = [
    "vtt", "srt", "ttml", "dfxp", "ass", "ssa", "json", "json3", "srv1", "srv2", "srv3", "xml",
    "lrc",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Look {
    /// Or nothing that this can tell.
    Fine,
    /// Something in it is not what such a file holds.
    Odd,
    Page,
    Cut,
}

/// So few bytes at the end, such as a line break, are not a part that breaks off. If they are, the
/// packets of the joined file tell it.
const REST: u64 = 7;

fn look(path: &Path, is_piece: bool) -> Look {
    let look = || -> io::Result<Look> {
        let mut file = File::open(path)?;
        let length = file.metadata()?.len();
        let mut start = Vec::new();
        (&mut file).take(512).read_to_end(&mut start)?;
        if is_page(&start) {
            return Ok(Look::Page);
        }
        if start.get(4..8).is_some_and(is_box) {
            return Ok(boxes(&mut file, length)?.0);
        }
        if start.starts_with(&EBML) || start.starts_with(&CLUSTER) {
            return elements(&mut file, length, is_piece);
        }
        if is_piece && (start.starts_with(b"ID3") || is_adts(&start)) {
            let mut bytes = start;
            file.seek(SeekFrom::Start(bytes.len() as u64))?;
            file.read_to_end(&mut bytes)?;
            return Ok(frames(&bytes));
        }
        let is_empty = is_piece && length == 0;
        let rest = length % PACKET as u64;
        Ok(
            if is_empty || (length > REST && is_stream(&start) && rest > REST) {
                Look::Cut
            } else {
                Look::Fine
            },
        )
    };
    // Whoever holds the file does not make it bad.
    look().unwrap_or(Look::Fine)
}

/// The head of a frame of raw AAC.
fn is_adts(bytes: &[u8]) -> bool {
    matches!(bytes, [0xFF, second, ..] if second & 0xF6 == 0xF0)
}

/// The frames of raw AAC, with notes between them.
fn frames(bytes: &[u8]) -> Look {
    let mut rest = bytes;
    while !rest.is_empty() {
        let size = match rest {
            [b'I', b'D', b'3', _, _, _, a, b, c, d, ..] => {
                let size = [a, b, c, d]
                    .iter()
                    .fold(0, |all, x| all << 7 | usize::from(**x));
                10 + size
            }
            [_, _, _, a, b, c, _, ..] if is_adts(rest) => {
                usize::from(a & 3) << 11 | usize::from(*b) << 3 | usize::from(c >> 5)
            }
            _ if is_adts(rest) => return Look::Cut,
            _ => return Look::Fine,
        };
        match rest.get(size..) {
            Some(next) if size >= 7 => rest = next,
            Some(_) => return Look::Fine,
            None => return Look::Cut,
        }
    }
    Look::Fine
}

/// HTML, XML or JSON. Media hold bytes at once that no text has.
fn is_page(start: &[u8]) -> bool {
    let text = start.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(start);
    let text = text.trim_ascii_start();
    let is_text = |byte: &u8| *byte >= b' ' || b"\t\r\n\x0C".contains(byte);
    matches!(text, [b'<' | b'{' | b'[', _, _, _, ..]) && text.iter().all(is_text)
}

/// The boxes that lie side by side in an MP4 or in a piece of one.
const BOXES: [&[u8; 4]; 15] = [
    b"ftyp", b"styp", b"moov", b"moof", b"mdat", b"sidx", b"ssix", b"free", b"skip", b"wide",
    b"emsg", b"prft", b"mfra", b"meta", b"uuid",
];

fn is_box(kind: &[u8]) -> bool {
    BOXES.iter().any(|known| known.as_slice() == kind)
}

/// Cuts off what is too short for a box at the end of the files. Tells whether there was any.
fn drop_rests(files: &[PathBuf]) -> bool {
    let drop = |path: &PathBuf| -> io::Result<bool> {
        if kind(path) != Kind::Boxes {
            return Ok(false);
        }
        let mut file = File::options().read(true).write(true).open(path)?;
        let length = file.metadata()?.len();
        let (look, end) = boxes(&mut file, length)?;
        let has_rest = look == Look::Fine && end < length;
        if has_rest {
            file.set_len(end)?;
        }
        Ok(has_rest)
    };
    let dropped = files.iter().filter(|path| drop(path).unwrap_or(false));
    dropped.count() > 0
}

/// Also where the last whole box ends.
fn boxes(file: &mut File, length: u64) -> io::Result<(Look, u64)> {
    let mut at = 0;
    let mut before = [0; 4];
    while at < length {
        // It announces what comes after it.
        if length - at <= REST {
            let is_rest = before != *b"moof";
            return Ok((if is_rest { Look::Fine } else { Look::Cut }, at));
        }
        file.seek(SeekFrom::Start(at))?;
        let mut head = [0; 8];
        file.read_exact(&mut head)?;
        let kind = [head[4], head[5], head[6], head[7]];
        if !is_box(&kind) {
            return Ok((Look::Odd, at));
        }
        let size = match u32::from_be_bytes([head[0], head[1], head[2], head[3]]) {
            // It goes to the end.
            0 => return Ok((Look::Fine, length)),
            1 if length - at < 16 => return Ok((Look::Cut, at)),
            1 => {
                let mut long = [0; 8];
                file.read_exact(&mut long)?;
                u64::from_be_bytes(long)
            }
            size => size.into(),
        };
        if size < 8 {
            return Ok((Look::Odd, at));
        }
        if size > length - at {
            return Ok((Look::Cut, at));
        }
        at += size;
        before = kind;
    }
    let look = if before == *b"moof" {
        Look::Cut
    } else {
        Look::Fine
    };
    Ok((look, at))
}

const EBML: [u8; 4] = [0x1A, 0x45, 0xDF, 0xA3];
const SEGMENT: [u8; 4] = [0x18, 0x53, 0x80, 0x67];
const CLUSTER: [u8; 4] = [0x1F, 0x43, 0xB6, 0x75];

/// The outermost elements of Matroska and WebM. All of these have a name of four bytes.
fn elements(file: &mut File, length: u64, is_piece: bool) -> io::Result<Look> {
    let mut at = 0;
    while length.saturating_sub(at) > 12 {
        file.seek(SeekFrom::Start(at))?;
        let mut head = [0; 12];
        file.read_exact(&mut head)?;
        let name = [head[0], head[1], head[2], head[3]];
        if ![EBML, SEGMENT, CLUSTER].contains(&name) {
            return Ok(Look::Fine);
        }
        // The first piece can hold the head of the whole file, with the size of the whole.
        if is_piece && name == SEGMENT {
            return Ok(Look::Fine);
        }
        let bytes = head[4].leading_zeros() as usize + 1;
        if bytes > 8 {
            return Ok(Look::Odd);
        }
        let first = u64::from(head[4]) & ((1 << (8 - bytes)) - 1);
        let size = (head[5..4 + bytes].iter()).fold(first, |all, byte| all << 8 | u64::from(*byte));
        if size == (1 << (7 * bytes)) - 1 {
            // Not known when it was written.
            return Ok(Look::Fine);
        }
        let end = at + 4 + bytes as u64 + size;
        if end > length {
            return Ok(Look::Cut);
        }
        at = end;
    }
    Ok(Look::Fine)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_and_a_cut_are_told_by_the_bytes() {
        let path = std::env::temp_dir().join(format!("blinksave-whole-{}", std::process::id()));
        let looks = |bytes: &[u8]| {
            std::fs::write(&path, bytes).unwrap();
            look(&path, false)
        };
        let piece = [
            &b"\0\0\0\x0Cstyp____\0\0\0\x0Cmoof____\0\0\0\x10mdat"[..],
            &[7; 8],
        ]
        .concat();
        assert_eq!(looks(&piece), Look::Fine);
        // In the middle of a box, and between two that belong together.
        for end in [piece.len() - 1, 27, 24] {
            assert_eq!(looks(&piece[..end]), Look::Cut, "{end}");
        }
        assert_eq!(looks(&[&piece[..], &[0xFF; 9]].concat()), Look::Odd);

        let film = [&EBML[..], &[0x81, 0], &SEGMENT, &[0x40, 9], &[0; 20]].concat();
        assert_eq!(looks(&film[..21]), Look::Fine);
        assert_eq!(looks(&film[..20]), Look::Cut);
        let unknown = [&EBML[..], &[0x81, 0], &SEGMENT, &[0xFF], &[0; 20]].concat();
        assert_eq!(looks(&unknown), Look::Fine);

        let mut stream = vec![0; 376];
        (stream[0], stream[188]) = (0x47, 0x47);
        assert_eq!(looks(&stream), Look::Fine);
        assert_eq!(looks(&stream[..300]), Look::Cut);
        for rest in [&b"\n"[..], b"\0\0\0", b"1234567"] {
            assert_eq!(looks(&[&stream[..], rest].concat()), Look::Fine);
            assert_eq!(looks(&[&piece[..], rest].concat()), Look::Fine);
        }

        let sound = [
            &b"ID3\x04\0\0\0\0\0\x02__"[..],
            &[0xFF, 0xF1, 0x50, 0x80, 1, 0x3F, 0xFC, 7, 7],
        ];
        let sound = [sound[0], sound[1], sound[1]].concat();
        assert_eq!(frames(&sound), Look::Fine);
        assert_eq!(frames(&[&sound[..], b"\n"].concat()), Look::Fine);
        assert_eq!(frames(&sound[..sound.len() - 1]), Look::Cut);
        assert_eq!(frames(&sound[..sound.len() - 5]), Look::Cut);

        for page in [
            "\u{feff}\r\n <!DOCTYPE html><p>é",
            "{\"error\": 1}",
            "<Error/>",
        ] {
            assert_eq!(looks(page.as_bytes()), Look::Page);
        }
        for other in [&b"<\x01\x02\x03\x04"[..], b"film", b"", b"WEBVTT"] {
            assert_eq!(looks(other), Look::Fine);
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_gap_that_comes_twice_is_the_sites_own() {
        let dir = std::env::temp_dir().join(format!("blinksave-gap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut counts = [0; 2];
        let mut whole: Vec<Vec<u8>> = (0..5)
            .map(|n| stream::tests::piece(n * 20, &mut counts))
            .collect();
        let put = |pieces: &[Vec<u8>]| {
            for (n, bytes) in pieces.iter().enumerate() {
                std::fs::write(dir.join(format!("media.1.mp4.part-Frag{}", n + 1)), bytes).unwrap();
            }
            std::fs::write(dir.join("media.1.mp4"), pieces.concat()).unwrap();
        };
        let mut cuts = Cuts::default();
        let mut look = || inspect(&dir, "media.1.mp4", &mut cuts).map(|bad| bad.files);
        let third = [dir.join("media.1.mp4.part-Frag3"), dir.join("media.1.mp4")];

        // Cut off once, at the end of a packet.
        let good = whole[2].clone();
        whole[2].truncate(20 * PACKET);
        put(&whole);
        assert_eq!(look().unwrap(), third);
        let cut = std::mem::replace(&mut whole[2], good);
        put(&whole);
        assert_eq!(look(), None);
        // Then at another place, and there always, though not always of the same size.
        whole[2] = cut;
        put(&whole);
        assert_eq!(look().unwrap(), third);
        whole[2].truncate(8 * PACKET);
        put(&whole);
        assert_eq!(look().unwrap(), third);
        // A packet that belongs to nothing.
        whole[2].extend([&[0x47, 0x1F, 0xFF, 0x10][..], &[0xFF; 184]].concat());
        put(&whole);
        assert_eq!(look(), None);
        assert!(cuts.are_gaps() && !cuts.are_broken());

        // Encrypted and clear pieces in one list, more of the ones and of the others.
        for clear in [2, 3] {
            for (n, bytes) in whole.iter().enumerate() {
                let locked = vec![0x99; (bytes.len() / BLOCK as usize + 1) * BLOCK as usize];
                let bytes = if n < clear { bytes } else { &locked };
                std::fs::write(dir.join(format!("media.1.mp4.part-Frag{}", n + 1)), bytes).unwrap();
            }
            let (broken, _) = broken(&pieces(&dir, "media.1.mp4"), &dir.join("media.1.mp4"));
            assert!(broken.values().all(|(_, seen)| !seen.is_sure), "{clear}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
