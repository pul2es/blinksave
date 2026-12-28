//! Whether what the server sent is a page, or breaks off, told by its own first bytes and sizes. This
//! is done before anything is joined, since a joined file hides it, and then only the bad pieces
//! have to be fetched again.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use super::work_dir::{PIECE, files, size};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fault {
    /// A network that asks for a sign-in answers everything with a page of its own.
    Page,
    Cut,
}

/// What has to be fetched again.
pub(super) struct Bad {
    pub fault: Fault,
    /// To be deleted.
    pub files: Vec<PathBuf>,
    /// The file as a whole is meant, not some of its pieces.
    pub all: bool,
}

/// Looks at a file that yt-dlp calls finished, and at its pieces if there are any. `cut` holds the
/// sizes of pieces that seemed to break off before. The same size again means that the site has
/// them so, and then the joined file decides. Only those that still break off stay in it.
pub(super) fn inspect(dir: &Path, media: &str, cut: &mut BTreeMap<String, u64>) -> Option<Bad> {
    let ending = media.rsplit('.').next().unwrap_or_default();
    if SUBTITLES.contains(&ending) {
        return None;
    }
    let joined = dir.join(media);
    let is_piece = |name: &str| {
        let rest = name.strip_prefix(media);
        rest.is_some_and(|rest| rest.starts_with(PIECE)) && !name.ends_with(".part")
    };
    let pieces: Vec<_> = files(dir)
        .into_iter()
        .filter(|(name, _)| is_piece(name))
        .map(|(name, path)| (look(&path, true), name, path))
        .collect();
    let with = |looks: Look| {
        let found = pieces.iter().filter(move |(look, ..)| *look == looks);
        found.map(|(_, name, path)| (name.clone(), path.clone()))
    };
    let bad = |fault, files: Vec<PathBuf>, all| {
        let files = files.into_iter().chain([joined.clone()]).collect();
        Some(Bad { fault, files, all })
    };

    let pages: Vec<PathBuf> = with(Look::Page).map(|(_, path)| path).collect();
    if !pages.is_empty() {
        return bad(Fault::Page, pages, false);
    }
    let broken: Vec<_> = with(Look::Cut).collect();
    // Some sites split a file wherever it suits them.
    let is_split = pieces.len() > 3 && broken.len() * 2 > pieces.len();
    let is_broken = |name: &String| !is_split && broken.iter().any(|(other, _)| other == name);
    cut.retain(|name, _| is_broken(name) || !name.starts_with(media));
    if !is_split {
        let is_new = |(name, path): &&(String, PathBuf)| {
            let size = size(path).unwrap_or(0);
            cut.insert(name.clone(), size) != Some(size)
        };
        let new: Vec<PathBuf> = (broken.iter().filter(is_new))
            .map(|(_, path)| path.clone())
            .collect();
        if !new.is_empty() {
            return bad(Fault::Cut, new, false);
        }
    }
    let all = pieces.iter().map(|(.., path)| path.clone()).collect();
    match look(&joined, false) {
        Look::Page => bad(Fault::Page, all, true),
        Look::Cut => bad(Fault::Cut, all, true),
        // A piece that breaks off swallows the beginning of the next one.
        Look::Odd if !broken.is_empty() => bad(Fault::Cut, all, true),
        Look::Odd | Look::Fine => None,
    }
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
            return boxes(&mut file, length);
        }
        if start.starts_with(&EBML) || start.starts_with(&CLUSTER) {
            return elements(&mut file, length, is_piece);
        }
        let is_stream = start.first() == Some(&0x47) && start.get(188) == Some(&0x47);
        Ok(if is_stream && length % 188 != 0 {
            Look::Cut
        } else {
            Look::Fine
        })
    };
    // Whoever holds the file does not make it bad.
    look().unwrap_or(Look::Fine)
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

fn boxes(file: &mut File, length: u64) -> io::Result<Look> {
    let mut at = 0;
    let mut before = [0; 4];
    while at < length {
        if length - at < 8 {
            return Ok(Look::Cut);
        }
        file.seek(SeekFrom::Start(at))?;
        let mut head = [0; 8];
        file.read_exact(&mut head)?;
        let kind = [head[4], head[5], head[6], head[7]];
        if !is_box(&kind) {
            return Ok(Look::Odd);
        }
        let size = match u32::from_be_bytes([head[0], head[1], head[2], head[3]]) {
            // It goes to the end.
            0 => return Ok(Look::Fine),
            1 if length - at < 16 => return Ok(Look::Cut),
            1 => {
                let mut long = [0; 8];
                file.read_exact(&mut long)?;
                u64::from_be_bytes(long)
            }
            size => size.into(),
        };
        if size < 8 {
            return Ok(Look::Odd);
        }
        if size > length - at {
            return Ok(Look::Cut);
        }
        at += size;
        before = kind;
    }
    // It announces what comes after it.
    Ok(if before == *b"moof" {
        Look::Cut
    } else {
        Look::Fine
    })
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
}
