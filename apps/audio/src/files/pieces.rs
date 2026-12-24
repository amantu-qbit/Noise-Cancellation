//! Finds a way through MP4 files that were written piece by piece, as browsers do it.
//!
//! Every piece has a table in front that tells about the packets in it. Where one of these is
//! damaged, the reader of Symphonia gives up, or it passes over the piece without a word. It does
//! not look at the time either that is written there, but takes every piece for the next one.

use super::boxes::{boxes, inside, is_new, known, number, place, range, sound};
use super::chunks::{Kind, SLACK};
use super::sizes::{self, Row};
use super::source::{Delay, Patch, View, Window};
use super::tags;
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
/// Packets of a piece whose lengths are corrected, at most.
const MANY: usize = 1 << 16;

/// The track with the sound.
struct Track {
    id: u32,
    /// The numbers of the others.
    others: Vec<u32>,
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
    /// How many packets it has, and how many steps these have together.
    packets: u64,
    steps: u64,
    /// Where the steps of a packet are written, and how many they are. There is one entry for each
    /// packet, or one for all of them.
    lengths: Vec<(u64, u64)>,
    /// The place in the file from which it counts those of its packets, and where that is written.
    base: Option<(u64, u64)>,
    /// Where the number of its track is written, if no track has the one that is there.
    stray: Option<u64>,
    runs: Vec<Run>,
}

/// Packets that lie one behind the other.
#[derive(Clone, Copy)]
struct Run {
    /// How far behind the base they begin, and where that is written.
    offset: Option<(u64, u64)>,
    /// Where their sizes are written.
    sizes: Option<Row>,
}

/// Follows the time from piece to piece.
struct Clock {
    /// Steps that the reader counts, by how much it is late, and the time at which it has begun.
    count: u64,
    late: i64,
    origin: Option<u64>,
    /// The latest piece with sound, and by how much that came later than the reader thinks.
    latest: Option<(Piece, i64)>,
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
    let mut clock = Clock {
        count: track.begin,
        late: 0,
        origin: None,
        latest: None,
    };
    // The sound of the latest piece, the size of which may be wrong, and the table that tells of
    // the one that is to come.
    let (mut latest, mut due) = (None, None);
    // Whether the tables tell where they are themselves.
    let mut is_told = false;
    let mut is_hurt = false;
    while place < file.size() {
        let chunk = Kind::Mp4.chunk(file, place)?;
        let name = chunk.as_ref().map_or([0; 4], |chunk| chunk.name);
        if name == *b"ftyp" || tags::skip(file, place)? > place {
            view.end = Some(place);
            break;
        }
        let ends = chunk.as_ref().map(|chunk| match chunk.count {
            Some(count) => chunk.begin.saturating_add(count),
            None => file.size(),
        });
        let end = ends.filter(|&end| end <= file.size());
        let begins = chunk.as_ref().map_or(place, |chunk| chunk.begin);
        // The name of a table may be damaged, and then there is one that is much like it.
        let is_between = BETWEEN.contains(&&name);
        let table = match end {
            Some(end) if !is_between || name == *b"moov" => piece(file, begins..end, &track)?,
            _ => None,
        };
        let is_table = table.is_some();
        let piece = table.or_else(|| is_between.then(Piece::default));
        if let (Some(piece), Some(end)) = (piece, end) {
            if is_table && name != TABLE {
                view.patches.push(Patch {
                    place: place + 4,
                    bytes: TABLE.to_vec(),
                });
            }
            view.patches.extend(piece.stray.map(|place| Patch {
                place,
                bytes: track.id.to_be_bytes().to_vec(),
            }));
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
            let own = due.take().filter(|_| name == *b"mdat");
            if let Some((piece, own)) = clock.latest.as_ref().map(|(piece, _)| piece).zip(own) {
                // If something else follows, this is where it really ends.
                let is_sure = end == file.size() || Kind::Mp4.chunk(file, end)?.is_some();
                if is_sure && view.patches.len() <= sizes::MOST {
                    let base = piece.base.filter(|_| !is_told);
                    let base = base.map_or(own, |(base, _)| begin.saturating_add(base));
                    let patches = piece.fit(file, begin, (own, base), begins..end)?;
                    view.patches.extend(patches);
                }
            }
            if piece.packets > 0 {
                clock.follow(piece, &track, is_hurt, &mut view);
                (due, is_hurt) = (Some(place), false);
            }
            latest = (name == *b"mdat").then_some(place);
            place = end;
            continue;
        }
        let from = latest.take().unwrap_or(place);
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
            let is_strange = due.is_none() && left > SLACK && !file.is_blank(place)?;
            view.has_more = name == TABLE || is_strange;
        }
        break;
    }
    view.patches.sort_by_key(|patch| patch.place);
    Ok(Some(view))
}

