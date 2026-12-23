//! Finds a way through MP4 files that were written piece by piece, as browsers do it.
//!
//! Every piece has a table in front that tells about the packets in it. Where one of these is
//! damaged, the reader of Symphonia gives up, or it passes over the piece without a word. It does
//! not look at the time either that is written there, but takes every piece for the next one.

use super::chunks::{Kind, SLACK};
use super::source::{Delay, Patch, View, Window};
use std::io;
use std::ops::Range;

/// How the table of a piece begins, behind its size.
const TABLE: &[u8] = b"moof";
/// What may be between the pieces, beside their tables. A program that has come to its end may tell
/// everything once more.
const BETWEEN: [&[u8; 4]; 14] = [
    b"mdat", b"styp", b"sidx", b"ssix", b"prft", b"emsg", b"free", b"skip", b"wide", b"uuid",
    b"mfra", b"meta", b"udta", b"moov",
];
/// What may be in a table, and in the part of it that is about a single track.
const IN_TABLE: [&[u8; 4]; 6] = [b"mfhd", b"traf", b"pssh", b"meta", b"uuid", b"free"];
const IN_TRACK: [&[u8; 4]; 12] = [
    b"tfhd", b"tfdt", b"trun", b"sbgp", b"sgpd", b"subs", b"saiz", b"saio", b"senc", b"uuid",
    b"meta", b"free",
];

/// More steps than there are in any file. It leaves room to count on.
const MOST: u64 = 1 << 53;

/// A box, as the parts of these files are called, by its name and by the place of what is in it.
type Boxed = ([u8; 4], Range<u64>);

/// The track with the sound.
struct Track {
    id: u32,
    /// Steps of its time in a second.
    rate: u64,
    /// Steps of a packet, if nothing else is said of it.
    usual: u64,
    /// Steps of the sound that comes before the first piece.
    begin: u64,
}

/// What is in a piece of the track with the sound.
#[derive(Default)]
struct Piece {
    /// The step at which it begins, if it says so.
    time: Option<u64>,
    steps: u64,
    /// The place in the file from which it counts those of its packets, and where that is written.
    base: Option<(u64, u64)>,
}

/// What a reader has to see of the file that begins at `begin`, if it was written piece by piece.
/// What it says about itself as a whole is in `places`.
pub fn view(file: &mut Window, begin: u64, places: Range<u64>) -> io::Result<Option<View>> {
    let mut place = places.end;
    let Some(track) = Track::find(file, places)? else {
        return Ok(None);
    };
    let mut view = View {
        begin,
        ..View::default()
    };
    // Steps that the reader counts, by how much it is late, and the time at which it has begun.
    let (mut count, mut late, mut origin) = (track.begin, 0, None);
    // The sound of the latest piece, the size of which may be wrong, and whether it is to come.
    let (mut sound, mut is_due) = (None, false);
    // Whether the tables tell where they are themselves.
    let mut is_told = false;
    let mut is_hurt = false;
    while place < file.size() {
        let chunk = Kind::Mp4.chunk(file, place)?;
        let name = chunk.as_ref().map_or([0; 4], |chunk| chunk.name);
        if name == *b"ftyp" {
            view.end = Some(place);
            break;
        }
        let ends = chunk.as_ref().map(|chunk| match chunk.count {
            Some(count) => chunk.begin.saturating_add(count),
            None => file.size(),
        });
        let end = ends.filter(|&end| end <= file.size());
        let begins = chunk.as_ref().map_or(place, |chunk| chunk.begin);
        let piece = match end {
            Some(end) if name == TABLE => piece(file, begins..end, &track)?,
            Some(_) if BETWEEN.contains(&&name) => Some(Piece::default()),
            _ => None,
        };
        if let (Some(piece), Some(end)) = (piece, end) {
            if let Some((base, written)) = piece.base {
                let own = place - begin;
                is_told |= base == own;
                // If something is missing in the file, everything behind it has moved.
                if is_told && base != own {
                    view.patches.push(Patch {
                        place: written,
                        bytes: own.to_be_bytes().to_vec(),
                    });
                }
            }
            is_due = piece.steps > 0;
            if is_due {
                let due = count - track.begin;
                let time = piece.time.map(|time| {
                    let first = if is_hurt { track.begin } else { time };
                    time.saturating_sub(*origin.get_or_insert(first))
                });
                let more = time.map(|time| (time as i64).saturating_sub(due as i64 + late));
                // Some clocks are a bit unsteady.
                let least = track.rate as i64 / if is_hurt { 500 } else { 10 };
                if more.map_or(is_hurt, |more| more > least) {
                    late += more.unwrap_or(0);
                    view.delays.push(Delay {
                        from: count as i64,
                        late,
                        is_hurt,
                    });
                }
                (count, is_hurt) = ((count + piece.steps).min(MOST), false);
            }
            sound = (name == *b"mdat").then_some(place);
            place = end;
            continue;
        }
        let from = sound.take().unwrap_or(place);
        if let Some(to) = search(file, from + 8, &track)? {
            view.patches.push(hide(from, to));
            (place, is_hurt) = (to, true);
            continue;
        }
        // Nothing follows any more.
        let left = file.size() - place;
        if let Some(chunk) = chunk.filter(|chunk| chunk.name == *b"mdat") {
            chunk.cut(Kind::Mp4, file.size(), &mut view);
        } else if left >= 8 {
            view.patches.push(hide(place, file.size()));
            view.has_more = name == TABLE || left > SLACK && !is_due && !file.is_blank(place)?;
        }
        break;
    }
    Ok(Some(view))
}

