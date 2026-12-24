//! The boxes of which MP4 files consist.

use super::chunks::Kind;
use super::source::Window;
use std::io;
use std::ops::Range;

/// A box, by its name and by the place of what is in it.
pub type Boxed = ([u8; 4], Range<u64>);

/// The boxes in `places`, if there is nothing else.
pub fn boxes(file: &mut Window, places: Range<u64>) -> io::Result<Option<Vec<Boxed>>> {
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
pub fn known(
    file: &mut Window,
    places: Range<u64>,
    names: &[&[u8; 4]],
) -> io::Result<Option<Vec<Boxed>>> {
    let all = boxes(file, places)?;
    Ok(all.filter(|all| all.iter().all(|(name, _)| names.contains(&name))))
}

/// The boxes in that one of `all` which has the name `name`.
pub fn inside(file: &mut Window, all: &[Boxed], name: &[u8; 4]) -> io::Result<Option<Vec<Boxed>>> {
    match range(all, name) {
        Some(places) => boxes(file, places),
        None => Ok(None),
    }
}

/// What is in the box of a track with sound: all of it, what is about its sound, and the tables
/// that tell where that is. Nothing if the track in `places` has none.
pub fn sound(file: &mut Window, places: Range<u64>) -> io::Result<Option<[Vec<Boxed>; 3]>> {
    let all = boxes(file, places)?.unwrap_or_default();
    let media = inside(file, &all, b"mdia")?.unwrap_or_default();
    let kind = place(&media, b"hdlr").map(|place| file.at(place + 8, 4).map(<[u8]>::to_vec));
    if kind.transpose()?.as_deref() != Some(b"soun") {
        return Ok(None);
    }
    let parts = inside(file, &media, b"minf")?.unwrap_or_default();
    let tables = inside(file, &parts, b"stbl")?.unwrap_or_default();
    Ok(Some([all, media, tables]))
}

/// The place of what is in the first box with the name `name`.
pub fn range(all: &[Boxed], name: &[u8; 4]) -> Option<Range<u64>> {
    let found = all.iter().find(|(there, _)| there == name);
    found.map(|(_, places)| places.clone())
}

/// Where that begins.
pub fn place(all: &[Boxed], name: &[u8; 4]) -> Option<u64> {
    range(all, name).map(|places| places.start)
}

/// Whether the box at `place` is of the second version, which has room for higher numbers.
pub fn is_new(file: &mut Window, place: u64) -> io::Result<bool> {
    Ok(number(file, place, 1)? == 1)
}

/// The number at `place` that has `width` bytes.
pub fn number(file: &mut Window, place: u64, width: usize) -> io::Result<u64> {
    let bytes = file.at(place, width)?;
    Ok(bytes.iter().fold(0, |sum, &byte| sum << 8 | byte as u64))
}