impl Clock {
    /// Take note of the next piece with sound. In front of it, something may be damaged.
    fn follow(&mut self, piece: Piece, track: &Track, is_hurt: bool, view: &mut View) {
        let time = piece.time.map(|time| {
            let first = if is_hurt { track.begin } else { time };
            time.saturating_sub(*self.origin.get_or_insert(first)) as i64
        });
        let more = |clock: &Self| {
            let due = (clock.count - track.begin) as i64 + clock.late;
            time.map(|time| time.saturating_sub(due))
        };
        // Some clocks are a bit unsteady.
        let slack = track.rate as i64 / 10;
        if let Some(more) = more(self) {
            if more < -slack || more > slack && !is_hurt {
                self.correct(more, &piece, slack, view);
            }
        }
        let more = more(self);
        let least = if is_hurt { slack / 50 } else { slack };
        let is_late = more.map_or(is_hurt, |more| more > least);
        let jump = more.filter(|_| is_late).unwrap_or(0);
        if is_late {
            self.late += jump;
            view.delays.push(Delay {
                from: self.count as i64,
                late: self.late,
                is_hurt,
            });
        }
        self.count = (self.count + piece.steps).min(MOST);
        self.latest = Some((piece, jump));
    }

    /// The next piece begins `more` steps behind the end of the latest one, or before that if there
    /// are less than none. Something that the latest one says may be wrong. Put it right, if it is
    /// clear what that is.
    fn correct(&mut self, more: i64, next: &Piece, slack: i64, view: &mut View) {
        let Some((latest, jump)) = self.latest.take() else {
            return;
        };
        if (jump + more).abs() <= slack {
            // It was the time at which it begins.
            view.delays.pop();
            self.late -= jump;
            return;
        }
        let longest = latest.lengths.iter().max_by_key(|(_, steps)| *steps);
        let Some(&(place, longest)) = longest.filter(|_| latest.lengths.len() <= MANY) else {
            return;
        };
        let mut steps = latest.steps.saturating_add_signed(more);
        let corrected = if latest.lengths.len() > 1 && longest as i64 > -more && more < 0 {
            // A single packet is said to be too long.
            vec![(place, longest.saturating_add_signed(more))]
        } else {
            // All of them are, or they are too short, if those of the next piece are different.
            let usual = next.steps / next.packets;
            let is_usual = |length: u64| length.abs_diff(usual) <= usual / 8;
            let length = steps / latest.packets;
            if !is_usual(length) || is_usual(latest.steps / latest.packets) {
                return;
            }
            steps = length * latest.packets;
            let places = latest.lengths.iter().map(|(place, _)| *place);
            places.map(|place| (place, length)).collect()
        };
        view.patches
            .extend(corrected.iter().map(|&(place, steps)| Patch {
                place,
                bytes: (steps as u32).to_be_bytes().to_vec(),
            }));
        self.count = self.count.saturating_sub(latest.steps) + steps;
    }
}

impl Piece {
    /// What corrects the places and the sizes of its packets, if these are not in the `sound` that
    /// follows. The piece begins at `own`, the file at `begin`, and places are counted from `base`.
    fn fit(
        &self,
        file: &mut Window,
        begin: u64,
        (own, base): (u64, u64),
        sound: Range<u64>,
    ) -> io::Result<Vec<Patch>> {
        let &[Run {
            offset,
            sizes: Some(sizes),
        }] = &self.runs[..]
        else {
            return Ok(Vec::new());
        };
        let mut patches = Vec::new();
        let from = |base: u64| base.saturating_add(offset.map_or(0, |(offset, _)| offset));
        let mut start = from(base);
        let is_exact = sizes.sum(file)? == sound.end - sound.start;
        if !sound.contains(&start) || is_exact && start != sound.start {
            let correct = |place, number: u64, width: usize| Patch {
                place,
                bytes: number.to_be_bytes()[8 - width..].to_vec(),
            };
            match (self.base, offset) {
                (Some((_, place)), _) if from(own) == sound.start => {
                    patches.push(correct(place, own - begin, 8));
                }
                (_, Some((_, place))) if base <= sound.start => {
                    patches.push(correct(place, sound.start - base, 4));
                }
                _ => return Ok(patches),
            }
            start = sound.start;
        }
        patches.extend(sizes.fit(file, sound.end - start)?);
        Ok(patches)
    }
}

