//! What programs have written into files about the sound: titles, and pictures, in which the
//! readers of some formats would find packets by chance.

use super::source::Window;
use std::io;
use std::ops::Range;

/// How tags begin. Those of the first kind also have a footer that begins in the same way, and
/// the last one is always at the end of a file.
const APE: &[u8] = b"APETAGEX";
const ID3: &[u8] = b"ID3";
const OLD: &[u8] = b"TAG";
/// Bytes of the header of the first kind, and of its footer.
const APE_HEAD: usize = 32;
/// Bytes of the last kind.
const OLD_SIZE: u64 = 128;
/// What may come behind a tag, apart from a packet that begins with a byte full of ones.
const NEXT: [&[u8]; 11] = [
    APE,
    ID3,
    OLD,
    b"3DI",
    b"LYRICSBEGIN",
    b"fLaC",
    b"OggS",
    b"RIFF",
    b"FORM",
    b"caff",
    b"\x1A\x45\xDF\xA3",
];
/// Bytes that are searched at a time.
const PORTION: usize = 1 << 16;

/// Where that begins which is behind the tags at `place`.
pub fn skip(file: &mut Window, mut place: u64) -> io::Result<u64> {
    while let Some(tag) = tag(file, place)?.filter(|tag| tag.start == place) {
        place = tag.end;
    }
    Ok(place)
}

/// All tags from `begin` on. Those without anything between them are a single one.
pub fn all(file: &mut Window, begin: u64) -> io::Result<Vec<Range<u64>>> {
    let mut tags: Vec<Range<u64>> = Vec::new();
    let mut place = begin;
    while let Some(mark) = mark(file, place)? {
        let behind = tags.last().map_or(begin, |last| last.end);
        let tag = tag(file, mark)?.filter(|tag| tag.start >= behind);
        place = tag.as_ref().map_or(mark + 1, |tag| tag.end);
        match (tag, tags.last_mut()) {
            (Some(tag), Some(last)) if tag.start == last.end => last.end = tag.end,
            (Some(tag), _) => tags.push(tag),
            _ => {}
        }
    }
    Ok(tags)
}

/// The next place from `place` on where a tag seems to begin, or its footer.
fn mark(file: &mut Window, mut place: u64) -> io::Result<Option<u64>> {
    loop {
        let there = file.at(place, PORTION)?;
        let is_mark = |&at: &usize| {
            [APE, ID3, OLD]
                .iter()
                .any(|name| there[at..].starts_with(name))
        };
        if let Some(found) = (0..there.len()).find(is_mark) {
            return Ok(Some(place + found as u64));
        }
        if there.len() < PORTION {
            return Ok(None);
        }
        place += (PORTION - APE.len()) as u64;
    }
}

