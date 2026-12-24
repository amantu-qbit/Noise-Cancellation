//! The packets of the sound in a file, one after the other, also behind damaged places.

use super::formats::{careful, foreign, Failure};
use super::source::{Delay, Source, View, Window};
use super::trail::Trail;
use super::{chunks, flac, matroska, ogg, tags};
use std::collections::VecDeque;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use symphonia::core::codecs::audio::well_known::{CODEC_ID_ADPCM_IMA_WAV, CODEC_ID_ADPCM_MS};
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::well_known::*;
use symphonia::core::formats::{FormatId, FormatReader, SeekMode, SeekTo, Track, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::packet::Packet;
use symphonia::core::units::Timestamp;

/// Errors in a row after which the rest of a file is given up.
pub const PATIENCE: usize = 100_000;
/// How often the reader of a Matroska file has to say that this is the end. It says so as well if
/// a single block ends too soon, and then it goes on behind that.
const ENDS: usize = 100;
/// What files say if nobody knows how long they are.
const UNKNOWN: [u64; 2] = [u32::MAX as u64, u64::MAX];
/// Bytes that a packet of AAC has for each channel, at most.
const AAC: u64 = 768;
/// Events that are read ahead. For Ogg files, they are more than there are packets on a page.
const AHEAD: usize = 2;
const PAGE: usize = 256;

/// What comes next in a file.
pub enum Event {
    /// A recording begins. If files were joined, others follow.
    Part(Box<About>),
    Packet(Packet),
    End,
}

/// An event, and whether something right before it could not be read.
pub type Next = (Event, bool);

/// What a file says about a recording in it.
pub struct About {
    /// The number of the file, if several were joined, and that of the recording in it.
    pub file: usize,
    pub part: usize,
    pub format: FormatId,
    /// Nothing if it has no sound.
    pub track: Option<Track>,
    /// Where it ends, in seconds, if that is not said of the track.
    pub end: Option<f64>,
    /// Whether the file was longer once, and whether it has something behind its end.
    pub is_cut: bool,
    pub has_more: bool,
}

pub struct Packets {
    path: PathBuf,
    size: u64,
    read: Arc<AtomicU64>,
    reader: Box<dyn FormatReader>,
    /// What the readers have seen of the file. There are several if files were joined.
    views: Vec<View>,
    /// The number of the recording in the present one, and the track with its sound.
    part: usize,
    track: Option<Track>,
    /// The next events.
    queue: VecDeque<Next>,
    /// The stamp of the packet that was read last, and the first one behind it.
    last: Option<i64>,
    due: i64,
    /// Packets up to this stamp have been there before.
    behind: Option<i64>,
    /// Whether it is known where the present file is damaged.
    searched: bool,
    /// Whether something has gone before the next packet, which the reader does not tell.
    hurt: bool,
    /// Up to where no other recording begins, in an Ogg file, and how much of it had been read when
    /// the latest packet came.
    begun: u64,
    seen: u64,
    /// The numbers of the streams in the present recording, if they are known.
    streams: Vec<u32>,
    /// Follows the packets if the reader does not tell what it has passed over, and by how much
    /// they are later than the reader thinks.
    trail: Option<Trail>,
    late: i64,
    /// How many of the delays have been passed that are known of the present file.
    passed: usize,
    /// Seconds at the end of the last packet that are not part of the sound, if the packet does
    /// not tell.
    padding: f64,
}

impl Packets {
    /// The first event is a part with sound.
    pub fn open(path: &Path) -> Result<Self, Failure> {
        let read = Arc::default();
        let (view, reader) = open(path, 0, Vec::new(), &read)?;
        Self::new(path, vec![view], reader, read)
    }

    /// Open the last one of the files that `views` show, which are all that is known about them.
    pub fn within(path: &Path, views: &[View]) -> Result<Self, Failure> {
        let read = Arc::default();
        let reader = reader(path, views.last().cloned().unwrap_or_default(), &read)?;
        let mut packets = Self::new(path, views.to_vec(), reader, read)?;
        packets.searched = true;
        Ok(packets)
    }

    fn new(
        path: &Path,
        views: Vec<View>,
        reader: Box<dyn FormatReader>,
        read: Arc<AtomicU64>,
    ) -> Result<Self, Failure> {
        let mut packets = Self {
            path: path.into(),
            size: path.metadata().map_err(Failure::Closed)?.len(),
            read,
            reader,
            views,
            part: 0,
            track: None,
            queue: VecDeque::new(),
            last: None,
            due: 0,
            behind: None,
            searched: false,
            hurt: false,
            begun: 0,
            seen: 0,
            streams: Vec::new(),
            trail: None,
            late: 0,
            passed: 0,
            padding: 0.0,
        };
        let page = packets.view().begin;
        let about = packets.begin(Some(page)).map_err(Failure::Closed)?;
        if about.track.is_none() {
            return Err(Failure::Unknown);
        }
        packets.queue.push_back((Event::Part(about), false));
        Ok(packets)
    }

    /// What the readers have seen of the file.
    pub fn views(&self) -> &[View] {
        &self.views
    }

    /// How much of the file has been read, from 0 to 1.
    pub fn progress(&self) -> f64 {
        (self.read.load(Relaxed) as f64 / self.size.max(1) as f64).min(1.0)
    }

    /// The next event. Behind the end there is nothing but the end.
    pub fn next(&mut self) -> io::Result<Next> {
        self.fill()?;
        Ok(self.queue.pop_front().unwrap_or((Event::End, false)))
    }

    /// The event behind the one that was handed out last.
    pub fn ahead(&self) -> Option<&Event> {
        self.queue.front().map(|(event, _)| event)
    }

    /// Seconds at the end of a packet that are not part of the sound, if it is the last one of its
    /// recording and does not tell so itself.
    pub fn padding(&self) -> f64 {
        match self.ahead() {
            Some(Event::Part(_) | Event::End) => self.padding,
            _ => 0.0,
        }
    }

    /// Something is missing behind the packet with the stamp `last`, although the reader has not
    /// said so. If it can be found, it comes next.
    pub fn repair(&mut self, last: Option<i64>) -> io::Result<bool> {
        let is_over = |(event, _): &Next| matches!(event, Event::Part(_));
        if self.queue.iter().any(is_over) || !self.search()? {
            return Ok(false);
        }
        self.queue.clear();
        self.behind = last;
        Ok(true)
    }

    /// Go to the packet with the stamp `stamp` in the recording `part`, or to the one before it.
    /// Nothing must have been read before.
    pub fn seek(&mut self, part: usize, stamp: i64) -> Result<Box<About>, Failure> {
        let mut about = self.enter()?;
        if part == 0 && !self.jump(stamp).map_err(Failure::Closed)? {
            // The reader may be anywhere.
            *self = Self::within(&self.path.clone(), &self.views.clone())?;
            about = self.enter()?;
        }
        loop {
            self.fill().map_err(Failure::Closed)?;
            let is_there = match self.queue.get(1) {
                Some((Event::Packet(packet), _)) => packet.pts.get() > stamp,
                _ => true,
            };
            if about.part == part && is_there || matches!(self.ahead(), Some(Event::End)) {
                return Ok(about);
            }
            if let (Event::Part(next), _) = self.next().map_err(Failure::Closed)? {
                about = next;
            }
        }
    }

    /// The recording that comes first.
    pub fn enter(&mut self) -> Result<Box<About>, Failure> {
        match self.next().map_err(Failure::Closed)? {
            (Event::Part(about), _) => Ok(about),
            _ => Err(Failure::Unknown),
        }
    }

    /// Let the reader go to a stamp, if it can be trusted with that.
    fn jump(&mut self, stamp: i64) -> io::Result<bool> {
        let Some(track) = &self.track else {
            return Ok(false);
        };
        let codec = track.codec_params.as_ref().and_then(|all| all.audio());
        let is_adpcm = codec.is_some_and(|parameters| {
            [CODEC_ID_ADPCM_MS, CODEC_ID_ADPCM_IMA_WAV].contains(&parameters.codec)
        });
        // The others lose their way, or have to see all packets.
        let is_good = matches!(
            self.format(),
            FORMAT_ID_WAVE
                | FORMAT_ID_AIFF
                | FORMAT_ID_CAF
                | FORMAT_ID_FLAC
                | FORMAT_ID_ISOMP4
                | FORMAT_ID_MKV
        );
        let delays = self.delays().iter().rev();
        let delay = delays
            .copied()
            .find(|delay| delay.from + delay.late <= stamp);
        let to = SeekTo::Timestamp {
            ts: Timestamp::new(stamp - delay.map_or(0, |delay| delay.late)),
            track_id: track.id,
        };
        if !is_good || is_adpcm || careful(|| self.reader.seek(SeekMode::Accurate, to)).is_err() {
            return Ok(false);
        }
        self.queue.clear();
        // There is nothing to follow from there.
        (self.last, self.behind, self.trail) = (None, None, None);
        self.passed = usize::MAX;
        self.fill()?;
        Ok(matches!(self.ahead(), Some(Event::Packet(packet)) if packet.pts.get() <= stamp))
    }

    fn format(&self) -> FormatId {
        self.reader.format_info().format
    }

    /// See to it that enough events are known.
    fn fill(&mut self) -> io::Result<()> {
        let count = match self.format() {
            FORMAT_ID_OGG => PAGE,
            _ => AHEAD,
        };
        while self.queue.len() < count && !matches!(self.queue.back(), Some((Event::End, _))) {
            let next = self.fetch()?;
            self.queue.push_back(next);
        }
        Ok(())
    }

    /// Read the next event.
    fn fetch(&mut self) -> io::Result<Next> {
        let (mut hurt, mut errors, mut ends) = (std::mem::take(&mut self.hurt), 0, 0);
        while errors < PATIENCE {
            let error = match careful(|| self.reader.next_packet()) {
                Ok(Some(packet)) => {
                    self.seen = self.read.load(Relaxed);
                    let id = self.track.as_ref().map(|track| track.id);
                    if id != Some(packet.track_id) {
                        continue;
                    }
                    let gap = match &mut self.trail {
                        Some(trail) => trail.follow(&packet.data)?,
                        None => None,
                    };
                    let stamp = Some(packet.pts.get());
                    if self.behind.is_some() && stamp <= self.behind {
                        (hurt, errors, ends) = (false, 0, 0);
                        continue;
                    }
                    let is_flac = self.format() == FORMAT_ID_FLAC;
                    if let Some(gap) = gap.clone().filter(|_| is_flac) {
                        // In front of the first packet, there have been others.
                        hurt |= self.last.is_none() && !gap.is_empty();
                        if self.split(&packet, gap)? {
                            hurt = false;
                            continue;
                        }
                    }
                    let (packet, is_late) = self.place(packet, gap)?;
                    return Ok((Event::Packet(packet), hurt || is_late || ends > 0));
                }
                Ok(None) => return self.turn(hurt),
                Err(Error::ResetRequired) => {
                    let page = self.next_page()?;
                    hurt |= self.settle_end(page)?;
                    self.part += 1;
                    return Ok((Event::Part(self.begin(page)?), hurt));
                }
                Err(error) => error,
            };
            let is_end = match &error {
                // The disk has failed, or whatever the file is on.
                Error::IoError(error) if error.raw_os_error().is_some() => {
                    return Err(io::Error::from_raw_os_error(
                        error.raw_os_error().unwrap_or(0),
                    ));
                }
                // In MP4 files, every packet has a place of its own that may be wrong.
                Error::IoError(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                    self.format() != FORMAT_ID_ISOMP4
                }
                _ => false,
            };
            if self.search()? {
                (hurt, errors, ends) = (false, 0, 0);
                continue;
            }
            if is_end && self.format() == FORMAT_ID_MKV && ends < ENDS {
                ends += 1;
                continue;
            }
            if is_end || self.next_page()?.is_some() {
                return self.turn(hurt);
            }
            hurt = true;
            errors += 1;
        }
        Ok((Event::End, hurt))
    }

    /// Take a packet from the reader, which lies behind `gap`, and correct its time if the reader
    /// does not know better. Returns whether something is missing before it.
    fn place(&mut self, mut packet: Packet, gap: Option<Range<u64>>) -> io::Result<(Packet, bool)> {
        // The packets of FLAC know their time.
        let trail = self.trail.as_mut().zip(gap);
        let missing = match trail.filter(|_| self.reader.format_info().format != FORMAT_ID_FLAC) {
            Some((trail, gap)) => trail.missing(gap, packet.data.len())?,
            None => None,
        };
        if let Some(count) = missing {
            let late = (count as i64).saturating_mul(packet.dur.get() as i64);
            self.late = self.late.saturating_add(late);
        }
        let delays = self.delays();
        let passed = delays.partition_point(|delay| delay.from <= packet.pts.get());
        let delay = passed.checked_sub(1).map(|last| delays[last]);
        let is_new = passed > self.passed && delay.is_some_and(|delay| delay.is_hurt);
        self.passed = passed;
        let late = self
            .late
            .saturating_add(delay.map_or(0, |delay| delay.late));
        let stamp = packet.pts.get().saturating_add(late);
        packet.pts = Timestamp::new(stamp);
        let mut is_hurt = is_new || self.last.is_some() && self.settle(stamp)?;
        // If time goes back in an Ogg file, another recording has begun without its first page.
        is_hurt |= self.format() == FORMAT_ID_OGG && self.last.is_some_and(|last| stamp < last);
        self.due = stamp.saturating_add(steps(&packet));
        (self.last, self.behind) = (Some(stamp), None);
        Ok((packet, missing.is_some() || is_hurt))
    }

    /// The packets that come next in an Ogg file begin at `stamp`. The reader puts a page right
    /// behind the last one it has seen, even if there have been others between them. Where it ends
    /// shows only here. The packets on it are still in the queue. Returns whether something is
    /// missing right before `stamp` instead.
    fn settle(&mut self, stamp: i64) -> io::Result<bool> {
        let late = stamp.saturating_sub(self.due);
        let is_late = late > 0 && self.format() == FORMAT_ID_OGG;
        let Some(track) = self.track.as_ref().filter(|_| is_late) else {
            return Ok(false);
        };
        let read = self.read.load(Relaxed);
        let Some((count, is_hurt)) = ogg::page(&self.path, read, track.id, stamp)? else {
            return Ok(true);
        };
        let first = self.queue.len().saturating_sub(count);
        for (event, _) in self.queue.iter_mut().skip(first) {
            if let Event::Packet(packet) = event {
                packet.pts = Timestamp::new(packet.pts.get().saturating_add(late));
            }
        }
        match self.queue.get_mut(first) {
            Some((_, hurt)) => *hurt |= is_hurt,
            None => return Ok(is_hurt),
        }
        Ok(false)
    }

    /// The same at the end of a recording, which is at `page` or at the end of the file.
    fn settle_end(&mut self, page: Option<u64>) -> io::Result<bool> {
        let is_there = self.format() == FORMAT_ID_OGG && self.last.is_some();
        let Some(track) = self.track.as_ref().filter(|_| is_there) else {
            return Ok(false);
        };
        let place = page.unwrap_or(self.size);
        let end = ogg::end(&self.path, place, track.id)?;
        let is_hurt = self.settle(end.unwrap_or(self.due))?;
        Ok(is_hurt || ogg::is_cut(&self.path, place, &self.streams)?)
    }

    /// A recording begins, in an Ogg file with `page`.
    fn begin(&mut self, page: Option<u64>) -> io::Result<Box<About>> {
        let format = self.format();
        self.track = self.reader.default_track(TrackType::Audio).cloned();
        (self.last, self.due, self.behind) = (None, 0, None);
        (self.late, self.passed) = (0, 0);
        self.trail = self.trail()?;
        if format == FORMAT_ID_OGG {
            let beginning = page.map(|page| ogg::beginning(&self.path, page));
            let beginning = beginning.transpose()?.flatten();
            self.hurt = beginning.as_ref().is_some_and(|there| there.is_hurt);
            self.begun = beginning.map_or(self.read.load(Relaxed), |there| there.end);
            // Those that the reader does not know have no number.
            let streams = self.reader.tracks().iter().map(|track| track.id);
            let is_known = streams.clone().all(|id| id != 0);
            self.streams = streams.filter(|_| is_known).collect();
        }
        let media = self.reader.media_info();
        let is_known = |length: &u64| !UNKNOWN.contains(length);
        let length = media.duration.map(|duration| duration.get());
        if let Some(track) = &mut self.track {
            // Chrome writes the length of a track in MP4 files in the unit of the whole file.
            let is_other = track.time_base != media.time_base && track.num_frames == length;
            track.num_frames = track.num_frames.filter(is_known);
            track.duration = track.duration.filter(|duration| is_known(&duration.get()));
            if is_other {
                (track.num_frames, track.duration) = (None, None);
            }
        }
        let unit = media.time_base.filter(|_| self.reader.tracks().len() == 1);
        let unit = unit.map(|unit| unit.numer.get() as f64 / unit.denom.get() as f64);
        let length = length.filter(is_known).zip(unit);
        Ok(Box::new(About {
            file: self.views.len() - 1,
            part: self.part,
            format,
            track: self.track.clone(),
            end: length.map(|(end, unit)| end as f64 * unit),
            is_cut: self.views.last().is_some_and(|view| view.is_cut),
            has_more: self.views.last().is_some_and(|view| view.has_more),
        }))
    }

    /// What follows the packets of the present file from its beginning, if that is of use.
    fn trail(&self) -> io::Result<Option<Trail>> {
        let view = self.view();
        let mut longest = u64::MAX;
        let begin = match self.format() {
            FORMAT_ID_MP1 | FORMAT_ID_MP2 | FORMAT_ID_MP3 => view.begin,
            FORMAT_ID_ADTS => {
                let track = self.track.as_ref();
                let about = track.and_then(|track| track.codec_params.as_ref()?.audio());
                let channels = about.and_then(|about| about.channels.as_ref());
                longest = AAC * channels.map_or(2, |all| all.count()) as u64;
                view.begin
            }
            FORMAT_ID_FLAC => flac::packets(&self.path, &view)?,
            _ => return Ok(None),
        };
        Trail::open(&self.path, begin, longest, view.blanks).map(Some)
    }

    /// The page in an Ogg file with which the next recording begins, if the reader has met it.
    fn next_page(&mut self) -> io::Result<Option<u64>> {
        if self.format() != FORMAT_ID_OGG {
            return Ok(None);
        }
        let read = self.read.load(Relaxed);
        let from = self.begun.max(self.seen.saturating_sub(ogg::PAGES));
        let page = ogg::first(&self.path, from..read)?;
        self.begun = page.unwrap_or(read);
        Ok(page)
    }

    /// The present file is over. Go on with the next one, if one was joined to it.
    fn turn(&mut self, mut hurt: bool) -> io::Result<Next> {
        let page = self.next_page()?;
        if let Some(view) = self.views.last_mut().filter(|_| page.is_some()) {
            // The reader has given up on the recording that begins there.
            view.end = page;
        }
        // The reader need not have noticed that something is missing, or that more follows.
        hurt |= self.settle_end(self.view().end)?;
        if self.format() == FORMAT_ID_MKV {
            if self.search()? {
                return self.fetch();
            }
            self.padding = matroska::padding(&self.path, &self.view())?;
        } else if self.format() == FORMAT_ID_FLAC {
            if self.look_behind()? {
                return self.fetch();
            }
            hurt |= std::mem::take(&mut self.hurt);
        } else if let Some(trail) = &mut self.trail {
            hurt |= trail.is_cut(self.size)?;
        }
        let view = self.view();
        let next = match view.end {
            Some(end) if self.format() == FORMAT_ID_FLAC => flac::next(&self.path, &view, end)?,
            end => end.map(|end| (end, Vec::new())),
        };
        let Some((begin, head)) = next else {
            return Ok((Event::End, hurt));
        };
        let mut file = Window::open(&self.path)?;
        let behind = tags::skip(&mut file, begin)?;
        if file.is_blank(behind)? {
            return Ok((Event::End, hurt));
        }
        match open(&self.path, behind, head, &self.read) {
            Ok((view, reader)) => {
                self.views.push(view);
                self.reader = reader;
                (self.part, self.searched) = (0, false);
                Ok((Event::Part(self.begin(Some(behind))?), hurt))
            }
            Err(Failure::Closed(error)) => Err(error),
            Err(_) => Ok((Event::End, true)),
        }
    }

    /// Look for a way through the damages of the present file, and for the place where another one
    /// begins. If that brings something new, the reader comes next to what it has not yet read.
    fn search(&mut self) -> io::Result<bool> {
        if std::mem::replace(&mut self.searched, true) {
            return Ok(false);
        }
        let view = self.view();
        let view = match self.format() {
            FORMAT_ID_MKV => {
                let track = self.track.as_ref().map(|track| track.id);
                matroska::view(&self.path, view.begin, track)?
            }
            _ => return Ok(false),
        };
        self.show(view)
    }

    /// See whether another file was joined to the present one, which is a FLAC file, somewhere
    /// before the end of `packet`, which lies behind `gap`. Then the reader sees no more than this
    /// one, and what it has not yet read comes next.
    fn split(&mut self, packet: &Packet, gap: Range<u64>) -> io::Result<bool> {
        let size = packet.data.len() as u64;
        let track = self.track.as_ref();
        let end = if Some(packet.pts.get()) <= self.last {
            // The numbers of the packets go back only there.
            let end = flac::end_or_tag(&self.path, gap.clone())?;
            end.or(Some(gap.start))
        } else if !gap.is_empty() {
            flac::end(&self.path, gap)?
        } else if track.is_some_and(|track| flac::is_too_long(packet, track)) {
            flac::end_or_tag(&self.path, gap.end + 1..gap.end + size)?
        } else {
            None
        };
        match end {
            Some(_) => self.show(View { end, ..self.view() }),
            None => Ok(false),
        }
    }

    /// See what is left of a FLAC file behind its last packet. The reader does not tell if there is
    /// something that it does not understand. Returns whether it has something to read again.
    fn look_behind(&mut self) -> io::Result<bool> {
        let view = self.view();
        let end = self.trail.as_ref().map_or(u64::MAX, Trail::end);
        let rest = end..view.end.unwrap_or(self.size);
        if rest.is_empty() {
            return Ok(false);
        }
        // A file of which nothing could be read does not begin there once more.
        let is_empty = self.last.is_none();
        if view.end.is_none() {
            let places = rest.start + is_empty as u64..rest.end;
            let end = flac::end_or_tag(&self.path, places)?;
            if end.is_some()
                && self.show(View {
                    end,
                    ..view.clone()
                })?
            {
                return Ok(true);
            }
        }
        self.hurt = is_empty || view.end.is_some();
        if let Some(last) = self.views.last_mut().filter(|_| !is_empty) {
            last.end = Some(rest.start);
        }
        Ok(false)
    }

    /// Show something else of the present file to the reader, unless it is the same. What it has
    /// not yet read comes next.
    fn show(&mut self, view: View) -> io::Result<bool> {
        if view == self.view() {
            return Ok(false);
        }
        self.reader = match reader(&self.path, view.clone(), &self.read) {
            Ok(reader) => reader,
            Err(Failure::Closed(error)) => return Err(error),
            Err(_) => return Ok(false),
        };
        self.views.pop();
        self.views.push(view);
        self.trail = self.trail()?;
        self.behind = self.last;
        Ok(true)
    }

    /// What the reader sees of the present file.
    fn view(&self) -> View {
        self.views.last().cloned().unwrap_or_default()
    }

    /// What it does not know about the time in there.
    fn delays(&self) -> &[Delay] {
        self.views.last().map_or(&[], |view| &view.delays)
    }
}

/// How long a packet is, with what is not part of the sound, in steps of its stamp.
pub fn steps(packet: &Packet) -> i64 {
    let parts = [packet.trim_start, packet.dur, packet.trim_end];
    let steps = parts
        .iter()
        .fold(0, |sum: u64, part| sum.saturating_add(part.get()));
    steps.min(i64::MAX as u64) as i64
}

/// A reader for the file that begins at `begin`, if need be behind the bytes of `head`, and what it
/// has to see of it.
fn open(
    path: &Path,
    begin: u64,
    head: Vec<u8>,
    read: &Arc<AtomicU64>,
) -> Result<(View, Box<dyn FormatReader>), Failure> {
    // Windows would not let us open a folder, others would.
    if !path.metadata().map_err(Failure::Closed)?.is_file() {
        return Err(Failure::Unknown);
    }
    let mut file = Window::open(path).map_err(Failure::Closed)?;
    // A picture may be larger than what is searched for the beginning of the sound.
    let begin = tags::skip(&mut file, begin).map_err(Failure::Closed)?;
    let mut view = match ogg::beginning(path, begin).map_err(Failure::Closed)? {
        Some(beginning) => beginning.view,
        None => chunks::view(path, begin).map_err(Failure::Closed)?,
    };
    view.head = head;
    let mut found = reader(path, view.clone(), read);
    if matches!(found, Err(Failure::Unknown)) {
        // If a part is missing in a Matroska file, it need not even open.
        view = matroska::view(path, begin, None).map_err(Failure::Closed)?;
        found = match view.patches.is_empty() {
            true => Err(foreign(path, begin)),
            false => reader(path, view.clone(), read),
        };
    }
    let mut reader = found?;
    // Their packets have so little to tell them from anything else that some are found in pictures.
    if [FORMAT_ID_MP1, FORMAT_ID_MP2, FORMAT_ID_MP3, FORMAT_ID_ADTS]
        .contains(&reader.format_info().format)
    {
        view.blanks = tags::all(&mut file, begin).map_err(Failure::Closed)?;
        if !view.blanks.is_empty() {
            reader = self::reader(path, view.clone(), read)?;
        }
    }
    Ok((view, reader))
}

/// A reader for what `view` shows of a file.
fn reader(
    path: &Path,
    view: View,
    read: &Arc<AtomicU64>,
) -> Result<Box<dyn FormatReader>, Failure> {
    let source = Source::open(path, view, read.clone()).map_err(Failure::Closed)?;
    let stream = MediaSourceStream::new(Box::new(source), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|extension| extension.to_str()) {
        hint.with_extension(extension);
    }
    let probe = symphonia::default::get_probe();
    let reader = careful(|| probe.probe(&hint, stream, Default::default(), Default::default()));
    reader.map_err(|error| match error {
        Error::IoError(error) if error.raw_os_error().is_some() => Failure::Closed(error),
        _ => Failure::Unknown,
    })
}
