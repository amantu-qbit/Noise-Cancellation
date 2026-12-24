//! Files that are made of chunks, each with its size: WAV, AIFF, CAF and MP4.
//!
//! If such a file was cut off, or whoever wrote it was stopped, some of the sizes are wrong, and
//! the readers of Symphonia give up. Here they are corrected.

use super::source::{Patch, View, Window};
use super::{pieces, sizes, tags};
use std::io;
use std::path::Path;

/// Bytes of sound that files claim to have, or more, while nobody knows how long they will get.
const PRETENDED: u64 = 0x7F00_0000;
/// Bytes that may be missing at the end before it is worth a word. Some programs count what is in
/// front of the sound as well.
pub const SLACK: u64 = 4096;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Wave,
    Aiff,
    Caf,
    Mp4,
}

pub struct Chunk {
    pub name: [u8; 4],
    /// Where its size is written, and in how many bytes.
    size: (u64, usize),
    /// Where that begins which is in it, and the bytes of that. The last chunk of a file need not
    /// say how many they are.
    pub begin: u64,
    pub count: Option<u64>,
}

/// What a reader has to see of the file that begins at `begin`.
pub fn view(path: &Path, begin: u64) -> io::Result<View> {
    let mut file = Window::open(path)?;
    let mut view = View {
        begin,
        ..View::default()
    };
    let Some(kind) = Kind::at(&mut file, begin)? else {
        return Ok(view);
    };
    let mut place = begin
        + match kind {
            Kind::Wave | Kind::Aiff => 12,
            Kind::Caf => 8,
            Kind::Mp4 => 0,
        };
    // Where MP4 files tell of their packets, and where these are.
    let (mut tables, mut sounds) = (None, Vec::new());
    loop {
        if place > begin && tags::skip(&mut file, place)? > place {
            // Another file may follow behind that.
            view.end = Some(place);
            break;
        }
        let Some(chunk) = kind.chunk(&mut file, place)? else {
            break;
        };
        if place > begin && Kind::at(&mut file, place)? == Some(kind) {
            view.end = Some(place);
            break;
        }
        let Some(count) = chunk.count else {
            return Ok(view);
        };
        let left = file.size() - chunk.begin;
        let next = chunk.begin.saturating_add(count);
        if chunk.name == *b"moov" && next <= file.size() {
            if let Some(view) = pieces::view(&mut file, begin, chunk.begin..next)? {
                return Ok(view);
            }
            tables = Some(chunk.begin..next);
        }
        let is_sound = [b"data", b"SSND", b"mdat"].contains(&&chunk.name);
        // If nothing seems to be in it, it may never have been finished. Another one that follows
        // tells whether that is so.
        let is_open = is_sound && count == 0 && {
            let next = kind.chunk(&mut file, next)?;
            next.is_none_or(|next| next.count > Some(left))
        };
        if chunk.name == *b"mdat" {
            sounds.push(chunk.begin..next);
        }
        if count > left || is_open {
            chunk.cut(kind, file.size(), &mut view);
            view.is_cut &= is_sound;
            place = file.size();
            break;
        }
        place = next;
        if matches!(kind, Kind::Wave | Kind::Aiff) {
            place += count % 2;
        }
    }
    if let Some(tables) = tables {
        let is_lost = view.end.is_none() && place < file.size();
        if let Some(last) = sounds.last_mut().filter(|_| is_lost) {
            // Nothing follows that makes sense, so that its size is not to be trusted.
            last.end = last.end.max(file.size());
        }
        sizes::tables(&mut file, tables, &sounds, &mut view)?;
        view.patches.sort_by_key(|patch| patch.place);
    }
    let is_more = file.size().saturating_sub(place) > SLACK && !file.is_blank(place)?;
    view.has_more = view.end.is_none() && is_more && !kind.ends(&mut file, begin, place)?;
    if matches!(kind, Kind::Wave | Kind::Aiff) {
        // They also say how long they are as a whole.
        let size = place.min(file.size()) - begin - 8;
        view.patches.insert(0, kind.patch((begin + 4, 4), size));
    }
    Ok(view)
}