/// The tag that begins at `place`, or that has its footer there. Its size is only believed if
/// something is behind it that makes sense, since nobody would hear of sound that is taken for a
/// part of it.
fn tag(file: &mut Window, place: u64) -> io::Result<Option<Range<u64>>> {
    let head = file.at(place, APE_HEAD)?;
    let end = match head {
        [b'I', b'D', b'3', 2..=4, 0, flags, size @ ..] if size.len() >= 4 => {
            // Seven bits of every byte count.
            let size = &size[..4];
            if size.iter().any(|&byte| byte & 0x80 != 0) {
                return Ok(None);
            }
            let size = size.iter().fold(0, |sum, &byte| sum << 7 | byte as u64);
            let footer = if flags & 0x10 != 0 { 10 } else { 0 };
            place + 10 + size + footer
        }
        _ if head.starts_with(APE) && head.len() == APE_HEAD => {
            let number = |at: usize| u32::from_le_bytes([0, 1, 2, 3].map(|i| head[at + i]));
            let (size, flags) = (number(12) as u64, number(20));
            if flags & 1 << 29 != 0 {
                let end = place + APE_HEAD as u64 + size;
                let footer = file.at(end - APE_HEAD as u64, APE_HEAD)?;
                let is_there = footer.len() == APE_HEAD && footer.starts_with(APE);
                return Ok(is_there.then_some(place..end));
            }
            // It has no header. What it says begins with a size, some signs, and a name.
            let end = place + APE_HEAD as u64;
            let Some(begin) = end.checked_sub(size) else {
                return Ok(None);
            };
            let name = file.at(begin + 8, 2)?;
            let is_there = name.iter().all(|letter| (b' '..=b'~').contains(letter));
            return Ok((is_there && begin < place).then_some(begin..end));
        }
        _ if head.starts_with(OLD) => place + OLD_SIZE,
        _ => return Ok(None),
    };
    if end > file.size() {
        return Ok(None);
    }
    let next = file.at(end, 12)?;
    let is_packet = matches!(next, [0xFF, 0xE0..=0xFF, ..]);
    let is_known = NEXT.iter().any(|name| next.starts_with(name));
    let is_film = next.get(4..8) == Some(b"ftyp");
    let makes_sense = is_packet || is_known || is_film || file.is_blank(end)?;
    Ok(makes_sense.then_some(place..end))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{decode, place, sounds};
    use super::*;
    use quell::synth::Rng;

    /// Something like a picture, whose bytes may be anything.
    fn picture(size: usize) -> Vec<u8> {
        let mut rng = Rng::new(9);
        (0..size).map(|_| rng.next_u32() as u8).collect()
    }

    /// A tag at the beginning of a file, or anywhere else, with a picture of so many bytes.
    fn id3(size: usize) -> Vec<u8> {
        let digits = [21, 14, 7, 0].map(|bits| (size >> bits & 0x7F) as u8);
        [b"ID3\x04\0\0", &digits[..], &picture(size)].concat()
    }

    /// A tag as it is written at the end of a file, with a header or without.
    fn ape(size: usize, has_header: bool) -> Vec<u8> {
        let item = [
            &(size as u32).to_le_bytes(),
            &[2, 0, 0, 0][..],
            b"Cover Art (Front)\0",
            &picture(size),
        ]
        .concat();
        let end = |flags: u32| {
            let numbers = [2000, item.len() as u32 + 32, 1, flags, 0, 0];
            [APE, &numbers.map(u32::to_le_bytes).concat()].concat()
        };
        match has_header {
            true => [end(0xA000_0000), item.clone(), end(0x8000_0000)].concat(),
            false => [item.clone(), end(0)].concat(),
        }
    }

    #[test]
    fn pictures_in_tags_are_no_sound() {
        let folder = place("tags");
        let mut old = b"TAG".to_vec();
        old.resize(OLD_SIZE as usize, b' ');
        let few = 60_000;
        for entry in std::fs::read_dir(sounds()).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap();
            let whole = std::fs::read(&path).unwrap();
            let (_, before) = decode(&path);
            let path = folder.join(name);
            // In these, packets are found by chance, and only they are searched for tags.
            let is_plain = ["aac", "mp2", "mp3"].iter().any(|end| name.ends_with(end));
            // The sound in front of the tags, between them, and behind them.
            let mut ways = vec![
                ("front", vec![id3(few), whole.clone()], 1),
                ("large", vec![id3(1_500_000), whole.clone()], 1),
            ];
            // Nobody writes such tags to the end of a file that has a place for them.
            if !name.ends_with("webm") {
                ways.extend([
                    ("behind", vec![whole.clone(), id3(few)], 1),
                    ("end", vec![whole.clone(), ape(few, true), old.clone()], 1),
                ]);
            }
            if is_plain {
                let twice = vec![whole.clone(), ape(few, true), id3(few), whole.clone()];
                ways.extend([
                    ("bare", vec![whole.clone(), ape(few, false), old.clone()], 1),
                    ("between", twice, 2),
                ]);
            }
            for (what, parts, times) in ways {
                std::fs::write(&path, parts.concat()).unwrap();
                let (mut decoder, after) = decode(&path);
                assert_eq!(decoder.harm(), None, "{name}, {what}");
                if times == 1 {
                    assert!(before == after, "{name}, {what}");
                } else {
                    let pair = [&before[0], &after[0]].map(Vec::len);
                    let more = pair[1] as i32 - 2 * pair[0] as i32;
                    assert!(more.abs() < 3000, "{name}, {what}: {more} frames more");
                }
                // Whoever enters it somewhere hears the same.
                let map = decoder.map();
                let from = after[0].len() * 9 / 10;
                decoder.seek(from as u64, Some(&map)).unwrap();
                let mut sound = Vec::new();
                while sound.len() < 1000 * after.len() && decoder.read(&mut sound).unwrap() {}
                let there = sound.iter().step_by(after.len());
                let pairs = there.zip(&after[0][from..]);
                let worst = pairs.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
                assert!(worst < 5e-3, "{name}, {what}: off by {worst}");
            }
        }
        std::fs::remove_dir_all(folder).unwrap();
    }
}
