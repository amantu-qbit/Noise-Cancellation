//! Finds a way into Ogg files that are damaged at their beginning. The reader of Symphonia gives up
//! if a page is wrong before the sound has begun. Behind that, it passes over such pages.

use super::source::{Patch, View, Window};
use std::io;
use std::ops::Range;
use std::path::Path;
use symphonia::core::checksum::Crc32;
use symphonia::core::io::Monitor;

/// How a page begins.
const NAME: &[u8] = b"OggS";
/// Bytes in front of the sizes that tell the packets on a page apart, and the most of these.
const HEAD: usize = 27;
const SIZES: usize = 255;
/// Bytes of the longest page.
const LONGEST: u64 = (HEAD + SIZES + SIZES * SIZES) as u64;
/// How the first page of a recording goes on.
const KINDS: [&[u8]; 3] = [b"OpusHead", b"\x01vorbis", b"\x7FFLAC"];
/// The tags of Opus, with nothing in them. Without any, no packet is taken for sound.
const TAGS: &[u8] = b"OpusTags\0\0\0\0\0\0\0\0";
/// How that begins without which no packet of Vorbis can be decoded.
const SETUP: &[u8] = b"\x05vorbis";
/// Where the check sum of a page is.
const SUM: usize = 22;
/// How far back in a file the reader may have got the page from that it has read before the last.
/// The longest page has 64 kB, and as much is read in advance.
pub const PAGES: u64 = 1 << 20;

struct Page {
    /// All of its bytes.
    size: u64,
    /// Whether a packet goes on that has begun before it, and whether a recording begins or ends.
    goes_on: bool,
    is_first: bool,
    is_last: bool,
    /// The frame at which its sound ends.
    end: i64,
    serial: u32,
    number: u32,
    /// How many packets end on it, and what is in it at the beginning.
    packets: usize,
    begin: Vec<u8>,
}

impl Page {
    /// The page at `place`, if there is one that is not damaged.
    fn at(file: &mut Window, place: u64) -> io::Result<Option<Self>> {
        let (page, sums) = match Self::read(file, place)? {
            Some(found) => found,
            None => return Ok(None),
        };
        Ok((sums[0] == sums[1]).then_some(page))
    }

    /// The same, but it may be damaged. That shows in its check sum, which is not that which it
    /// has to have.
    fn read(file: &mut Window, place: u64) -> io::Result<Option<(Self, [u32; 2])>> {
        let head = file.at(place, HEAD + SIZES)?;
        if head.len() < HEAD || !head.starts_with(NAME) {
            return Ok(None);
        }
        let sizes = head[HEAD..].iter().take(head[26] as usize);
        let packets = sizes.clone().filter(|&&size| size < 255).count();
        let front = HEAD + sizes.len();
        let size = front + sizes.map(|&size| size as usize).sum::<usize>();
        let bytes = file.at(place, size)?;
        if bytes.len() < size {
            return Ok(None);
        }
        let mut sum = Crc32::new(0);
        for part in [&bytes[..SUM], &[0; 4], &bytes[SUM + 4..]] {
            sum.process_buf_bytes(part);
        }
        let number = |place: usize| {
            let bytes = [0, 1, 2, 3].map(|i| bytes[place + i]);
            u32::from_le_bytes(bytes)
        };
        let page = Self {
            size: size as u64,
            goes_on: bytes[5] & 1 != 0,
            is_first: bytes[5] & 2 != 0,
            is_last: bytes[5] & 4 != 0,
            end: (number(10) as i64) << 32 | number(6) as i64,
            serial: number(14),
            number: number(18),
            packets,
            begin: bytes[front..].iter().take(8).copied().collect(),
        };
        Ok(Some((page, [number(SUM), sum.crc()])))
    }
}

/// How a recording in an Ogg file begins.
pub struct Beginning {
    /// What a reader has to see of the file, from there on.
    pub view: View,
    /// Where the first pages end. There is one for everything that is in the recording.
    pub end: u64,
    /// Whether something is damaged in front of the first sound that is not.
    pub is_hurt: bool,
}

/// How the recording begins that has its first page at `begin`, if there is one.
pub fn beginning(path: &Path, begin: u64) -> io::Result<Option<Beginning>> {
    let mut file = Window::open(path)?;
    let Some((first, [sum, right])) = Page::read(&mut file, begin)? else {
        return Ok(None);
    };
    let mut patches = Vec::new();
    if sum != right {
        if !KINDS.iter().any(|kind| first.begin.starts_with(kind)) {
            return Ok(None);
        }
        patches.push(believed(begin, right));
    }
    // Whether the tags have come if nothing works without them.
    let mut is_told = !first.begin.starts_with(KINDS[0]);
    let mut is_hurt = false;
    // Where the first pages end, and where the next page has to be.
    let mut end = begin + first.size;
    let (mut due, mut place) = (end, end);
    let mut last = first;
    while let Some(found) = file.find(NAME, place, u64::MAX)? {
        let Some((page, [sum, right])) = Page::read(&mut file, found)? else {
            patches.push(hidden(found));
            place = found + NAME.len() as u64;
            continue;
        };
        if sum != right {
            let bytes = file.at(found, page.size as usize)?;
            let has_setup = bytes.windows(SETUP.len()).any(|there| there == SETUP);
            if !has_setup {
                patches.push(hidden(found));
                place = found + NAME.len() as u64;
                continue;
            }
            patches.push(believed(found, right));
        }
        if found > due {
            is_hurt = true;
            let bytes = tags(&last);
            let behind = due + bytes.len() as u64;
            if !is_told && behind <= found {
                patches.retain(|patch| patch.place < due || patch.place >= behind);
                let there = patches.partition_point(|patch| patch.place < due);
                patches.insert(there, Patch { place: due, bytes });
                is_told = true;
            }
        }
        if page.end > 0 {
            break;
        }
        due = found + page.size;
        place = due;
        if page.is_first {
            end = due;
        }
        is_told |= page.packets > 0;
        last = page;
    }
    let view = View {
        begin,
        patches,
        ..View::default()
    };
    Ok(Some(Beginning { view, end, is_hurt }))
}

