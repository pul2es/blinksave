//! Whether something is missing between the pieces of an MPEG stream (.ts). ffmpeg stretches what is
//! left over such a hole, so it is plain only here, in the pieces themselves.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

pub(super) const PACKET: usize = 188;
const SYNC: u8 = 0x47;
/// Ticks of its clock in a second. The clock has 33 bits.
const SECOND: i64 = 90_000;
const CLOCK: i64 = 1 << 33;
/// Of a long piece only the beginning and the end are read.
const HEAD: u64 = 4096 * PACKET as u64;
const TAIL: u64 = 8192 * PACKET as u64;

pub(super) fn is_stream(start: &[u8]) -> bool {
    start.first() == Some(&SYNC) && start.get(PACKET).is_none_or(|byte| *byte == SYNC)
}

/// One stream of picture or sound, as far as it goes in one piece.
#[derive(Clone, Debug)]
struct Track {
    is_sound: bool,
    first: i64,
    last: i64,
    /// How many times were read, how far apart the first and the last of them are, and the widest
    /// step from one to the next.
    times: i64,
    span: i64,
    widest: i64,
    /// Every packet is counted with four bits.
    counts: (u8, u8),
    /// Whether the last block says how long it is, and the bytes that are missing in it.
    is_told: bool,
    missing: i64,
    /// The last block goes on to the end of its last packet. A whole one is hardly ever that long,
    /// and the rest is filled up.
    is_open: bool,
}

impl Track {
    fn step(&self) -> Option<i64> {
        (self.times > 1).then(|| self.span / (self.times - 1))
    }

    /// Whether its last block breaks off.
    fn is_cut(&self) -> bool {
        if self.is_told {
            self.missing > 0
        } else {
            self.is_open && !self.is_sound
        }
    }
}

#[derive(Default)]
pub(super) struct Piece(BTreeMap<u16, Track>);

impl Piece {
    pub fn open(path: &Path) -> io::Result<Piece> {
        let mut file = File::open(path)?;
        let length = file.metadata()?.len();
        if length <= HEAD + TAIL {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            return Ok(Piece::read(&bytes));
        }
        let mut head = vec![0; HEAD as usize];
        file.read_exact(&mut head)?;
        let packet = PACKET as u64;
        file.seek(SeekFrom::Start(length / packet * packet - TAIL))?;
        let mut tail = Vec::new();
        file.read_to_end(&mut tail)?;
        let mut head = Piece::read(&head);
        for (id, end) in Piece::read(&tail).0 {
            if let Some(track) = head.0.get_mut(&id) {
                let first = (track.first, track.counts.0);
                *track = end;
                (track.first, track.counts.0) = first;
            }
        }
        Ok(head)
    }

    fn read(bytes: &[u8]) -> Piece {
        let mut tracks: BTreeMap<u16, Track> = BTreeMap::new();
        for packet in bytes.as_chunks::<PACKET>().0 {
            if packet[0] != SYNC || packet[3] & 0x10 == 0 {
                continue;
            }
            let id = u16::from(packet[1] & 0x1F) << 8 | u16::from(packet[2]);
            let count = packet[3] & 0x0F;
            let is_filled = packet[3] & 0x20 != 0;
            let start = if is_filled {
                5 + usize::from(packet[4])
            } else {
                4
            };
            let Some(load) = packet.get(start..) else {
                continue;
            };
            let begins = packet[1] & 0x40 != 0;
            if let Some(track) = tracks.get_mut(&id) {
                track.counts.1 = count;
                track.missing -= load.len() as i64;
                track.is_open = !is_filled;
            }
            let Some((is_sound, told, at)) = begins.then(|| block(load)).flatten() else {
                continue;
            };
            let track = tracks.entry(id).or_insert(Track {
                is_sound,
                first: at,
                last: at,
                times: 0,
                span: 0,
                widest: 0,
                counts: (count, count),
                is_told: false,
                missing: 0,
                is_open: false,
            });
            let step = after(track.last, at);
            if step > 0 {
                track.widest = track.widest.max(step);
                track.last = at;
            }
            if after(track.first, at) < 0 {
                track.first = at;
            }
            track.times += 1;
            track.span = after(track.first, track.last);
            // If it is too long for that, its length is not told.
            track.is_told = told > 0;
            track.missing = told - load.len() as i64;
            track.is_open = !is_filled;
        }
        Piece(tracks)
    }

    /// Where its picture and sound end, as one number to compare.
    pub fn end(&self) -> u64 {
        let ends = self.0.values().map(|track| track.last as u64);
        ends.fold(0, |all, end| all.wrapping_mul(31).wrapping_add(end))
    }

