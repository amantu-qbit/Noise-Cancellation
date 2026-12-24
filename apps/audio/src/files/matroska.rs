//! Finds a way through damaged Matroska files, which WebM files are as well.
//!
//! Such a file is a chain of elements, each with an identifier and its size. Where one of these is
//! damaged, the reader of Symphonia loses its way, often for good. Here the chain is taken up again
//! behind the damage, and what lies in between is hidden from the reader.

use super::source::{Delay, Patch, View, Window};
use std::io;
use std::path::Path;

/// The elements that hold most of the others. What is in them follows right behind.
const SEGMENT: u32 = 0x1853_8067;
const CLUSTER: u32 = 0x1F43_B675;
/// The time of a cluster, and all that holds a number in it: also its place, the size of the one
/// before, and a check sum.
const TIME: u32 = 0xE7;
const NUMBERS: [u32; 4] = [TIME, 0xA7, 0xAB, 0xBF];
/// A piece of sound or picture, on its own and with more about it.
const BLOCK: u32 = 0xA3;
const GROUP: u32 = 0xA0;
/// They tell where in the file the others are, which may not be true behind a damage.
const SIGNPOSTS: [u32; 2] = [0x114D_9B74, 0x1C53_BB6B];
/// An element that is passed over.
const VOID: u32 = 0xEC;
/// A block of a track that no file has. The reader takes it for an error and goes on, so that it
/// shows where something is damaged.
const LOST: [u8; 6] = [BLOCK as u8, 0x84, 0xFE, 0, 0, 0];
/// How such a file begins.
const HEADER: u32 = 0x1A45_DFA3;
/// All others outside of the clusters: what is said about the file and its tracks, attachments,
/// chapters and tags.
const OUTSIDE: [u32; 5] = [
    0x1549_A966,
    0x1654_AE6B,
    0x1941_A469,
    0x1043_A770,
    0x1254_C367,
];
/// All others in a cluster: silent tracks, and secret blocks.
const INSIDE: [u32; 2] = [0x5854, 0xAF];

/// Elements in a row that have to make sense for the chain to be taken up again.
const CERTAIN: usize = 3;
/// Bytes that the beginning of a cluster has at most.
const FRONT: u64 = 32;
/// Bytes at the end of a file in which the last block is.
const TAIL: usize = 1 << 18;

struct Element {
    id: u32,
    /// Bytes of the identifier, and those of the size.
    head: [usize; 2],
    /// Bytes of what is in it, if it says so.
    size: Option<u64>,
}

impl Element {
    /// The element at `place`, if there is one that makes sense.
    fn at(file: &mut Window, place: u64) -> io::Result<Option<Self>> {
        let end = file.size();
        let bytes = file.at(place, 12)?;
        let Some((id, name)) = number(bytes, true).filter(|(_, name)| *name <= 4) else {
            return Ok(None);
        };
        let Some((size, width)) = number(&bytes[name..], false) else {
            return Ok(None);
        };
        // All bits set says that the size is not known.
        let size = (size != u64::MAX >> (64 - 7 * width)).then_some(size);
        let element = Self {
            id: id as u32,
            head: [name, width],
            size,
        };
        let known = element.is_inside()
            || element.is_parent()
            || element.id == HEADER
            || SIGNPOSTS.contains(&element.id)
            || OUTSIDE.contains(&element.id);
        let is_long = NUMBERS.contains(&element.id) && element.size > Some(8);
        let fits = !is_long && element.next(place).is_some_and(|next| next <= end);
        Ok((known && fits).then_some(element))
    }

    /// Where the next element is.
    fn next(&self, place: u64) -> Option<u64> {
        let inside = place + (self.head[0] + self.head[1]) as u64;
        if self.is_parent() {
            Some(inside)
        } else {
            inside.checked_add(self.size?)
        }
    }

    /// Whether the elements in it are looked at one by one.
    fn is_parent(&self) -> bool {
        matches!(self.id, SEGMENT | CLUSTER)
    }

