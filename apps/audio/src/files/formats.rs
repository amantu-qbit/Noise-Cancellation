//! What Quell can read, and what to say about the rest.

use super::convert::is_possible;
use super::source::Window;
use crate::work::engine_rate;
use std::io;
use std::ops::RangeInclusive;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::LazyLock;
use symphonia::core::codecs::audio::{well_known as known, AudioCodecId, AudioDecoder};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::errors::{Error, Result as Outcome};
use symphonia::core::formats::Track;
use symphonia_opus::OpusDecoder;

/// All decoders there are.
static DECODERS: LazyLock<CodecRegistry> = LazyLock::new(|| {
    let mut decoders = CodecRegistry::new();
    symphonia::default::register_enabled_codecs(&mut decoders);
    decoders.register_audio_decoder::<OpusDecoder>();
    decoders
});

/// The rates that recordings have, from the poorest telephone to the devices of laboratories.
const RATES: RangeInclusive<u32> = 2_000..=768_000;
/// The engine takes no more channels than this.
const CHANNELS: usize = 64;
/// More samples than a packet of any format has. Decoders set memory aside for as many as a file
/// claims, and one that is damaged may claim anything.
const PACKET: u64 = 1 << 20;
/// Whatever has gone into Opus, this is the rate of what comes out.
pub const OPUS: u32 = 48_000;

/// How files begin that hold sound of a kind Quell cannot read.
const BEGINNINGS: [(usize, &[u8], &str); 22] = [
    (0, b"\x30\x26\xB2\x75\x8E\x66\xCF\x11", "Windows Media"),
    (0, b"\x0B\x77", "AC-3"),
    (0, b"\x7F\xFE\x80\x01", "DTS"),
    (0, b"#!AMR", "AMR"),
    (0, b"wvpk", "WavPack"),
    (0, b"MAC ", "Monkey's Audio"),
    (0, b"MPCK", "Musepack"),
    (0, b"MP+", "Musepack"),
    (0, b"TTA1", "TTA"),
    (0, b".snd", "AU"),
    (0, b"riff\x2E\x91\xCF\x11", "Wave64"),
    (0, b"RF64", "RF64"),
    (0, b"BW64", "BW64"),
    (0, b"DSD ", "DSD"),
    (0, b"FRM8", "DSD"),
    (0, b".RMF", "RealMedia"),
    (0, b".ra\xFD", "RealAudio"),
    (0, b"MThd", "MIDI"),
    (0, b"\x00\x00\x01\xBA", "MPEG video"),
    (0, b"FLV", "Flash video"),
    (8, b"AVI ", "AVI"),
    (28, b"Speex   ", "Speex"),
];