    /// The end of the sound after that of the picture.
    fn lag(&self) -> Option<i64> {
        let last = |sound| {
            let mut tracks = self.0.values();
            tracks.find(|track| track.is_sound == sound).map(|t| t.last)
        };
        Some(after(last(false)?, last(true)?))
    }
}

/// The beginning of a block of picture or sound: which of them, its bytes in all, and its time.
fn block(load: &[u8]) -> Option<(bool, i64, i64)> {
    let [0, 0, 1, kind @ 0xC0..=0xEF, a, b, _, flags, _, time @ ..] = load else {
        return None;
    };
    let time = time.get(..5).filter(|_| flags & 0x80 != 0)?;
    let part = |at: usize| i64::from(time[at]);
    let at = (part(0) >> 1 & 7) << 30
        | part(1) << 22
        | (part(2) >> 1) << 15
        | part(3) << 7
        | part(4) >> 1;
    let told = i64::from(*a) << 8 | i64::from(*b);
    let told = if told == 0 { 0 } else { told + 6 };
    Some((*kind < 0xE0, told, at))
}

/// From one time to another. The clock begins anew after a day.
fn after(from: i64, to: i64) -> i64 {
    (to - from + CLOCK / 2).rem_euclid(CLOCK) - CLOCK / 2
}