    /// Whether it may be in a cluster.
    fn is_inside(&self) -> bool {
        let is_block = [BLOCK, GROUP].contains(&self.id);
        is_block || self.id == VOID || NUMBERS.contains(&self.id) || INSIDE.contains(&self.id)
    }
}

/// A number the way it is written in these files: the zeros in front tell how many bytes it has.
/// Identifiers keep the bit behind those zeros. Returns the number of bytes as well.
fn number(bytes: &[u8], whole: bool) -> Option<(u64, usize)> {
    let width = bytes.first()?.leading_zeros() as usize + 1;
    let bytes = bytes.get(..width).filter(|_| width <= 8)?;
    let number = bytes.iter().fold(0, |sum, &byte| sum << 8 | byte as u64);
    let mark = if whole { 0 } else { 1 << (7 * width) };
    Some((number ^ mark, width))
}

/// A stretch of a file that makes no sense.
struct Damage {
    from: u64,
    to: u64,
    /// Where it begins for sure. The block before that may be whole.
    begin: u64,
    /// Whether it is in a cluster, where the reader can be made to notice it.
    is_inside: bool,
    /// Whether a cluster has begun there, outside of another one, whose time comes next.
    is_front: bool,
    /// The time of the cluster that has begun there, if that is lost as well.
    time: Option<i64>,
}

/// The time of the blocks with the sound.
#[derive(Default)]
struct Clock {
    /// That of the cluster. Its blocks count from there.
    cluster: i64,
    /// That of the latest block, and from the one before to it.
    last: i64,
    step: i64,
    /// Whether the next block is the first in a cluster, or the first behind a damage.
    is_new: bool,
    is_lost: bool,
    /// The longest step in a cluster, and whether some in the present one were much longer than
    /// those before.
    longest: i64,
    is_apart: bool,
    /// The damage in which the present cluster has begun, the time of the one before, and that of
    /// its first block if nothing is missing. What is right is known when the next one begins.
    unknown: Option<(usize, i64, i64)>,
    /// Where the time of the present cluster is written, and in how many bytes. The same with that
    /// time, if there is a gap in front of the cluster.
    written: (u64, usize),
    late: Option<((u64, usize), i64)>,
}

