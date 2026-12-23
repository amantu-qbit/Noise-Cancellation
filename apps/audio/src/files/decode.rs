//! Reads the sound in files of all kinds.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use symphonia::core::codecs::audio::AudioDecoder;
use symphonia::core::errors::{Error, Result as Outcome};
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatReader, SeekMode, SeekTo, Track, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::units::{TimeBase, Timestamp};

/// The longest gap that a damaged piece of a file leaves, in seconds.
const GAP: f64 = 1.0;
/// More frames than a packet of any format has. Decoders set memory aside for as many as a file
/// claims, and one that is damaged may claim anything.
const PACKET: u64 = 1 << 20;
/// Seconds that a decoder is given before the place that is wanted. Some need a moment until all
/// is right, and some files know their places only roughly.
const APPROACH: f64 = 0.2;

/// A file that sound is read from, piece by piece.
pub struct Decoder {
    reader: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track: u32,
    rate: u32,
    channels: usize,
    length: Option<u64>,
    fine: bool,
    base: Base,
    /// The latest piece, interleaved.
    piece: Vec<f32>,
    /// Whether the latest piece has not been handed out yet.
    waiting: bool,
    /// Frames before this one are left out.
    from: u64,
    read: Arc<AtomicU64>,
    size: u64,
}

/// Why a file cannot be read.
#[derive(Debug)]
pub enum Failure {
    /// It is not there, or the system does not let us have it.
    Closed(io::Error),
    /// It holds nothing that sounds.
    Unknown,
}

impl Failure {
    /// What to tell the person.
    pub fn message(&self) -> &'static str {
        match self {
            Failure::Unknown => "This is not an audio file Quell can read.",
            Failure::Closed(error) => match error.kind() {
                io::ErrorKind::NotFound => "The file is not there any more.",
                io::ErrorKind::PermissionDenied => "Quell is not allowed to read this file.",
                _ => "The file could not be read.",
            },
        }
    }
}

impl Decoder {
    pub fn open(path: &Path) -> Result<Self, Failure> {
        let about = path.metadata().map_err(Failure::Closed)?;
        // Windows would not let us open a folder, others would.
        if !about.is_file() {
            return Err(Failure::Unknown);
        }
        let file = File::open(path).map_err(Failure::Closed)?;
        let (size, read) = (about.len(), Arc::new(AtomicU64::new(0)));
        let source = Source {
            file,
            size,
            read: read.clone(),
        };
        let stream = MediaSourceStream::new(Box::new(source), Default::default());
        let mut hint = Hint::new();
        if let Some(extension) = path.extension().and_then(|extension| extension.to_str()) {
            hint.with_extension(extension);
        }
        let probe = symphonia::default::get_probe();
        let reader = careful(|| probe.probe(&hint, stream, Default::default(), Default::default()));
        let reader = reader.map_err(|_| Failure::Unknown)?;
        let track = reader
            .default_track(TrackType::Audio)
            .ok_or(Failure::Unknown)?;
        let decoder = decoder(track)?;
        let base = Base::new(track);
        let mut decoder = Self {
            track: track.id,
            rate: 0,
            channels: 0,
            length: track.num_frames,
            fine: fine(decoder.as_ref()),
            base,
            decoder,
            reader,
            piece: Vec::new(),
            waiting: false,
            from: 0,
            read,
            size,
        };
        // What a file says about itself may be wrong or missing. What comes out of it is not.
        if !decoder.decode().map_err(Failure::Closed)? || decoder.rate == 0 {
            return Err(Failure::Unknown);
        }
        decoder.waiting = true;
        let duration = decoder.base.duration;
        let length = duration.map(|seconds| (seconds * decoder.rate as f64).round() as u64);
        decoder.length = decoder.length.or(length).filter(|&length| length > 0);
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
        self.fine
    }

    /// How much of the file has been read, from 0 to 1.
    pub fn progress(&self) -> f64 {
        (self.read.load(Relaxed) as f64 / self.size.max(1) as f64).min(1.0)
    }

    /// Go to the frame `frame`.
    pub fn seek(&mut self, frame: u64) -> io::Result<()> {
        let ts = self
            .base
            .stamp((frame as f64 / self.rate as f64 - APPROACH).max(0.0));
        let to = SeekTo::Timestamp {
            ts,
            track_id: self.track,
        };
        careful(|| self.reader.seek(SeekMode::Accurate, to)).map_err(io::Error::other)?;
        self.decoder.reset();
        (self.waiting, self.from) = (false, frame);
        Ok(())
    }

    /// Append the next piece, interleaved, to `samples`. Returns false at the end of the file.
    pub fn read(&mut self, samples: &mut Vec<f32>) -> io::Result<bool> {
        let there = std::mem::take(&mut self.waiting) || self.decode()?;
        if there {
            samples.extend_from_slice(&self.piece);
        }
        Ok(there)
    }

