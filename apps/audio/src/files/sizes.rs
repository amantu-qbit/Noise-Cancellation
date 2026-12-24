//! Corrects places and sizes of packets in MP4 files that cannot be right.
//!
//! The reader of Symphonia takes a packet from right behind the one before, or from further on if
//! a table says so. A number that is too high moves everything that follows, maybe even behind the
//! end of the file.

use super::boxes::{boxes, number, range, sound, Boxed};
use super::source::{Patch, View, Window};
use std::io;
use std::ops::Range;

/// Numbers of a table that are looked at, at most. A recording has fewer.
const MANY: u64 = 1 << 20;
/// Numbers that are corrected in a file, more or less.
pub const MOST: usize = 1 << 16;

/// Where the sizes of packets are written that lie one behind the other.
#[derive(Clone, Copy)]
pub struct Row {
    pub place: u64,
    /// Bytes from one size to the next. If there are none, all packets have the same.
    pub step: u64,
    pub count: u64,
}

impl Row {
    /// The bytes of all packets together.
    pub fn sum(self, file: &mut Window) -> io::Result<u64> {
        if self.step == 0 {
            return Ok(number(file, self.place, 4)? * self.count);
        }
        let places = (0..self.count).map(|packet| self.place + packet * self.step);
        places.map(|place| number(file, place, 4)).sum()
    }

    /// What corrects the sizes, if the packets cannot be right in the `room` that they have.
    pub fn fit(self, file: &mut Window, room: u64) -> io::Result<Vec<Patch>> {
        let patch = |place, size: u64| Patch {
            place,
            bytes: (size as u32).to_be_bytes().to_vec(),
        };
        if self.step == 0 {
            let is_high = self.sum(file)? > room && room.is_multiple_of(self.count);
            return Ok(Vec::from_iter(
                is_high.then(|| patch(self.place, room / self.count)),
            ));
        }
        if self.count > MANY {
            return Ok(Vec::new());
        }
        let places = (0..self.count).map(|packet| self.place + packet * self.step);
        let sizes = places.map(|place| Ok((number(file, place, 4)?, place)));
        let mut sizes: Vec<_> = sizes.collect::<io::Result<_>>()?;
        let mut sum: u64 = sizes.iter().map(|(size, _)| size).sum();
        if sum <= room && sizes.iter().all(|(size, _)| *size > 0) {
            return Ok(Vec::new());
        }
        if let Some(more) = sum.checked_sub(room).filter(|&more| more > 0) {
            // If a single one is too long, it is unlike those next to it, and would be like them
            // without what is too much.
            let single = (0..sizes.len()).filter_map(|index| {
                let (size, place) = sizes[index];
                let right = size.checked_sub(more).filter(|&right| right > 0)?;
                let around = [index.wrapping_sub(1), index + 1].map(|index| sizes.get(index));
                let far = |size: u64| {
                    let apart = around.iter().flatten().map(|near| near.0.abs_diff(size));
                    apart.min().map(|apart| apart as i64)
                };
                Some((far(size)? - 2 * far(right)?, size, place, right))
            });
            if let Some((.., place, right)) = single.max() {
                return Ok(vec![patch(place, right)]);
            }
        }
        // The longest ones are wrong until the others fit, and so are those without bytes.
        sizes.sort_unstable();
        let mut wrong = Vec::new();
        while sum > room {
            let Some((size, place)) = sizes.pop() else {
                break;
            };
            sum -= size;
            wrong.push(place);
        }
        let is_high = !wrong.is_empty();
        let longest = sizes.last().map_or(0, |(size, _)| *size);
        let empty = sizes.iter().take_while(|(size, _)| *size == 0);
        wrong.extend(empty.map(|(_, place)| *place));
        let left = room - sum;
        // Packets may really have no bytes. Then too many would be left for them.
        let is_possible = is_high || (1..=longest * wrong.len() as u64).contains(&left);
        if !is_possible || wrong.len() > MOST {
            return Ok(Vec::new());
        }
        // If the first one gets all that is left, everything behind the last one is in its place.
        wrong.sort_unstable();
        let mut left = Some(left);
        let sizes = wrong
            .into_iter()
            .map(|place| patch(place, left.take().unwrap_or(0)));
        Ok(sizes.collect())
    }
}

/// Correct the tables in `places`, if these tell of the whole file at once. Its sound is in
/// `sounds`.
pub fn tables(
    file: &mut Window,
    places: Range<u64>,
    sounds: &[Range<u64>],
    view: &mut View,
) -> io::Result<()> {
    let all = boxes(file, places)?.unwrap_or_default();
    for (_, places) in all.iter().filter(|(name, _)| name == b"trak") {
        if let Some([_, _, tables]) = sound(file, places.clone())? {
            track(file, &tables, sounds, view)?;
        }
    }
    Ok(())
}