/// What a reader has to see of the file that begins at `begin`, so that it finds everything that
/// is not damaged. The number of the track with the sound helps, if it is known.
pub fn view(path: &Path, begin: u64, track: Option<u32>) -> io::Result<View> {
    let mut file = Window::open(path)?;
    let mut view = View {
        begin,
        ..View::default()
    };
    let first = Element::at(&mut file, begin)?;
    if first.is_none_or(|first| first.id != HEADER) {
        return Ok(view);
    }
    let (mut patches, mut damages) = (Vec::<Patch>::new(), Vec::new());
    // The latest block, whether a cluster has begun, and where that says it ends.
    let (mut block, mut is_open, mut end) = (None, false, None);
    // The latest cluster, as long as it has not told its time.
    let mut cluster = None;
    let mut clock = Clock::default();
    let mut is_right = true;
    let mut place = begin;
    while place < file.size() {
        let is_complete = end == Some(place);
        if is_complete {
            (is_open, end) = (false, None);
        }
        let Some(element) = Element::at(&mut file, place)? else {
            // The block before may have a wrong size, or lack a part.
            let mut from = block.take().filter(|_| !is_complete).unwrap_or(place);
            let mut sure = place;
            if let Some(cluster) = cluster.take() {
                // Without its time, the reader has no use for anything that is in it.
                (from, sure) = (cluster, cluster);
                patches.retain(|patch| patch.place < from);
                (is_open, clock.is_new) = (false, false);
            }
            let to = search(&mut file, from + 2)?;
            damages.push(Damage {
                from,
                to,
                // If the chain goes on before that, the block has said that it is too long.
                begin: if sure < to { sure } else { from },
                is_inside: is_open,
                is_front: false,
                time: None,
            });
            clock.is_lost = true;
            place = to;
            continue;
        };
        if element.id == HEADER && place > begin {
            view.end = Some(place);
            break;
        }
        let next = element.next(place).unwrap_or(file.size());
        if !element.is_inside() {
            // If a cluster ends too early and its blocks lie apart, some of them are missing.
            view.is_hurt |= end.is_some_and(|end| end > place) && clock.is_apart;
            is_right &= end.is_none();
            (is_open, end) = (false, None);
        }
        if element.is_parent() {
            // With a wrong size, it would end too soon or too late.
            patches.push(unknown(place + element.head[0] as u64, element.head[1]));
        } else if SIGNPOSTS.contains(&element.id) {
            patches.push(void(place, next));
        }
        let inside = place + (element.head[0] + element.head[1]) as u64;
        block = None;
        match element.id {
            CLUSTER => {
                (is_open, end) = (true, element.size.map(|size| next.saturating_add(size)));
                (clock.is_new, clock.is_apart, cluster) = (true, false, Some(place));
            }
            TIME if next > inside => {
                cluster = None;
                if let Some(damage) = damages.last_mut().filter(|_| clock.is_lost) {
                    // The cluster has begun right before that, and nothing else has to be lost.
                    damage.is_front = !is_open;
                    if !damage.is_long() {
                        (damage.from, damage.is_inside) = (damage.begin, false);
                    }
                    (is_open, clock.is_new, clock.is_lost) = (true, true, false);
                }
                let bytes = file.at(inside, (next - inside).min(8) as usize)?;
                clock.cluster = bytes.iter().fold(0, |sum, &byte| sum << 8 | byte as i64);
                clock.written = (inside, bytes.len());
            }
            BLOCK | GROUP => {
                block = Some(place);
                if let Some(from) = cluster.take() {
                    // Its time has become something else.
                    patches.retain(|patch| patch.place < from);
                    damages.push(Damage {
                        from,
                        to: place,
                        begin: from,
                        is_inside: false,
                        is_front: false,
                        time: None,
                    });
                    (is_open, clock.is_new, clock.is_lost) = (false, false, true);
                }
                let stamp = stamp(file.at(inside, 24)?, element.id == GROUP);
                let stamp = stamp.filter(|(number, _)| track.is_none_or(|track| track == *number));
                if let Some((_, time)) = stamp {
                    if let Some(patch) = track.and_then(|_| clock.correct(time as i64)) {
                        patches.push(patch);
                        is_right = false;
                    }
                    let delays = &mut view.delays;
                    is_open |= clock.follow(time as i64, is_open, &mut damages, delays);
                }
            }
            _ => {}
        }
        place = next;
    }
    let is_loss = |damage: &Damage| damage.is_inside && damage.is_long() && damage.to < place;
    view.is_hurt |= damages.iter().any(is_loss);
    let is_whole = end.is_none_or(|end| end == place);
    if !is_right || !is_whole || !damages.is_empty() {
        patches.extend(damages.iter().map(Damage::patch));
        patches.sort_by_key(|patch| patch.place);
        view.patches = patches;
    }
    Ok(view)
}

impl Clock {
    /// Time never goes back. If a cluster, with its first block at `time`, begins before the last
    /// block of the one in front of it, and that one came too late, it says a wrong time. Returns
    /// what puts it right.
    fn correct(&mut self, time: i64) -> Option<Patch> {
        if !self.is_new {
            return None;
        }
        let now = self.cluster.saturating_add(time);
        let gap = now.saturating_sub(self.last.saturating_add(self.step));
        let late = (gap > self.step / 2).then_some((self.written, self.cluster));
        let ((place, width), wrong) = std::mem::replace(&mut self.late, late)?;
        (now < self.last).then(|| {
            let right = wrong.saturating_add(gap).min(wrong).max(0).to_be_bytes();
            let bytes = right[8 - width..].to_vec();
            Patch { place, bytes }
        })
    }

