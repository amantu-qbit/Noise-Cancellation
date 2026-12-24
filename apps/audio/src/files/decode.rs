//! Reads the sound in files of all kinds. What is damaged becomes silence, so that everything
//! behind it stays in its place.

use super::convert::{is_possible, Converter};
use super::formats::{check, Failure};
use super::packets::{Event, Packets, PATIENCE};
use super::part::{Part, Sound};
use super::source::View;
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};

/// Frames of silence that are handed out at a time.
const PORTION: u64 = 1 << 14;

/// A file that sound is read from, piece by piece.
pub struct Decoder {
    path: PathBuf,
    packets: Packets,
    /// The recording that is read, of which there are several if files were joined.
    part: Part,
    /// The form of the sound that is handed out, which is that of the first part.
    rate: u32,
    channels: usize,
    length: Option<u64>,
    /// What brings the present part into that form, if it has another.
    fit: Option<Fit>,
    /// What waits to be handed out.
    pieces: VecDeque<Piece>,
    /// Frames that were put there, and those that have been taken.
    made: u64,
    taken: u64,
    /// Frames before this one are left out.
    from: u64,
    /// Where to find some of the packets again.
    marks: Vec<Mark>,
    /// The packet to begin with, if it is still to come.
    awaited: Option<Mark>,
    /// Packets in a row that could not be decoded.
    bad: usize,
    /// Whether something is silent because of a damage, or missing, or more was to come.
    silent: bool,
    missing: bool,
    short: bool,
    ended: bool,
}

/// The way through a file that has been read to its end.
#[derive(Clone, Debug, Default)]
pub struct Map {
    /// What the readers have seen of it.
    views: Vec<View>,
    /// Where to find some of the packets again, about one for every second.
    marks: Vec<Mark>,
}

/// A packet, and the first frame that it has given.
#[derive(Clone, Copy, Debug)]
struct Mark {
    /// The number of the file, if several were joined, that of the recording in it, and the stamp
    /// of the packet in there.
    place: (usize, usize, i64),
    frame: u64,
    /// Seconds of small gaps before it that nothing was put into.
    behind: f64,
}

enum Piece {
    /// Interleaved samples.
    Sound(Vec<f32>),
    /// So many silent frames.
    Silence(u64),
}

/// Brings sound into another form: rate and channels.
struct Fit {
    form: (u32, usize),
    into: (u32, usize),
    converter: Option<Converter>,
    /// Frames that were there before, and those that have been put in since.
    begin: u64,
    count: u64,
}

impl Decoder {
    pub fn open(path: &Path) -> Result<Self, Failure> {
        let about = fs::metadata(path).map_err(Failure::Closed)?;
        if about.is_dir() {
            return Err(Failure::Folder);
        }
        if about.is_file() && about.len() == 0 {
            return Err(Failure::Empty);
        }
        let mut packets = Packets::open(path)?;
        let mut part = Part::new(packets.enter()?);
        if let Some(failure) = part.failure.take() {
            return Err(failure);
        }
        let mut decoder = Self {
            path: path.into(),
            packets,
            part,
            rate: 0,
            channels: 0,
            length: None,
            fit: None,
            pieces: VecDeque::new(),
            made: 0,
            taken: 0,
            from: 0,
            marks: Vec::new(),
            awaited: None,
            bad: 0,
            silent: false,
            missing: false,
            short: false,
            ended: false,
        };
        // What a file says about itself may be wrong or missing. What comes out of it is not.
        while decoder.rate == 0 {
            if !decoder.advance()? {
                return Err(Failure::Unknown);
            }
        }
        let length = decoder.part.length();
        decoder.length = length.map(|length| (length * decoder.rate as f64).round() as u64);
        Ok(decoder)
    }

    /// Frames per second.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Length in frames, if the file says it.
    pub fn length(&self) -> Option<u64> {
        self.length
    }

    /// Whether 16 bits are not enough for its samples.
    pub fn fine(&self) -> bool {
        self.part.is_fine()
    }

    /// How much of the file has been read, from 0 to 1.
    pub fn progress(&self) -> f64 {
        self.packets.progress()
    }

    /// The way through the file, as far as it has been read.
    pub fn map(&self) -> Map {
        Map {
            views: self.packets.views().to_vec(),
            marks: self.marks.clone(),
        }
    }