/// The pieces, by their place among these, after which something seems to be missing. A site can
/// have such gaps of its own. Also whether the clock jumps between any two, as it does where another
/// film follows.
pub(super) fn ends_early(pieces: &[Piece]) -> (Vec<usize>, bool) {
    let borders: Vec<(&Piece, &Piece)> = pieces.iter().zip(pieces.iter().skip(1)).collect();
    let spans = pieces.iter().flat_map(|piece| piece.0.values());
    let longest = spans.map(|track| track.span).max().unwrap_or(0);
    // More than was ever in one piece: another film follows, such as an advertisement.
    let is_jump = |gap: i64| gap < -longest - SECOND || gap > 2 * longest + 10 * SECOND;
    let breaks = |id: u16, (one, next): &(&Piece, &Piece)| {
        let (one, next) = (one.0.get(&id)?, next.0.get(&id)?);
        let is_break = (one.counts.1 + 1) & 0x0F != next.counts.0;
        (!is_jump(after(one.last, next.first))).then_some(is_break)
    };
    // Some sites count anew in each piece.
    let ids = pieces.iter().flat_map(|piece| piece.0.keys().copied());
    let counted: BTreeMap<u16, bool> = ids
        .map(|id| {
            let all: Vec<bool> = borders.iter().filter_map(|b| breaks(id, b)).collect();
            let broken = all.iter().filter(|is_break| **is_break).count();
            (id, broken * 2 <= all.len())
        })
        .collect();

    let is_early = |border: &(&Piece, &Piece)| {
        let (one, next) = border;
        let both = one
            .0
            .iter()
            .filter_map(|(id, a)| Some((*id, a, next.0.get(id)?)));
        let both: Vec<(u16, &Track, &Track)> = both.collect();
        let has_sound = both.iter().any(|(_, track, _)| track.is_sound);
        both.into_iter().any(|(id, a, b)| {
            let gap = after(a.last, b.first);
            if is_jump(gap) {
                return false;
            }
            let step = a.step().into_iter().chain(b.step()).max();
            let is_wide = step.is_some_and(|step| {
                let widest = a.widest.max(b.widest);
                let usual = if a.is_sound { widest.max(step) } else { step };
                gap > usual * 3 / 2 + SECOND / 200
            });
            // A still picture may stay for long, if the sound goes on.
            (a.is_sound || !has_sound) && is_wide
                || a.is_cut() && (a.is_sound || breaks(id, border) == Some(true))
                || counted.get(&id) == Some(&true) && breaks(id, border) == Some(true)
        })
    };
    let mut early: Vec<usize> = (0..borders.len())
        .filter(|at| is_early(&borders[*at]))
        .collect();

    // Before another film nothing tells whether it is whole.
    let jumps = |(one, next): &(&Piece, &Piece)| {
        let mut both = one
            .0
            .iter()
            .filter_map(|(id, a)| Some((a, next.0.get(id)?)));
        both.any(|(a, b)| is_jump(after(a.last, b.first)))
    };
    let jumps: Vec<usize> = (0..borders.len())
        .filter(|at| jumps(&borders[*at]))
        .collect();
    let has_jump = !jumps.is_empty();
    early.extend(jumps);

    // Nothing follows the last one.
    if let Some(last) = pieces.last() {
        let mut lags: Vec<i64> = pieces.iter().filter_map(Piece::lag).collect();
        lags.sort_unstable();
        let usual = lags.get(lags.len() / 2).copied().unwrap_or(0);
        let is_odd = |lag: i64| (lag - usual).abs() > SECOND;
        let mut tracks = last.0.values();
        if tracks.any(Track::is_cut) || last.lag().is_some_and(is_odd) {
            early.push(pieces.len() - 1);
        }
    }
    (early, has_jump)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Two seconds of picture, a frame each 0.1 s in three packets, with sound of one packet.
    /// `at` in tenths of a second. `counts` go on from piece to piece.
    pub fn piece(at: i64, counts: &mut [u8; 2]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for n in 0..20 {
            for (id, kind, packets) in [(0, 0xE0, 3), (1, 0xC0, 1)] {
                let time = (at + n) * SECOND / 10;
                for part in 0..packets {
                    let is_last = part + 1 == packets;
                    let begin: u8 = if part == 0 { 0x40 } else { 0 };
                    let fill: u8 = if is_last { 0x30 } else { 0x10 };
                    let mut packet = vec![SYNC, begin | 1, id as u8, fill | counts[id]];
                    counts[id] = (counts[id] + 1) & 0x0F;
                    if is_last {
                        packet.extend([9, 0]);
                        packet.extend([0xFF; 8]);
                    }
                    if part == 0 {
                        let told = if kind == 0xC0 { 174 - 6 } else { 0 };
                        packet.extend([0, 0, 1, kind, 0, told, 0x80, 0x80, 5]);
                        packet.extend([
                            0x21 | (time >> 29) as u8 & 0x0E,
                            (time >> 22) as u8,
                            (time >> 14) as u8 | 1,
                            (time >> 7) as u8,
                            (time << 1) as u8 | 1,
                        ]);
                    }
                    packet.resize(PACKET, 7);
                    bytes.extend(packet);
                }
            }
        }
        bytes
    }

    #[test]
    fn a_piece_that_ends_early_is_told_by_its_times_and_counts() {
        let mut counts = [0; 2];
        let whole: Vec<Vec<u8>> = (0..5).map(|n| piece(n * 20, &mut counts)).collect();
        let early = |pieces: &[Vec<u8>]| {
            let pieces: Vec<Piece> = pieces.iter().map(|bytes| Piece::read(bytes)).collect();
            ends_early(&pieces).0
        };
        assert_eq!(early(&whole), [0; 0]);
        // Of the last frame only the sound can be missing, or the end of its picture.
        for packets in [1, 2, 7, 16, 30, 64, 78] {
            for n in [0, 2, 4] {
                let mut cut = whole.clone();
                cut[n].truncate(whole[n].len() - packets * PACKET);
                // The end of the last piece is only as sure as its last packets.
                if n < 4 || packets % 4 != 0 && packets != 1 {
                    assert_eq!(early(&cut), [n], "{packets} packets of piece {n}");
                }
            }
        }
        // A frame without its sound, which goes on: only the counts tell it.
        let mut cut = whole.clone();
        let frame = whole[1].len() - 4 * PACKET;
        cut[1].drain(frame..frame + 3 * PACKET);
        assert_eq!(early(&cut), [1]);
        // All of them, with less than a frame in each.
        let cut: Vec<Vec<u8>> = whole.iter().map(|one| one[..2 * PACKET].to_vec()).collect();
        assert_eq!(early(&cut), [0, 1, 2, 3, 4]);
        // An advertisement with a clock of its own, counted anew.
        let mut jump = whole.clone();
        jump[2] = piece(50_000, &mut [3, 9]);
        assert_eq!(early(&jump), [1, 2]);
        let jump: Vec<Piece> = jump.iter().map(|bytes| Piece::read(bytes)).collect();
        assert!(ends_early(&jump).1);
        // A site that counts anew in each piece.
        let anew: Vec<Vec<u8>> = (0..5)
            .map(|n| piece(n * 20, &mut [n as u8 * 3; 2]))
            .collect();
        assert_eq!(early(&anew), [0; 0]);
        // The clock begins anew.
        let end = CLOCK * 10 / SECOND;
        let mut counts = [0; 2];
        let turn: Vec<Vec<u8>> = (0..3)
            .map(|n| piece(end - 30 + n * 20, &mut counts))
            .collect();
        assert_eq!(early(&turn), [0; 0]);
    }
}
