//! Finds the places where FLAC files were joined.

use super::source::{View, Window};
use std::io;
use std::ops::Range;
use std::path::Path;
use symphonia::core::formats::Track;
use symphonia::core::packet::Packet;

/// How such a file begins.
const NAME: &[u8] = b"fLaC";
/// Bytes of that, and of the first block behind it, which tells about the sound.
const HEAD: usize = 4 + 4 + 34;
/// How the oldest kind of tag begins, which is always at the end of a file, and its bytes.
const TAG: &[u8] = b"TAG";
const TAG_SIZE: u64 = 128;
/// Bytes of a packet that are not its sound. They are fewer.
const MORE: u64 = 1000;

/// Where the sound of the present file ends, if another one begins in `places` with all that
/// belongs to one.
pub fn end(path: &Path, places: Range<u64>) -> io::Result<Option<u64>> {
    let mut file = Window::open(path)?;
    let head = next_head(&mut file, places.clone())?;
    let end = head.map(|head| behind_sound(&mut file, places.start, head));
    end.transpose()
}

/// The same, but the other one may have nothing but its packets, or there may be only a tag.
pub fn end_or_tag(path: &Path, places: Range<u64>) -> io::Result<Option<u64>> {
    let mut file = Window::open(path)?;
    let mut end = places.end;
    for place in places.clone() {
        let bytes = file.at(place, HEAD)?;
        if is_head(bytes) || is_first(bytes) || is_tag(bytes) {
            end = place;
            break;
        }
    }
    let end = behind_sound(&mut file, places.start, end)?;
    Ok(Some(end).filter(|&end| end < places.end))
}

/// Whether `packet` has more bytes than its sound without being squeezed. Then another recording
/// is in it, of which the reader has not known what to make.
pub fn is_too_long(packet: &Packet, track: &Track) -> bool {
    let parameters = track.codec_params.as_ref().and_then(|all| all.audio());
    let channels = parameters.and_then(|all| all.channels.as_ref());
    let channels = channels.map_or(8, |channels| channels.count()) as u64;
    let bits = parameters.and_then(|all| all.bits_per_sample).unwrap_or(32) as u64;
    // The difference between two channels needs one bit more.
    packet.data.len() as u64 > packet.dur.get() * channels * (bits + 1) / 8 + MORE
}

/// Where the packets begin that `view` shows. What is said in front of them comes in blocks, each
/// with its size.
pub fn packets(path: &Path, view: &View) -> io::Result<u64> {
    let mut file = Window::open(path)?;
    let mut place = view.begin;
    if view.head.is_empty() {
        place = own_head(&mut file, view)? + NAME.len() as u64;
        while let &[kind, high, middle, low] = file.at(place, 4)? {
            place += 4 + u32::from_be_bytes([0, high, middle, low]) as u64;
            if kind & 0x80 != 0 {
                break;
            }
        }
    }
    Ok(place.min(file.size()))
}

/// Where the next file begins if the one that `view` shows ends at `end`, and what has to come
/// before its bytes. Some programs join nothing but the packets. Then it is what was said about
/// the others, as far as that is true for these as well.
pub fn next(path: &Path, view: &View, end: u64) -> io::Result<Option<(u64, Vec<u8>)>> {
    let mut file = Window::open(path)?;
    let bytes = file.at(end, HEAD)?.to_vec();
    if is_tag(&bytes) || bytes.starts_with(TAG) {
        let head = next_head(&mut file, end..u64::MAX)?;
        return Ok(head.map(|head| (head, Vec::new())));
    }
    let mut head = view.head.clone();
    if head.is_empty() {
        let own = own_head(&mut file, view)?;
        head = file.at(own, HEAD)?.to_vec();
    }
    if !is_head(&head) || is_head(&bytes) {
        return Ok(Some((end, Vec::new())));
    }
    if let Some(frames) = frames(&bytes) {
        // All packets have the same length, but for the last one.
        head[8..10].copy_from_slice(&frames.to_be_bytes());
        head[10..12].copy_from_slice(&frames.to_be_bytes());
    }
    // No other block follows. The sizes of the packets, the length and the check sum of the sound
    // are not known.
    head[4] = 0x80;
    head[12..18].fill(0);
    head[21] &= 0xF0;
    head[22..].fill(0);
    Ok(Some((end, head)))
}

/// Where a file begins in `places` that has all that belongs to one.
fn next_head(file: &mut Window, places: Range<u64>) -> io::Result<Option<u64>> {
    let mut place = places.start;
    while let Some(found) = file.find(NAME, place, places.end)? {
        if is_head(file.at(found, HEAD)?) {
            return Ok(Some(found));
        }
        place = found + 1;
    }
    Ok(None)
}

/// Where the name is that the file begins with. Something else may be in front.
fn own_head(file: &mut Window, view: &View) -> io::Result<u64> {
    let name = file.find(NAME, view.begin, u64::MAX)?;
    Ok(name.unwrap_or(view.begin))
}

/// Where the sound ends that lies before `end`, but not before `begin`: there, or before a tag.
fn behind_sound(file: &mut Window, begin: u64, end: u64) -> io::Result<u64> {
    let tag = end.saturating_sub(TAG_SIZE);
    let is_there = tag >= begin && file.at(tag, TAG.len())? == TAG;
    Ok(if is_there { tag } else { end })
}

/// Whether a file begins with `bytes`.
fn is_head(bytes: &[u8]) -> bool {
    bytes.len() == HEAD && bytes.starts_with(NAME) && matches!(bytes[4..8], [0 | 0x80, 0, 0, 34])
}

/// Whether a tag begins with `bytes`.
fn is_tag(bytes: &[u8]) -> bool {
    bytes.starts_with(b"APETAGEX") || matches!(bytes, [b'I', b'D', b'3', 2..=4, 0, ..])
}

/// Whether the first packet of a file begins with `bytes`.
fn is_first(bytes: &[u8]) -> bool {
    matches!(bytes, [0xFF, 0xF8, _, _, 0, ..]) && frames(bytes).is_some()
}

/// The length of the packet that begins with `bytes`, in frames.
fn frames(bytes: &[u8]) -> Option<u16> {
    let &[0xFF, 0xF8, form, _, number, ..] = bytes else {
        return None;
    };
    // As many bits are set at the beginning of its number as this has bytes, if these are several.
    let behind = 4 + (number.leading_ones() as usize).max(1);
    let written = bytes.get(behind..behind + 2)?;
    match form >> 4 {
        0 => None,
        1 => Some(192),
        code @ 2..=5 => Some(576 << (code - 2)),
        6 => Some(written[0] as u16 + 1),
        7 => u16::from_be_bytes([written[0], written[1]]).checked_add(1),
        code => Some(256 << (code - 8)),
    }
}