    /// Decode the next piece. Returns false at the end of the file.
    fn decode(&mut self) -> io::Result<bool> {
        loop {
            let packet = match careful(|| self.reader.next_packet()) {
                Ok(Some(packet)) => packet,
                Ok(None) => return Ok(false),
                // A file that ends too early is good up to there.
                Err(Error::IoError(error)) if error.kind() == io::ErrorKind::UnexpectedEof => {
                    return Ok(false)
                }
                Err(Error::IoError(error)) => return Err(error),
                // Whatever follows is something else than what the file has begun with.
                Err(_) => return Ok(false),
            };
            if packet.track_id != self.track {
                continue;
            }
            // What an encoder has put in front is not counted.
            let place = packet.pts.get() + packet.trim_start.get() as i64;
            match careful(|| self.decoder.decode(&packet)) {
                Ok(sound) => {
                    let (rate, channels) = (sound.spec().rate(), sound.spec().channels().count());
                    if self.rate == 0 {
                        (self.rate, self.channels) = (rate, channels);
                    } else if (rate, channels) != (self.rate, self.channels) {
                        return Ok(false);
                    }
                    sound.copy_to_vec_interleaved(&mut self.piece);
                }
                // A damaged piece is silent, so that everything after it stays in its place.
                Err(Error::DecodeError(_) | Error::IoError(_)) => {
                    let seconds = self.base.seconds(packet.dur.get() as i64).min(GAP);
                    let frames = (seconds * self.rate as f64).round() as usize;
                    self.piece.clear();
                    self.piece.resize(frames * self.channels, 0.0);
                }
                Err(_) => return Ok(false),
            }
            if self.piece.is_empty() {
                continue;
            }
            let origin = *self.base.origin.get_or_insert(place);
            if self.from > 0 {
                let start = self.base.seconds(place - origin) * self.rate as f64;
                let early = (self.from as f64 - start).round();
                if early < 0.0 {
                    let late = (-early).min(GAP * self.rate as f64) as usize * self.channels;
                    self.piece.splice(..0, std::iter::repeat_n(0.0, late));
                }
                let early = early.max(0.0) as usize * self.channels;
                self.piece.drain(..early.min(self.piece.len()));
            }
            if !self.piece.is_empty() {
                self.from = 0;
                return Ok(true);
            }
        }
    }
}

fn decoder(track: &Track) -> Result<Box<dyn AudioDecoder>, Failure> {
    let parameters = track
        .codec_params
        .as_ref()
        .and_then(|parameters| parameters.audio());
    let parameters = parameters
        .filter(|parameters| parameters.max_frames_per_packet <= Some(PACKET))
        .ok_or(Failure::Unknown)?;
    let codecs = symphonia::default::get_codecs();
    let decoder = careful(|| codecs.make_audio_decoder(parameters, &Default::default()));
    decoder.map_err(|_| Failure::Unknown)
}

/// Let somebody else's code work on a file. One that is damaged may make it panic, which shall not
/// be worse than any other error: there are more files to be cleaned.
fn careful<T>(work: impl FnOnce() -> Outcome<T>) -> Outcome<T> {
    let panicked = |_| Err(Error::DecodeError("the decoder has panicked"));
    catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(panicked)
}

/// Whether samples have more than 16 bits. Those that were squeezed have fewer that matter.
fn fine(decoder: &dyn AudioDecoder) -> bool {
    let parameters = decoder.codec_params();
    match decoder.codec_info().short_name {
        "flac" => parameters.bits_per_sample > Some(16),
        // The sixth byte of the settings that come with it.
        "alac" => parameters.extra_data.as_ref().and_then(|data| data.get(5)) > Some(&16),
        name => {
            name.starts_with("pcm") && ["24", "32", "64"].iter().any(|bits| name.contains(bits))
        }
    }
}

/// How a track counts time.
struct Base {
    unit: Option<TimeBase>,
    /// Where the sound begins.
    origin: Option<i64>,
    /// Length in seconds.
    duration: Option<f64>,
}

impl Base {
    fn new(track: &Track) -> Self {
        let mut base = Self {
            unit: track.time_base,
            origin: None,
            duration: None,
        };
        base.duration = track
            .duration
            .map(|duration| base.seconds(duration.get() as i64));
        base
    }

    fn unit(&self) -> f64 {
        self.unit.map_or(0.0, |unit| {
            unit.numer.get() as f64 / unit.denom.get() as f64
        })
    }

    fn seconds(&self, stamps: i64) -> f64 {
        stamps as f64 * self.unit()
    }

    fn stamp(&self, seconds: f64) -> Timestamp {
        Timestamp::new(self.origin.unwrap_or(0) + (seconds / self.unit()) as i64)
    }
}

/// A file that tells how far it has been read.
struct Source {
    file: File,
    size: u64,
    read: Arc<AtomicU64>,
}

impl Read for Source {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let count = self.file.read(bytes)?;
        self.read.fetch_add(count as u64, Relaxed);
        Ok(count)
    }
}

impl Seek for Source {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let place = self.file.seek(to)?;
        self.read.store(place, Relaxed);
        Ok(place)
    }
}

impl MediaSource for Source {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.size)
    }
}
