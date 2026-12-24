//! The bytes of a file.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use symphonia::core::io::MediaSource;

/// Bytes that take the place of what is damaged in a file.
#[derive(Clone, Debug, PartialEq)]
pub struct Patch {
    pub place: u64,
    pub bytes: Vec<u8>,
}

/// From the stamp `from` on, as a reader counts, everything comes `late` steps later than it says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Delay {
    pub from: i64,
    pub late: i64,
    /// Whether that is so because of a damage.
    pub is_hurt: bool,
}

/// What a reader gets to see of a file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    /// Bytes that come before all others, for a recording that has lost its head.
    pub head: Vec<u8>,
    pub begin: u64,
    /// Where another file begins that was joined to this one.
    pub end: Option<u64>,
    /// In the order of their places. No two of them overlap.
    pub patches: Vec<Patch>,
    /// Bytes that are nothing but zeros to the reader, in the order of their places.
    pub blanks: Vec<Range<u64>>,
    /// In the order of their stamps.
    pub delays: Vec<Delay>,
    /// Whether some of the sound is missing. The reader need not say so.
    pub is_hurt: bool,
    /// Whether the file says that it is longer.
    pub is_cut: bool,
    /// Whether something is behind the end that makes no sense there.
    pub has_more: bool,
}

/// A view of a file that tells how far it has been read.
pub struct Source {
    file: File,
    view: View,
    /// Where the view ends in the file.
    end: u64,
    /// Bytes that come before the next one in the view.
    place: u64,
    read: Arc<AtomicU64>,
}

impl Source {
    pub fn open(path: &Path, view: View, read: Arc<AtomicU64>) -> io::Result<Self> {
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        let end = view.end.unwrap_or(size).min(size);
        let mut source = Self {
            file,
            view,
            end,
            place: 0,
            read,
        };
        source.rewind()?;
        Ok(source)
    }

    fn size(&self) -> u64 {
        let there = self.end.saturating_sub(self.view.begin);
        self.view.head.len() as u64 + there
    }
}

impl Read for Source {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let head = self.view.head.get(self.place as usize..);
        if let Some(head) = head.filter(|head| !head.is_empty()) {
            let count = head.len().min(bytes.len());
            bytes[..count].copy_from_slice(&head[..count]);
            self.place += count as u64;
            return Ok(count);
        }
        let most = (self.size() - self.place).min(bytes.len() as u64) as usize;
        let count = self.file.read(&mut bytes[..most])?;
        // Both of them as places in the file.
        let begin = self.view.begin + self.place - self.view.head.len() as u64;
        let end = begin + count as u64;
        let patches = &self.view.patches;
        let first =
            patches.partition_point(|patch| patch.place + patch.bytes.len() as u64 <= begin);
        for patch in &patches[first..] {
            if patch.place >= end {
                break;
            }
            let from = begin.max(patch.place);
            let to = end.min(patch.place + patch.bytes.len() as u64);
            let new = &patch.bytes[(from - patch.place) as usize..(to - patch.place) as usize];
            bytes[(from - begin) as usize..(to - begin) as usize].copy_from_slice(new);
        }
        let blanks = &self.view.blanks;
        let first = blanks.partition_point(|blank| blank.end <= begin);
        for blank in blanks[first..].iter().take_while(|blank| blank.start < end) {
            let (from, to) = (begin.max(blank.start), end.min(blank.end));
            bytes[(from - begin) as usize..(to - begin) as usize].fill(0);
        }
        self.place += count as u64;
        self.read.store(end, Relaxed);
        Ok(count)
    }
}

impl Seek for Source {
    /// Behind the end there is nothing, wherever a damaged file may point to. The system would
    /// call some of these places an error, which is to be kept for a disk that fails.
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let to = match to {
            SeekFrom::Start(place) => Some(place),
            SeekFrom::End(way) => self.size().checked_add_signed(way),
            SeekFrom::Current(way) => self.place.checked_add_signed(way),
        };
        let to = to.ok_or(io::ErrorKind::InvalidInput)?.min(self.size());
        let behind = to.saturating_sub(self.view.head.len() as u64);
        let there = SeekFrom::Start(self.view.begin.min(self.end) + behind);
        self.read.store(self.file.seek(there)?, Relaxed);
        self.place = to;
        Ok(to)
    }
}

impl MediaSource for Source {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.size())
    }
}

/// A look at any place of a file.
pub struct Window {
    file: File,
    size: u64,
    place: u64,
    bytes: Vec<u8>,
}

impl Window {
    /// Bytes that are read at a time.
    const WIDTH: usize = 8192;

    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        Ok(Self {
            size: file.metadata()?.len(),
            file,
            place: 0,
            bytes: Vec::new(),
        })
    }

    /// Bytes of the file.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// The `count` bytes at `place`, or as many as there are.
    pub fn at(&mut self, place: u64, count: usize) -> io::Result<&[u8]> {
        let place = place.min(self.size);
        let end = place.saturating_add(count as u64).min(self.size);
        if place < self.place || end > self.place + self.bytes.len() as u64 {
            self.file.seek(SeekFrom::Start(place))?;
            self.bytes.clear();
            let width = count.max(Self::WIDTH) as u64;
            (&mut self.file).take(width).read_to_end(&mut self.bytes)?;
            self.place = place;
        }
        let there = &self.bytes[(place - self.place) as usize..];
        Ok(&there[..count.min(there.len())])
    }

    /// Whether there is nothing at `place`, or nothing but zeros, with which some programs fill up
    /// their files.
    pub fn is_blank(&mut self, place: u64) -> io::Result<bool> {
        let there = self.at(place, 64)?;
        Ok(there.iter().all(|&byte| byte == 0))
    }

    /// Where `bytes` are found first from `place` on, if that is before `end`.
    pub fn find(&mut self, bytes: &[u8], mut place: u64, end: u64) -> io::Result<Option<u64>> {
        while place < end.min(self.size) {
            let there = self.at(place, Self::WIDTH)?;
            let found = there.windows(bytes.len()).position(|there| there == bytes);
            if let Some(found) = found {
                return Ok(Some(place + found as u64).filter(|&found| found < end));
            }
            place += (there.len() + 1).saturating_sub(bytes.len()).max(1) as u64;
        }
        Ok(None)
    }
}