    /// Take note of a block at `time`, as it is counted in the cluster. Returns whether the cluster
    /// that it is in has begun in a damage.
    fn follow(
        &mut self,
        time: i64,
        is_open: bool,
        damages: &mut [Damage],
        delays: &mut Vec<Delay>,
    ) -> bool {
        let now = self.cluster.saturating_add(time);
        let due = self.last.saturating_add(self.step);
        if let Some((damage, before, first)) = self.unknown.filter(|_| self.is_new) {
            let time = before.saturating_add(now.saturating_sub(due));
            let missing = time.saturating_sub(damages[damage].time.unwrap_or(time));
            if missing > self.step / 2 {
                // There may be no room to make the reader notice it. The first block comes behind
                // this stamp, and the one before it does not.
                delays.push(Delay {
                    from: first.saturating_add(missing / 2),
                    late: 0,
                    is_hurt: true,
                });
            }
            damages[damage].time = Some(time);
            self.unknown = None;
        }
        // Then it is counted from a time that is lost.
        let is_lost = self.is_lost && !self.is_new && (!is_open || now < self.last);
        if let Some(damage) = damages.last_mut().filter(|_| is_lost) {
            // As long as nobody knows better, nothing is missing.
            (damage.is_inside, damage.time) = (true, Some(due.saturating_sub(time)));
            if !damage.is_long() {
                damage.from = damage.begin;
            }
            self.unknown = Some((damages.len() - 1, self.cluster, due));
        }
        let step = now.saturating_sub(self.last);
        if !self.is_lost && !self.is_new {
            self.is_apart |= self.longest > 0 && step > self.longest + self.longest / 2;
            self.longest = self.longest.max(step);
        }
        // In front of a cluster there may be a gap.
        let is_usual = !self.is_new || self.step == 0 || (1..self.step).contains(&step);
        if !self.is_lost && is_usual {
            self.step = step;
        }
        (self.last, self.is_lost, self.is_new) = (now, false, false);
        is_lost
    }
}

impl Damage {
    /// Whether there may have been sound in it.
    fn is_long(&self) -> bool {
        self.to - self.begin > FRONT
    }

    /// What takes its place.
    fn patch(&self) -> Patch {
        let size = (self.to - self.from) as usize;
        let fronts: Vec<_> = match self.time {
            Some(time) => (1..=8).filter_map(|width| front(time, width)).collect(),
            None if self.is_front => (1..=8).map(opening).collect(),
            None => vec![Vec::new()],
        };
        let is_lost = self.is_inside && (self.time.is_none() || self.is_long());
        let marks = [&LOST[..], &[]];
        let all = marks[!is_lost as usize..]
            .iter()
            .flat_map(|mark| fronts.iter().map(move |front| [front, *mark].concat()));
        // Nothing has a single byte only, which must not be what is left.
        let fits = |bytes: &Vec<u8>| bytes.len() <= size && bytes.len() + 1 != size;
        let mut bytes = all.into_iter().find(fits).unwrap_or_default();
        bytes.extend(void(bytes.len() as u64, size as u64).bytes);
        Patch {
            place: self.from,
            bytes,
        }
    }
}

/// The beginning of a cluster, which says in `width` bytes that nobody knows how long it is.
fn opening(width: usize) -> Vec<u8> {
    [&CLUSTER.to_be_bytes()[..], &unknown(0, width).bytes].concat()
}

/// The same with its time in `width` bytes, if these are enough.
fn front(time: i64, width: usize) -> Option<Vec<u8>> {
    let time = time.max(0).to_be_bytes();
    let (more, time) = time.split_at(8 - width);
    if more.iter().any(|&byte| byte != 0) {
        return None;
    }
    let mut bytes = opening(1);
    bytes.extend([TIME as u8, 0x80 | width as u8]);
    bytes.extend(time);
    Some(bytes)
}