    /// What the person has to know about a file that has been read to its end.
    pub fn harm(&self) -> Option<&'static str> {
        // What is missing may be too short to show in the time of the packets.
        let is_told = self.silent || self.missing || self.short;
        let is_hurt = !is_told && self.packets.views().iter().any(|view| view.is_hurt);
        match (self.silent, self.missing || is_hurt, self.short) {
            (true, false, false) => Some("Some parts of this file were damaged and are silent."),
            (true, ..) => Some("Some parts of this file were damaged and are silent or missing."),
            (_, true, _) => Some("Some parts of this file were damaged and are missing."),
            (_, _, true) => Some("This file is shorter than it says. Its end may be missing."),
            _ => None,
        }
    }

    /// Go to the frame `frame`. The map is from when the whole file was read. A file that counts
    /// its frames itself needs none, as those do that Quell has written.
    pub fn seek(&mut self, frame: u64, map: Option<&Map>) -> Result<(), Failure> {
        let about = if let Some(map) = map {
            // Decoders need a moment until all is right. They get one second at least.
            let behind = map.marks.partition_point(|mark| mark.frame <= frame);
            let Some(enter) = behind.checked_sub(2) else {
                *self = Self::open(&self.path)?;
                self.from = frame;
                return Ok(());
            };
            let (file, part, stamp) = map.marks[enter].place;
            self.packets = Packets::within(&self.path, &map.views[..=file])?;
            self.awaited = Some(map.marks[enter + 1]);
            self.packets.seek(part, stamp)?
        } else {
            self.packets = Packets::open(&self.path)?;
            let about = self.packets.seek(0, frame as i64)?;
            let first = match self.packets.ahead() {
                Some(Event::Packet(packet)) => packet.pts.get() as u64,
                _ => 0,
            };
            (self.made, self.taken) = (first, first);
            about
        };
        self.part = Part::within(about);
        self.fit = None;
        self.pieces.clear();
        (self.from, self.ended) = (frame, false);
        Ok(())
    }

    /// Append the next piece, interleaved, to `samples`. Returns false at the end of the file.
    pub fn read(&mut self, samples: &mut Vec<f32>) -> Result<bool, Failure> {
        loop {
            let Some(piece) = self.pieces.pop_front() else {
                if !self.advance()? {
                    return Ok(false);
                }
                continue;
            };
            let count = match &piece {
                Piece::Sound(sound) => (sound.len() / self.channels) as u64,
                Piece::Silence(count) => (*count).min(PORTION),
            };
            let early = self.from.saturating_sub(self.taken).min(count);
            self.taken += count;
            if let Piece::Silence(all) = piece {
                if all > count {
                    self.pieces.push_front(Piece::Silence(all - count));
                }
            }
            if early < count {
                match piece {
                    Piece::Sound(sound) => {
                        samples.extend_from_slice(&sound[early as usize * self.channels..]);
                    }
                    Piece::Silence(_) => {
                        let count = (count - early) as usize * self.channels;
                        samples.resize(samples.len() + count, 0.0);
                    }
                }
                return Ok(true);
            }
        }
    }

    /// Take in what comes next in the file. Returns false at its end.
    fn advance(&mut self) -> Result<bool, Failure> {
        if self.ended {
            return Ok(false);
        }
        let (event, hurt) = self.packets.next().map_err(Failure::Closed)?;
        if hurt {
            self.part.hurt();
        }
        let last = self.part.last();
        match event {
            Event::Packet(packet) => {
                // The reader may have passed over something without a word.
                let is_late = self.part.is_late(&packet);
                if is_late && self.packets.repair(last).map_err(Failure::Closed)? {
                    return Ok(true);
                }
                let about = &self.part.about;
                let place = (about.file, about.part, packet.pts.get());
                if let Some(mark) = self.awaited.filter(|mark| mark.place == place) {
                    (self.made, self.taken) = (mark.frame, mark.frame);
                    (self.fit, self.awaited) = (None, None);
                    self.part.begin(mark.behind);
                }
                let is_whole = self.part.is_begun();
                match self.part.decode(packet, &self.packets) {
                    Some(sound) => {
                        self.bad = 0;
                        self.put(sound, is_whole.then_some(place))?;
                    }
                    None => self.bad += 1,
                }
                if self.bad > PATIENCE {
                    self.end();
                    self.ended = true;
                }
            }
            Event::Part(about) => {
                self.end();
                self.part = Part::new(about);
            }
            Event::End => {
                let is_short = self.part.rest().short;
                if is_short && self.packets.repair(last).map_err(Failure::Closed)? {
                    return Ok(true);
                }
                self.end();
                self.ended = true;
            }
        }
        if self.awaited.is_some() {
            self.pieces.clear();
        }
        Ok(true)
    }

    /// Put the latest sound of the part to the others. `place` is that of its packet, if that can
    /// be found again.
    fn put(&mut self, sound: Sound, place: Option<(usize, usize, i64)>) -> Result<(), Failure> {
        let form = (sound.rate, sound.channels);
        if self.rate == 0 {
            check(sound.rate, sound.channels)?;
            (self.rate, self.channels) = form;
        }
        (self.silent, self.missing) = (self.silent | sound.damaged, self.missing | sound.missing);
        if sound.silence > 0.0 {
            self.pause(sound.silence);
        }
        let samples = std::mem::take(&mut self.part.samples);
        let count = (samples.len() / sound.channels) as u64;
        if count == 0 {
            return Ok(());
        }
        if self.fit.as_ref().is_some_and(|fit| fit.form != form) {
            self.finish();
        }
        if form != (self.rate, self.channels) && self.fit.is_none() {
            if check(sound.rate, sound.channels).is_err()
                || !is_possible(sound.rate, self.rate, self.channels)
            {
                self.pause(count as f64 / sound.rate as f64);
                self.silent = true;
                return Ok(());
            }
            self.fit = Some(Fit::new(form, (self.rate, self.channels), self.made));
        }
        let frame = self.fit.as_ref().map_or(self.made, Fit::next);
        let last = self.marks.last().map_or(0, |mark| mark.frame);
        if let Some(place) = place.filter(|_| frame >= last + self.rate as u64) {
            let behind = self.part.behind;
            self.marks.push(Mark {
                place,
                frame,
                behind,
            });
        }
        let samples = match &mut self.fit {
            Some(fit) => fit.put(&samples),
            None => samples,
        };
        self.push(samples);
        Ok(())
    }

    fn push(&mut self, samples: Vec<f32>) {
        self.made += (samples.len() / self.channels) as u64;
        self.pieces.push_back(Piece::Sound(samples));
    }

    /// Put in so many seconds of silence.
    fn pause(&mut self, seconds: f64) {
        self.finish();
        let frames = (seconds * self.rate as f64).round() as u64;
        self.made += frames;
        self.pieces.push_back(Piece::Silence(frames));
    }

    /// Put in what is still held back.
    fn finish(&mut self) {
        if let Some(mut fit) = self.fit.take() {
            self.push(fit.finish());
        }
    }

    /// The part is over.
    fn end(&mut self) {
        let rest = self.part.rest();
        if rest.silence > 0.0 {
            self.pause(rest.silence);
            self.silent = true;
        }
        self.finish();
        // Half a packet may be left where a file was cut off, which is told already.
        let is_rest = self.short && self.part.last().is_none();
        self.missing |= rest.missing && !is_rest;
        self.short |= rest.short;
    }
}