impl Track {
    /// The first track with sound that comes in pieces.
    fn find(file: &mut Window, places: Range<u64>) -> io::Result<Option<Self>> {
        let all = boxes(file, places)?.unwrap_or_default();
        let Some(pieces) = inside(file, &all, b"mvex")? else {
            return Ok(None);
        };
        for (_, places) in all.iter().filter(|(name, _)| name == b"trak") {
            let about = boxes(file, places.clone())?.unwrap_or_default();
            let media = inside(file, &about, b"mdia")?.unwrap_or_default();
            let kind =
                place(&media, b"hdlr").map(|place| file.at(place + 8, 4).map(<[u8]>::to_vec));
            if kind.transpose()?.as_deref() != Some(b"soun") {
                continue;
            }
            let (Some(head), Some(clock)) = (place(&about, b"tkhd"), place(&media, b"mdhd")) else {
                continue;
            };
            // Two dates are in front of what matters.
            let [id, rate] = [head, clock].map(|place| {
                let dates = if is_new(file, place)? { 16 } else { 8 };
                number(file, place + 4 + dates, 4)
            });
            let (id, rate) = (id?, rate?);
            let mut usual = 0;
            for (_, places) in pieces.iter().filter(|(name, _)| name == b"trex") {
                if number(file, places.start + 4, 4)? == id {
                    usual = number(file, places.start + 12, 4)?;
                }
            }
            let parts = inside(file, &media, b"minf")?.unwrap_or_default();
            let tables = inside(file, &parts, b"stbl")?.unwrap_or_default();
            let mut begin = 0u64;
            if let Some((_, places)) = tables.iter().find(|(name, _)| name == b"stts") {
                for place in (places.start + 8..places.end).step_by(8) {
                    let steps = number(file, place, 4)? * number(file, place + 4, 4)?;
                    begin = begin.saturating_add(steps).min(MOST);
                }
            }
            return Ok(Some(Self {
                id: id as u32,
                rate,
                usual,
                begin,
            }));
        }
        Ok(None)
    }
}

/// What the table in `places` tells. Nothing if it is damaged.
fn piece(file: &mut Window, places: Range<u64>, track: &Track) -> io::Result<Option<Piece>> {
    let mut piece = Piece::default();
    let Some(all) = known(file, places, &IN_TABLE)? else {
        return Ok(None);
    };
    if place(&all, b"mfhd").is_none() {
        return Ok(None);
    }
    for (_, places) in all.iter().filter(|(name, _)| name == b"traf") {
        let Some(all) = known(file, places.clone(), &IN_TRACK)? else {
            return Ok(None);
        };
        let Some(head) = place(&all, b"tfhd") else {
            return Ok(None);
        };
        if number(file, head + 4, 4)? as u32 != track.id {
            continue;
        }
        let bits = number(file, head, 4)?;
        if bits & 1 != 0 {
            piece.base = Some((number(file, head + 8, 8)?, head + 8));
        }
        let usual = if bits & 8 != 0 {
            number(file, head + 8 + 8 * (bits & 1) + 2 * (bits & 2), 4)?
        } else {
            track.usual
        };
        if let Some(time) = place(&all, b"tfdt") {
            let width = if is_new(file, time)? { 8 } else { 4 };
            let time = number(file, time + 4, width)?.min(MOST);
            piece.time.get_or_insert(time);
        }
        for (_, places) in all.iter().filter(|(name, _)| name == b"trun") {
            let bits = number(file, places.start, 4)?;
            let count = number(file, places.start + 4, 4)?;
            let first = places.start + 8 + 4 * (bits & 1) + (bits & 4);
            // Everything that is said of a packet takes four bytes.
            let width = 4 * (bits & 0xF00).count_ones() as u64;
            if first + count * width != places.end {
                return Ok(None);
            }
            let mut steps = count * usual;
            if bits & 0x100 != 0 {
                steps = 0;
                for packet in 0..count {
                    steps = steps.saturating_add(number(file, first + packet * width, 4)?);
                }
            }
            piece.steps = piece.steps.saturating_add(steps).min(MOST);
        }
    }
    Ok(Some(piece))
}