/// The track of a block, and its time in the cluster. A group has one in it.
fn stamp(mut bytes: &[u8], is_group: bool) -> Option<(u32, i16)> {
    if is_group {
        let (_, name) = number(bytes, true).filter(|(id, _)| *id == 0xA1)?;
        let (_, width) = number(&bytes[name..], false)?;
        bytes = &bytes[name + width..];
    }
    let (track, width) = number(bytes, false)?;
    let time = bytes.get(width..width + 2)?;
    Some((track as u32, i16::from_be_bytes([time[0], time[1]])))
}

/// The next place from `place` on where the chain can be taken up again.
fn search(file: &mut Window, mut place: u64) -> io::Result<u64> {
    while place < file.size() {
        let first = file.at(place, 1)?.first().copied().unwrap_or(0) as u32;
        let is_likely = [CLUSTER >> 24, TIME, BLOCK, GROUP].contains(&first);
        if is_likely && makes_sense(file, place)? {
            return Ok(place);
        }
        place += 1;
    }
    Ok(file.size())
}

/// Whether a cluster, its time, or a block begins at `place`.
fn makes_sense(file: &mut Window, mut place: u64) -> io::Result<bool> {
    for _ in 0..CERTAIN {
        if place == file.size() {
            break;
        }
        let Some(element) = Element::at(file, place)? else {
            return Ok(false);
        };
        let inside = place + (element.head[0] + element.head[1]) as u64;
        let begin = file.at(inside, 4)?;
        let right = match (element.id, begin) {
            // The number of the track, which is a low one, the time, and bits of which some are
            // always zero.
            (BLOCK, [track, _, _, bits]) => track & 0x80 != 0 && bits & 0x70 == 0,
            (GROUP, [first, ..]) => *first == 0xA1,
            (BLOCK | GROUP, _) => false,
            _ => true,
        };
        if !right {
            return Ok(false);
        }
        place = element.next(place).unwrap_or(file.size());
    }
    Ok(true)
}

/// An element from `from` to `to` that is passed over.
fn void(from: u64, to: u64) -> Patch {
    let size = to - from;
    let bytes = match size {
        0..=1 => Vec::new(),
        2..=128 => vec![VOID as u8, 0x80 | (size - 2) as u8],
        _ => {
            let mut bytes = (size - 9).to_be_bytes().to_vec();
            bytes[0] = 1;
            bytes.insert(0, VOID as u8);
            bytes
        }
    };
    Patch { place: from, bytes }
}

/// A size of `width` bytes that is not known.
fn unknown(place: u64, width: usize) -> Patch {
    let mut bytes = vec![0xFF; width];
    bytes[0] >>= width - 1;
    Patch { place, bytes }
}

/// Seconds at the end of the last block that are not part of the sound.
pub fn padding(path: &Path, view: &View) -> io::Result<f64> {
    let mut file = Window::open(path)?;
    let end = view.end.unwrap_or(file.size());
    let begin = end.saturating_sub(TAIL as u64).max(view.begin);
    let tail = file.at(begin, (end - begin) as usize)?.to_vec();
    for (i, _) in tail
        .windows(2)
        .enumerate()
        .rev()
        .filter(|(_, pair)| *pair == [0x75, 0xA2])
    {
        let Some((size @ 1..=8, width)) = number(&tail[i + 2..], false) else {
            continue;
        };
        let Some(value) = tail.get(i + 2 + width..i + 2 + width + size as usize) else {
            continue;
        };
        let value = value.iter().fold(0, |sum, &byte| sum << 8 | byte as u64);
        let next = begin + (i + 2 + width) as u64 + size;
        // In nanoseconds. No block of sound is longer than 120 ms.
        if (1..=120_000_000).contains(&value)
            && (next == end || Element::at(&mut file, next)?.is_some())
        {
            return Ok(value as f64 / 1e9);
        }
    }
    Ok(0.0)
}