/// Why a file cannot be read.
#[derive(Debug)]
pub enum Failure {
    /// It is not there, or the system does not let us have it.
    Closed(io::Error),
    /// It is a folder.
    Folder,
    /// There is nothing in it.
    Empty,
    /// It holds nothing that sounds.
    Unknown,
    /// It holds sound of a kind that nothing here can decode.
    Foreign(&'static str),
    /// It claims to have a rate that no recording has.
    Rate,
    /// It has more channels than the engine takes.
    Channels,
}

impl Failure {
    /// What to tell the person.
    pub fn message(&self) -> String {
        let message = match self {
            Failure::Folder => "This is a folder. Add the recordings in it instead.",
            Failure::Empty => "This file is empty.",
            Failure::Unknown => "This is not an audio file Quell can read.",
            Failure::Foreign(name) => {
                return format!("Quell cannot read {name}. Convert the file to WAV first.")
            }
            Failure::Rate => {
                "This file has a sample rate that no recording has. It may be damaged."
            }
            Failure::Channels => "This file has more channels than Quell can clean.",
            Failure::Closed(error) => match error.kind() {
                io::ErrorKind::NotFound => "The file is not there any more.",
                io::ErrorKind::PermissionDenied => "Quell is not allowed to read this file.",
                _ => "The file could not be read.",
            },
        };
        message.into()
    }
}

/// Whether sound of this form can be cleaned.
pub fn check(rate: u32, channels: usize) -> Result<(), Failure> {
    if !RATES.contains(&rate) {
        return Err(Failure::Rate);
    }
    if channels == 0 || channels > CHANNELS || !is_possible(rate, engine_rate(rate), channels) {
        return Err(Failure::Channels);
    }
    Ok(())
}

/// The decoder for a track, and the frames in front that are not part of the sound.
pub fn decoder(track: &Track) -> Result<(Box<dyn AudioDecoder>, usize), Failure> {
    let parameters = track
        .codec_params
        .as_ref()
        .and_then(|parameters| parameters.audio());
    let mut parameters = parameters.ok_or(Failure::Unknown)?.clone();
    let channels = parameters.channels.as_ref().map_or(1, |all| all.count());
    if channels > CHANNELS {
        return Err(Failure::Channels);
    }
    let frames = parameters.max_frames_per_packet.unwrap_or(0);
    if frames.saturating_mul(channels as u64) > PACKET {
        return Err(Failure::Unknown);
    }
    let mut skip = 0;
    if parameters.codec == known::CODEC_ID_OPUS {
        let (settings, front) = opus(parameters.extra_data.take(), channels);
        parameters.extra_data = Some(settings);
        parameters.sample_rate = Some(OPUS);
        skip = front;
    }
    let decoder = careful(|| DECODERS.make_audio_decoder(&parameters, &Default::default()));
    let failure = |_| name(parameters.codec).map_or(Failure::Unknown, Failure::Foreign);
    Ok((decoder.map_err(failure)?, skip))
}

/// The settings of Opus as they are written in Ogg files, and the frames that they say are not
/// part of the sound.
fn opus(settings: Option<Box<[u8]>>, channels: usize) -> (Box<[u8]>, usize) {
    let mut settings = settings.unwrap_or_default();
    if settings.len() < 19 || !settings.starts_with(b"OpusHead") {
        settings = Box::new(*b"OpusHead\x01\0\0\0\x80\xBB\0\0\0\0\0");
        settings[9] = channels as u8;
    }
    // MP4 files have a version of their own, with the high byte of every number first.
    if settings[8] == 0 {
        settings[8] = 1;
        for number in [10..12, 12..16, 16..18] {
            settings[number].reverse();
        }
    }
    // It has the one in the middle between those at the sides, and the one for the deepest sounds
    // at the end. All others have the order of WAV files.
    let order: &[usize] = match settings[9] {
        3 => &[0, 2, 1],
        5 => &[0, 2, 1, 3, 4],
        6 => &[0, 2, 1, 5, 3, 4],
        7 => &[0, 2, 1, 6, 5, 3, 4],
        8 => &[0, 2, 1, 7, 5, 6, 3, 4],
        _ => &[],
    };
    // Where every channel comes from. Of other families, nobody knows what the channels are.
    let table = 21..21 + order.len();
    if let (1, Some(table)) = (settings[18], settings.get_mut(table)) {
        let old = table.to_vec();
        for (place, &from) in table.iter_mut().zip(order) {
            *place = old[from];
        }
    }
    let skip = u16::from_le_bytes([settings[10], settings[11]]);
    (settings, skip as usize)
}

/// What people call the sound of a codec that may be found in a file, but cannot be decoded.
fn name(codec: AudioCodecId) -> Option<&'static str> {
    Some(match codec {
        known::CODEC_ID_AAC => "this kind of AAC",
        known::CODEC_ID_OPUS => "this kind of Opus",
        known::CODEC_ID_AC3 => "AC-3",
        known::CODEC_ID_EAC3 => "E-AC-3",
        known::CODEC_ID_AC4 => "AC-4",
        known::CODEC_ID_DCA => "DTS",
        known::CODEC_ID_TRUEHD => "Dolby TrueHD",
        known::CODEC_ID_SPEEX => "Speex",
        known::CODEC_ID_MUSEPACK => "Musepack",
        known::CODEC_ID_WAVPACK => "WavPack",
        known::CODEC_ID_MONKEYS_AUDIO => "Monkey's Audio",
        known::CODEC_ID_TTA => "TTA",
        known::CODEC_ID_WMA => "Windows Media",
        known::CODEC_ID_ATRAC1
        | known::CODEC_ID_ATRAC3
        | known::CODEC_ID_ATRAC3PLUS
        | known::CODEC_ID_ATRAC9 => "ATRAC",
        known::CODEC_ID_RA10
        | known::CODEC_ID_RA20
        | known::CODEC_ID_COOK
        | known::CODEC_ID_SIPR
        | known::CODEC_ID_RALF => "RealAudio",
        _ => return None,
    })
}

/// Why the file that begins at `begin` cannot be read, of which not even the kind is known.
pub fn foreign(path: &Path, begin: u64) -> Failure {
    let begin = Window::open(path).and_then(|mut file| Ok(file.at(begin, 64)?.to_vec()));
    let begin = match begin {
        Ok(begin) => begin,
        Err(error) => return Failure::Closed(error),
    };
    let is_at = |place: usize, bytes: &[u8]| begin.get(place..place + bytes.len()) == Some(bytes);
    // A WAV file may hold sound of any kind, which has a number.
    if is_at(0, b"RIFF") && is_at(8, b"WAVEfmt ") {
        let name = match begin.get(20..22) {
            Some([0x31, 0]) => "WAV files with GSM",
            Some([0x50 | 0x55, 0]) => "WAV files with MP3",
            Some([0x60..=0x63, 1]) => "WAV files with Windows Media",
            Some([0x92, 0] | [0, 0x20]) => "WAV files with AC-3",
            Some([1, 0x20]) => "WAV files with DTS",
            _ => return Failure::Unknown,
        };
        return Failure::Foreign(name);
    }
    let known = BEGINNINGS
        .iter()
        .find(|(place, bytes, _)| is_at(*place, bytes));
    known.map_or(Failure::Unknown, |(_, _, name)| Failure::Foreign(name))
}

/// Let somebody else's code work on a file. One that is damaged may make it panic, which shall not
/// be worse than any other error: there are more files to be cleaned.
pub fn careful<T>(work: impl FnOnce() -> Outcome<T>) -> Outcome<T> {
    let panicked = |_| Err(Error::DecodeError("the decoder has panicked"));
    catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(panicked)
}