impl Chunk {
    /// The file has fewer bytes than this chunk of it says. Correct that.
    pub fn cut(&self, kind: Kind, size: u64, view: &mut View) {
        let left = size - self.begin;
        view.patches.push(kind.patch(self.size, left));
        let count = self.count.unwrap_or(left);
        view.is_cut = (left + SLACK..PRETENDED).contains(&count);
    }
}

impl Kind {
    /// The kind of the file that begins at `place`.
    fn at(file: &mut Window, place: u64) -> io::Result<Option<Self>> {
        let begin = file.at(place, 12)?;
        let is_at = |place: usize, name: &[u8]| begin.get(place..place + name.len()) == Some(name);
        Ok(if is_at(0, b"RIFF") && is_at(8, b"WAVE") {
            Some(Kind::Wave)
        } else if is_at(0, b"FORM") && is_at(8, b"AIF") {
            Some(Kind::Aiff)
        } else if is_at(0, b"caff\0\x01") {
            Some(Kind::Caf)
        } else {
            is_at(4, b"ftyp").then_some(Kind::Mp4)
        })
    }

    /// Whether the file that begins at `begin` says itself that it ends at `place`, and what is
    /// behind that does not look like another one, the beginning of which is damaged.
    fn ends(self, file: &mut Window, begin: u64, place: u64) -> io::Result<bool> {
        let names: [&[u8]; 2] = match self {
            Kind::Wave => [b"fmt ", b"data"],
            Kind::Aiff => [b"COMM", b"SSND"],
            // These do not say it.
            Kind::Caf | Kind::Mp4 => return Ok(false),
        };
        let written = file.at(begin + 4, 4)?.try_into().unwrap_or_default();
        let size = match self {
            Kind::Wave => u32::from_le_bytes(written),
            _ => u32::from_be_bytes(written),
        };
        // Some programs do not count the byte that makes the last chunk even.
        let is_end = (begin + 8 + size as u64).abs_diff(place) <= 1;
        let next = file.at(place, SLACK as usize)?;
        let is_other = |name: &[u8]| next.windows(name.len()).any(|there| there == name);
        Ok(is_end && !names.into_iter().any(is_other))
    }

    /// The chunk at `place`, if there is one.
    pub fn chunk(self, file: &mut Window, place: u64) -> io::Result<Option<Chunk>> {
        let head = file.at(place, 16)?;
        let number = |bytes: &[u8]| bytes.iter().fold(0, |sum, &byte| sum << 8 | byte as u64);
        // Where the name and the size are, and where what is in it begins.
        let (name, size, begin) = match self {
            Kind::Mp4 if head.starts_with(&[0, 0, 0, 1]) => (4, 8..16, 16),
            Kind::Mp4 => (4, 0..4, 8),
            Kind::Caf => (0, 4..12, 12),
            Kind::Wave | Kind::Aiff => (0, 4..8, 8),
        };
        let (Some(name), Some(written)) = (head.get(name..name + 4), head.get(size.clone())) else {
            return Ok(None);
        };
        if !name.iter().all(|&letter| (b' '..=b'~').contains(&letter)) {
            return Ok(None);
        }
        let mut written = written.to_vec();
        if self == Kind::Wave {
            written.reverse();
        }
        let written = number(&written);
        Ok(Some(Chunk {
            name: name.try_into().unwrap_or_default(),
            size: (place + size.start as u64, size.len()),
            begin: place + begin,
            count: match self {
                Kind::Mp4 if written == 0 => None,
                Kind::Caf if written == u64::MAX => None,
                // This size counts what is before it as well.
                Kind::Mp4 => Some(written.saturating_sub(begin)),
                _ => Some(written),
            },
        }))
    }

    /// Say that a chunk has `count` bytes, where its size is written.
    fn patch(self, (place, width): (u64, usize), count: u64) -> Patch {
        let count = match self {
            Kind::Mp4 => count + 2 * width as u64,
            _ => count,
        };
        // The highest number says that it is not known.
        let count = if width == 4 {
            count.min(u32::MAX as u64)
        } else {
            count
        };
        let mut bytes = count.to_be_bytes()[8 - width..].to_vec();
        if self == Kind::Wave {
            bytes.reverse();
        }
        Patch { place, bytes }
    }
}