impl Track {
    /// The first track with sound that comes in pieces.
    fn find(file: &mut Window, places: Range<u64>) -> io::Result<Option<Self>> {
        let all = boxes(file, places)?.unwrap_or_default();
        let Some(pieces) = inside(file, &all, b"mvex")? else {
            return Ok(None);
        };
        for (_, places) in all.iter().filter(|(name, _)| name == b"trak") {
            let Some([about, media, tables]) = sound(file, places.clone())? else {
                continue;
            };
            let (Some(head), Some(clock)) = (place(&about, b"tkhd"), place(&media, b"mdhd")) else {
                continue;
            };
            // Two dates are in front of what matters.
            let [id, rate] = [head, clock].map(|place| {
                let dates = if is_new(file, place)? { 16 } else { 8 };
                number(file, place + 4 + dates, 4)
            });
            let (id, rate) = (id?, rate?);
            let (mut usual, mut others) = (0, Vec::new());
            for (_, places) in pieces.iter().filter(|(name, _)| name == b"trex") {
                let other = number(file, places.start + 4, 4)?;
                if other == id {
                    usual = number(file, places.start + 12, 4)?;
                } else {
                    others.push(other as u32);
                }
            }
            let mut begin = 0u64;
            if let Some((_, places)) = tables.iter().find(|(name, _)| name == b"stts") {
                for place in (places.start + 8..places.end).step_by(8) {
                    let steps = number(file, place, 4)? * number(file, place + 4, 4)?;
                    begin = begin.saturating_add(steps).min(MOST);
                }
            }
            return Ok(Some(Self {
                id: id as u32,
                others,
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
    let (mut is_there, mut is_stray) = (false, false);
    for (_, places) in all.iter().filter(|(name, _)| name == b"traf") {
        let Some(all) = known(file, places.clone(), &IN_TRACK)? else {
            return Ok(None);
        };
        let Some(places) = range(&all, b"tfhd") else {
            return Ok(None);
        };
        let head = places.start;
        let bits = number(file, head, 4)?;
        // What is in it depends on these.
        if places.end != head + 8 + 8 * (bits & 1) + 4 * (bits & 0x3A).count_ones() as u64 {
            return Ok(None);
        }
        let id = number(file, head + 4, 4)? as u32;
        if id != track.id {
            is_stray |= !track.others.contains(&id);
            if !is_stray || !track.others.is_empty() {
                continue;
            }
            // There is only one that it can belong to.
            piece.stray = Some(head + 4);
        }
        is_there = true;
        if bits & 1 != 0 {
            piece.base = Some((number(file, head + 8, 8)?, head + 8));
        }
        let (mut usual, mut same) = (track.usual, None);
        let place_of_usual = head + 8 + 8 * (bits & 1) + 2 * (bits & 2);
        if bits & 8 != 0 {
            usual = number(file, place_of_usual, 4)?;
            same = Some((place_of_usual, usual));
        }
        let size = (bits & 0x10 != 0).then_some(place_of_usual + (bits & 8) / 2);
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
                    let place = first + packet * width;
                    let length = number(file, place, 4)?;
                    if piece.lengths.len() <= MANY {
                        piece.lengths.push((place, length));
                    }
                    steps += length;
                }
            } else {
                piece.lengths.extend(same.take());
            }
            piece.packets += count;
            piece.steps = piece.steps.saturating_add(steps).min(MOST);
            let sizes = match bits & 0x200 {
                0 => size.map(|place| (place, 0)),
                _ => Some((first + 4 * (bits >> 8 & 1), width)),
            };
            let offset = match bits & 1 {
                0 => None,
                _ => Some((number(file, places.start + 8, 4)?, places.start + 8)),
            };
            piece.runs.push(Run {
                offset,
                sizes: sizes.map(|(place, step)| Row { place, step, count }),
            });
        }
    }
    // If none of the numbers is that of the track, the one that no track has may stand for it.
    Ok((is_there || !is_stray).then_some(piece))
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