/// The page at `place` without its name. The reader passes over it.
fn hidden(place: u64) -> Patch {
    let bytes = vec![0; NAME.len()];
    Patch { place, bytes }
}

/// The page at `place` with the check sum that it has to have. Without this page nothing can be
/// read, and what matters on it may still be right.
fn believed(place: u64, sum: u32) -> Patch {
    Patch {
        place: place + SUM as u64,
        bytes: sum.to_le_bytes().into(),
    }
}

/// A page with empty tags that comes behind `last`.
fn tags(last: &Page) -> Vec<u8> {
    let mut page = [NAME, &[0; HEAD - NAME.len()], &[TAGS.len() as u8], TAGS].concat();
    page[14..18].copy_from_slice(&last.serial.to_le_bytes());
    page[18..22].copy_from_slice(&last.number.wrapping_add(1).to_le_bytes());
    page[26] = 1;
    let mut sum = Crc32::new(0);
    sum.process_buf_bytes(&page);
    page[SUM..SUM + 4].copy_from_slice(&sum.crc().to_le_bytes());
    page
}

/// The first page in `places` with which a recording begins.
pub fn first(path: &Path, places: Range<u64>) -> io::Result<Option<u64>> {
    let mut file = Window::open(path)?;
    let mut place = places.start;
    while let Some(found) = file.find(NAME, place, places.end)? {
        if Page::at(&mut file, found)?.is_some_and(|page| page.is_first) {
            return Ok(Some(found));
        }
        place = found + 1;
    }
    Ok(None)
}

/// The last page that ends before the byte `end`, and where that is. If `serial` is given, only the
/// pages of that stream count.
fn last(file: &mut Window, end: u64, serial: Option<u32>) -> io::Result<Option<(Page, u64)>> {
    // Mostly, it is near.
    for width in [LONGEST, PAGES] {
        let mut last = None;
        let mut place = end.saturating_sub(width);
        while let Some(found) = file.find(NAME, place, end)? {
            place = found + 1;
            if let Some(page) = Page::at(file, found)? {
                place = found + page.size;
                if serial.is_none_or(|serial| serial == page.serial) {
                    last = Some((page, place));
                }
            }
        }
        if last.is_some() {
            return Ok(last);
        }
    }
    Ok(None)
}

/// The frame at which the stream `serial` ends if its recording is over at the byte `end`.
pub fn end(path: &Path, end: u64, serial: u32) -> io::Result<Option<i64>> {
    let last = last(&mut Window::open(path)?, end, Some(serial))?;
    Ok(last.map(|(page, _)| page.end))
}

/// Whether something is missing right before the byte `end`, where a recording is over that has the
/// streams `streams`, if they are known.
pub fn is_cut(path: &Path, end: u64, streams: &[u32]) -> io::Result<bool> {
    let mut file = Window::open(path)?;
    let (is_whole, behind) = match last(&mut file, end, None)? {
        // The reader has passed over a whole recording if the first page of that is damaged.
        Some((page, _)) if !streams.is_empty() && !streams.contains(&page.serial) => {
            return Ok(true)
        }
        Some((page, behind)) => (page.is_last, behind),
        None => (false, end.saturating_sub(PAGES)),
    };
    // Many programs do not say which page is the last one.
    Ok(!is_whole && behind < end && !file.is_blank(behind)?)
}

/// How many packets the reader has got from the page of the stream `serial` that ends at the frame
/// `end`, and whether the page before that is missing. It was read before the byte `read`.
pub fn page(path: &Path, read: u64, serial: u32, end: i64) -> io::Result<Option<(usize, bool)>> {
    let mut file = Window::open(path)?;
    let mut sign = end.to_le_bytes().to_vec();
    sign.extend(serial.to_le_bytes());
    let from = read.saturating_sub(PAGES);
    let Some(place) = file.find(&sign, from + 6, read)? else {
        return Ok(None);
    };
    let Some((page, _)) = Page::read(&mut file, place - 6)? else {
        return Ok(None);
    };
    let before = last(&mut file, place - 6, Some(serial))?;
    let is_hurt = before.is_none_or(|(before, _)| before.number.wrapping_add(1) != page.number);
    // Without its beginning, nothing can be done with the rest of a packet.
    let lost = page.goes_on && is_hurt;
    Ok(Some((page.packets.saturating_sub(lost as usize), is_hurt)))
}
