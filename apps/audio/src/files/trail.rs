//! What the readers of some formats pass over without a word.

use super::source::Window;
use std::io;
use std::ops::Range;
use std::path::Path;

/// Bytes of a packet that are looked for in the file.
const SIGN: usize = 24;
/// Bytes in front of a packet if nothing is missing. AAC has seven, or nine with a check sum.
const HEADS: [u64; 3] = [0, 7, 9];
/// What may be between the packets without any harm: what is said about the sound, for example at
/// the place where two files were joined.
const REMARKS: [&[u8]; 4] = [b"ID3", b"TAG", b"APETAGEX", b"LYRICSBEGIN"];
/// The same in the shape of a packet, somewhere at its beginning, and the most bytes of one.
const TABLES: [&[u8]; 3] = [b"Xing", b"Info", b"VBRI"];
const TABLE: usize = 64;
const LARGEST: u64 = 1441;
/// Packets that may be missing at the end before it is worth a word. Most have about 25 ms.
const FEW: u64 = 10;

/// Follows the packets of FLAC, of MP3, or of AAC on its own through a file. All that it holds is
/// one packet behind the other.
pub struct Trail {
    file: Window,
    /// Where the packets end that have been seen.
    end: u64,
    /// Bytes in front of a packet, and how many each one has with these, on average.
    head: u64,
    mean: f64,
    /// Bytes that no packet has more of.
    longest: u64,
    /// Places without any packets, in their order.
    blanks: Vec<Range<u64>>,
}

impl Trail {
    /// The trail of the file that begins at `end`. No packet has more than `longest` bytes, and
    /// there are none in `blanks`.
    pub fn open(path: &Path, end: u64, longest: u64, blanks: Vec<Range<u64>>) -> io::Result<Self> {
        Ok(Self {
            file: Window::open(path)?,
            end,
            head: 0,
            mean: 0.0,
            longest,
            blanks,
        })
    }

    /// Where the packets end that have been seen.
    pub fn end(&self) -> u64 {
        self.end
    }

    /// What lies between this packet and the end of the one before. Nothing if it is not found.
    pub fn follow(&mut self, packet: &[u8]) -> io::Result<Option<Range<u64>>> {
        let sign = &packet[..packet.len().min(SIGN)];
        let from = self.end;
        // Mostly, it is right there.
        let due = from.saturating_add(self.head);
        let place = match self.file.at(due, sign.len())? == sign {
            true => Some(due),
            false => self.file.find(sign, from, u64::MAX)?,
        };
        // If it is too long, there are others in it.
        let size = match packet.len() as u64 {
            size if size > self.longest => self.mean as u64,
            size => size,
        };
        // If the reader has got this one from somewhere else, none of the others will be found.
        let end = place.map_or(u64::MAX, |place| place + size);
        let first = self.blanks.partition_point(|blank| blank.end <= end);
        let blank = self.blanks.get(first).filter(|blank| blank.start <= end);
        self.end = blank.map_or(end, |blank| blank.end);
        Ok(place.map(|place| from..place))
    }

    /// Whether packets are missing behind the last one, before the byte `end`.
    pub fn is_cut(&mut self, end: u64) -> io::Result<bool> {
        let rest = self.end..end.min(self.file.size());
        if rest.is_empty() || self.file.is_blank(rest.start)? {
            return Ok(false);
        }
        Ok(self.missing(rest, 0)?.is_some_and(|count| count > FEW))
    }

    /// How many packets there must have been in `gap`, right before the latest one, which has
    /// `size` bytes. Nothing if there is no sign of any.
    pub fn missing(&mut self, gap: Range<u64>, size: usize) -> io::Result<Option<u64>> {
        let blanks = self.blanks.iter();
        let blanks = blanks.filter(|blank| blank.start >= gap.start && blank.end <= gap.end);
        let blank: u64 = blanks.map(|blank| blank.end - blank.start).sum();
        let between = gap.end - gap.start - blank;
        let is_first = self.mean == 0.0;
        let is_whole = size as u64 <= self.longest;
        if is_first {
            self.mean = size.min(self.longest as usize) as f64;
        } else if HEADS.contains(&between) {
            self.head = between;
            if is_whole {
                self.mean += (between as f64 + size as f64 - self.mean) / 8.0;
            }
            return Ok(None);
        }
        let mean = self.mean.max(1.0);
        let count = |bytes: u64| (bytes as f64 / mean).round() as u64;
        let begin = self.file.at(gap.start, TABLE)?;
        let is_table = |name: &&[u8]| begin.windows(name.len()).any(|there| there == *name);
        let is_table = TABLES.iter().any(is_table);
        let is_remark = REMARKS.iter().any(|name| begin.starts_with(name));
        // In front of the first packet there may be the rest of another one, or nothing at all.
        let is_harmless = (is_first || is_table) && between <= LARGEST;
        if is_harmless || is_remark || is_first && self.file.is_blank(gap.start)? {
            return Ok(None);
        }
        Ok(Some(count(between).saturating_sub(is_table as u64)))
    }
}