/// The next place from `place` on where a piece begins, or another file.
fn search(file: &mut Window, mut place: u64, track: &Track) -> io::Result<Option<u64>> {
    loop {
        let table = file.find(TABLE, place + 4, u64::MAX)?;
        let mut other = place + 4;
        while let Some(found) = file.find(b"ftyp", other, table.unwrap_or(u64::MAX))? {
            let head = Kind::Mp4.chunk(file, found - 4)?;
            if head.is_some_and(|head| head.count.is_some_and(|count| count < SLACK)) {
                return Ok(Some(found - 4));
            }
            other = found + 1;
        }
        let Some(found) = table else {
            return Ok(None);
        };
        if let Some(chunk) = Kind::Mp4.chunk(file, found - 4)? {
            let end = chunk.begin.saturating_add(chunk.count.unwrap_or(0));
            if end <= file.size() && piece(file, chunk.begin..end, track)?.is_some() {
                return Ok(Some(found - 4));
            }
        }
        place = found;
    }
}

/// What makes everything between `from` and `to` a box that the reader passes over. The packets
/// in it are still found by those who know where they are.
fn hide(from: u64, to: u64) -> Patch {
    let size = to - from;
    let mut bytes = match u32::try_from(size) {
        Ok(size) => size.to_be_bytes().to_vec(),
        Err(_) => vec![0, 0, 0, 1],
    };
    bytes.extend(b"mdat");
    if size > u32::MAX as u64 {
        bytes.extend(size.to_be_bytes());
    }
    Patch { place: from, bytes }
}

/// The boxes in `places`, if there is nothing else.
fn boxes(file: &mut Window, places: Range<u64>) -> io::Result<Option<Vec<Boxed>>> {
    let mut all = Vec::new();
    let mut place = places.start;
    while place < places.end {
        let Some(chunk) = Kind::Mp4.chunk(file, place)? else {
            return Ok(None);
        };
        let end = chunk.begin.saturating_add(chunk.count.unwrap_or(u64::MAX));
        if end > places.end {
            return Ok(None);
        }
        all.push((chunk.name, chunk.begin..end));
        place = end;
    }
    Ok(Some(all))
}

/// The same, if all of their names are among `names`.
fn known(
    file: &mut Window,
    places: Range<u64>,
    names: &[&[u8; 4]],
) -> io::Result<Option<Vec<Boxed>>> {
    let all = boxes(file, places)?;
    Ok(all.filter(|all| all.iter().all(|(name, _)| names.contains(&name))))
}

/// The boxes in that one of `all` which has the name `name`.
fn inside(file: &mut Window, all: &[Boxed], name: &[u8; 4]) -> io::Result<Option<Vec<Boxed>>> {
    match all.iter().find(|(there, _)| there == name) {
        Some((_, places)) => boxes(file, places.clone()),
        None => Ok(None),
    }
}

/// Where that begins which is in the box with the name `name`.
fn place(all: &[Boxed], name: &[u8; 4]) -> Option<u64> {
    let found = all.iter().find(|(there, _)| there == name);
    found.map(|(_, places)| places.start)
}

/// Whether the box at `place` is of the second version, which has room for higher numbers.
fn is_new(file: &mut Window, place: u64) -> io::Result<bool> {
    Ok(number(file, place, 1)? == 1)
}

/// The number at `place` that has `width` bytes.
fn number(file: &mut Window, place: u64, width: usize) -> io::Result<u64> {
    let bytes = file.at(place, width)?;
    Ok(bytes.iter().fold(0, |sum, &byte| sum << 8 | byte as u64))
}