/// The same for the `tables` of a single track. Its packets lie together in chunks.
fn track(
    file: &mut Window,
    tables: &[Boxed],
    sounds: &[Range<u64>],
    view: &mut View,
) -> io::Result<()> {
    let find = |name| range(tables, name);
    let short = find(b"stco").map(|places| (places, 4));
    let starts = short.or_else(|| Some((find(b"co64")?, 8)));
    let (Some((starts, width)), Some(groups), Some(sizes)) = (starts, find(b"stsc"), find(b"stsz"))
    else {
        return Ok(());
    };
    let mut chunks = chunks(file, view.begin, (&starts, width), &groups, &sizes)?;
    // Where the chunk before ends.
    let mut behind = sounds.first().map_or(view.begin, |sound| sound.start);
    for index in 0..chunks.len() {
        if view.patches.len() > MOST {
            break;
        }
        let (start, row) = chunks[index];
        let sum = row.sum(file)?;
        let at = |place| {
            let count = sounds.partition_point(|sound| sound.start <= place);
            sounds[..count].last().filter(|sound| place < sound.end)
        };
        let next = chunks.get(index + 1).map(|(next, _)| *next);
        let next = next.filter(|&next| next >= behind);
        let end = |start| next.or_else(|| at(start).map(|sound| sound.end));
        let is_nowhere = start >= file.size() && at(start).is_none();
        let is_late = start > behind && (is_nowhere || next.is_some_and(|next| next < start));
        // What is too low matters to whoever goes there directly.
        let is_exact = end(behind) == Some(behind.saturating_add(sum));
        if is_late || is_exact && start != behind {
            chunks[index].0 = behind;
            view.patches.push(Patch {
                place: starts.start + 8 + index as u64 * width as u64,
                bytes: (behind - view.begin).to_be_bytes()[8 - width..].to_vec(),
            });
            // Otherwise there is something else as well, and nobody knows where the sound is.
            view.is_hurt |= !is_exact;
        }
        let start = chunks[index].0.max(behind);
        behind = start.saturating_add(sum);
        let Some(end) = end(start) else {
            continue;
        };
        if behind > end {
            // It may be the next chunk that begins too early. The reader does not go back there.
            let after = chunks.get(index + 2).map(|(after, _)| *after);
            let after = after.or_else(|| at(start).map(|sound| sound.end));
            if let Some((_, row)) = chunks.get(index + 1) {
                if Some(behind.saturating_add(row.sum(file)?)) <= after {
                    continue;
                }
            }
        }
        if row.step == 0 {
            // The size is the same in all chunks, not only in this one.
            continue;
        }
        let sizes = row.fit(file, end - start)?;
        if !sizes.is_empty() {
            behind = end;
        }
        view.patches.extend(sizes);
    }
    Ok(())
}

/// Where the chunks begin, and the sizes of the packets in them.
fn chunks(
    file: &mut Window,
    begin: u64,
    (starts, width): (&Range<u64>, usize),
    groups: &Range<u64>,
    sizes: &Range<u64>,
) -> io::Result<Vec<(u64, Row)>> {
    let mut all = Vec::new();
    // Every entry tells from which chunk on there are how many packets in each.
    let groups = numbers(file, groups.start + 8..groups.end, 4)?;
    let mut groups = groups.as_chunks::<3>().0.iter().peekable();
    if groups.peek().is_none() {
        return Ok(all);
    }
    let mut packets = 0;
    let starts = numbers(file, starts.start + 8..starts.end, width)?;
    // There may be one size for all of them instead of a list.
    let (mut left, mut place, step) = match number(file, sizes.start + 4, 4)? {
        0 => {
            let place = sizes.start + 12;
            (sizes.end.saturating_sub(place) / 4, place, 4)
        }
        _ => (number(file, sizes.start + 8, 4)?, sizes.start + 4, 0),
    };
    for (chunk, start) in (1..).zip(starts) {
        while let Some(group) = groups.next_if(|group| group[0] <= chunk) {
            packets = group[1];
        }
        let count = packets.min(left);
        all.push((begin.saturating_add(start), Row { place, step, count }));
        left -= count;
        place += step * count;
    }
    Ok(all)
}

/// All numbers in `places` that have `width` bytes each, or none if there are too many.
fn numbers(file: &mut Window, places: Range<u64>, width: usize) -> io::Result<Vec<u64>> {
    let count = places.end.saturating_sub(places.start) / width as u64;
    let count = if count > MANY { 0 } else { count };
    let places = (0..count).map(|index| places.start + index * width as u64);
    places.map(|place| number(file, place, width)).collect()
}