impl Fit {
    fn new(from: (u32, usize), to: (u32, usize), begin: u64) -> Self {
        Self {
            form: from,
            into: to,
            converter: (from.0 != to.0).then(|| Converter::new(from.0, to.0, to.1)),
            begin,
            count: 0,
        }
    }

    /// The number of the frame that comes out for the next one that is put in.
    fn next(&self) -> u64 {
        let ratio = self.into.0 as f64 / self.form.0 as f64;
        self.begin + (self.count as f64 * ratio).round() as u64
    }

    fn put(&mut self, samples: &[f32]) -> Vec<f32> {
        let ((_, from), (_, to)) = (self.form, self.into);
        self.count += (samples.len() / from) as u64;
        // One channel for all, or the mean of those that have to share one.
        let mut mixed = Vec::with_capacity(samples.len() / from * to);
        for frame in samples.chunks_exact(from) {
            mixed.extend((0..to).map(|channel| {
                let same = frame.iter().skip(channel % from).step_by(to);
                same.clone().sum::<f32>() / same.count() as f32
            }));
        }
        let Some(converter) = &mut self.converter else {
            return mixed;
        };
        let mut converted = Vec::new();
        converter.convert(&mixed, &mut converted, false);
        converted
    }

    fn finish(&mut self) -> Vec<f32> {
        let mut rest = Vec::new();
        if let Some(converter) = &mut self.converter {
            converter.convert(&[], &mut rest, true);
        }
        rest
    }
}
