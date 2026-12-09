//! Minimal WAV reading and writing.
//!
//! Reads 8/16/24/32-bit PCM, 32/64-bit float, A-law and mu-law, including
//! the "extensible" header variant and streams of unknown length (as written
//! to a pipe by ffmpeg or sox). Writes 16/24/32-bit PCM and 32-bit float.
//! Samples are exchanged as interleaved `f32` in the range -1 to 1.

use std::fmt;
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};

/// How samples are stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    /// Signed integers (unsigned for 8-bit).
    Pcm,
    /// IEEE floating point.
    Float,
    /// G.711 A-law, 8 bits per sample.
    ALaw,
    /// G.711 mu-law, 8 bits per sample.
    MuLaw,
}

/// Format of a WAV stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WavSpec {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub encoding: Encoding,
}

impl WavSpec {
    /// 16-bit PCM.
    pub fn pcm16(sample_rate: u32, channels: u16) -> Self {
        Self {
            sample_rate,
            channels,
            bits_per_sample: 16,
            encoding: Encoding::Pcm,
        }
    }

    /// 32-bit float.
    pub fn float32(sample_rate: u32, channels: u16) -> Self {
        Self {
            sample_rate,
            channels,
            bits_per_sample: 32,
            encoding: Encoding::Float,
        }
    }

    /// The closest format this module can write: the same format where
    /// possible, otherwise 16-bit PCM (for 8-bit and G.711 input) or 32-bit
    /// float (for 64-bit float input).
    pub fn writable(self) -> Self {
        match (self.encoding, self.bits_per_sample) {
            (Encoding::Pcm, 16 | 24 | 32) | (Encoding::Float, 32) => self,
            (Encoding::Float, _) => Self::float32(self.sample_rate, self.channels),
            _ => Self::pcm16(self.sample_rate, self.channels),
        }
    }

    fn bytes_per_sample(self) -> usize {
        (self.bits_per_sample as usize).div_ceil(8)
    }
}

/// WAV parsing and I/O errors.
#[derive(Debug)]
pub enum WavError {
    Io(io::Error),
    /// The data is not a valid WAV stream.
    Invalid(&'static str),
    /// The stream is valid but uses a format this module does not handle.
    Unsupported(String),
}

impl fmt::Display for WavError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WavError::Io(e) => write!(f, "I/O error: {e}"),
            WavError::Invalid(what) => write!(f, "invalid WAV data: {what}"),
            WavError::Unsupported(what) => write!(f, "unsupported WAV format: {what}"),
        }
    }
}

impl std::error::Error for WavError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            WavError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for WavError {
    fn from(e: io::Error) -> Self {
        WavError::Io(e)
    }
}

/// Read until `buf` is full or the input ends; returns the bytes read.
fn read_full<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

fn skip<R: Read>(reader: &mut R, mut count: u64) -> io::Result<()> {
    let mut sink = [0u8; 4096];
    while count > 0 {
        let want = count.min(sink.len() as u64) as usize;
        let got = read_full(reader, &mut sink[..want])?;
        if got == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        count -= got as u64;
    }
    Ok(())
}

fn mulaw_to_linear(byte: u8) -> i16 {
    let u = !byte;
    let t = ((((u & 0x0f) as i32) << 3) + 0x84) << ((u >> 4) & 0x07);
    (if u & 0x80 != 0 { 0x84 - t } else { t - 0x84 }) as i16
}

fn alaw_to_linear(byte: u8) -> i16 {
    let a = byte ^ 0x55;
    let mantissa = ((a & 0x0f) as i32) << 4;
    let t = match (a >> 4) & 0x07 {
        0 => mantissa + 8,
        seg => (mantissa + 0x108) << (seg - 1),
    };
    (if a & 0x80 != 0 { t } else { -t }) as i16
}

/// Streaming WAV decoder.
#[derive(Debug)]
pub struct WavReader<R> {
    reader: R,
    spec: WavSpec,
    /// Sample bytes left, or `None` to read until the input ends.
    remaining: Option<u64>,
    buf: Vec<u8>,
}

impl<R: Read> WavReader<R> {
    /// Parse the header, leaving the reader at the first sample.
    pub fn new(mut reader: R) -> Result<Self, WavError> {
        let mut riff = [0u8; 12];
        if read_full(&mut reader, &mut riff)? != 12
            || (&riff[0..4] != b"RIFF" && &riff[0..4] != b"RF64")
            || &riff[8..12] != b"WAVE"
        {
            return Err(WavError::Invalid("missing RIFF/WAVE header"));
        }

        let mut spec = None;
        loop {
            let mut head = [0u8; 8];
            if read_full(&mut reader, &mut head)? != 8 {
                return Err(WavError::Invalid("no data chunk"));
            }
            let size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as u64;
            match &head[0..4] {
                b"fmt " => {
                    if !(16..=4096).contains(&size) {
                        return Err(WavError::Invalid("bad fmt chunk size"));
                    }
                    let mut fmt = vec![0u8; size as usize];
                    if read_full(&mut reader, &mut fmt)? != fmt.len() {
                        return Err(WavError::Invalid("truncated fmt chunk"));
                    }
                    if size % 2 == 1 {
                        skip(&mut reader, 1)?;
                    }
                    spec = Some(parse_fmt(&fmt)?);
                }
                b"data" => {
                    let spec = spec.ok_or(WavError::Invalid("data chunk before fmt chunk"))?;
                    // Writers that do not know the length up front leave 0 or
                    // all ones; in both cases read to the end of the input.
                    let remaining = match size {
                        0 | 0xffff_ffff => None,
                        n => Some(n),
                    };
                    return Ok(Self {
                        reader,
                        spec,
                        remaining,
                        buf: Vec::new(),
                    });
                }
                _ => skip(&mut reader, size + (size & 1))
                    .map_err(|_| WavError::Invalid("truncated chunk"))?,
            }
        }
    }

    /// Format of the stream.
    pub fn spec(&self) -> WavSpec {
        self.spec
    }

    /// Number of samples (across all channels) still to be read, when the
    /// header declares a length.
    pub fn samples_remaining(&self) -> Option<u64> {
        self.remaining
            .map(|bytes| bytes / self.spec.bytes_per_sample() as u64)
    }

    /// Decode up to `max_samples` interleaved samples and append them to
    /// `out`. Returns the number appended; zero means the stream has ended.
    pub fn read_samples(&mut self, out: &mut Vec<f32>, max_samples: usize) -> io::Result<usize> {
        let bps = self.spec.bytes_per_sample();
        let mut want = max_samples.saturating_mul(bps) as u64;
        if let Some(left) = self.remaining {
            want = want.min(left);
        }
        let want = want as usize;
        self.buf.resize(want, 0);
        let got = read_full(&mut self.reader, &mut self.buf)?;
        if let Some(left) = &mut self.remaining {
            *left -= got as u64;
            if got < want {
                // Truncated file: stop at what is there.
                *left = 0;
            }
        }
        let bytes = &self.buf[..got - got % bps];
        let n = bytes.len() / bps;
        out.reserve(n);
        match (self.spec.encoding, self.spec.bits_per_sample) {
            (Encoding::Pcm, 8) => out.extend(bytes.iter().map(|&b| (b as f32 - 128.0) / 128.0)),
            (Encoding::Pcm, 16) => out.extend(
                bytes
                    .chunks_exact(2)
                    .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0),
            ),
            (Encoding::Pcm, 24) => out.extend(
                bytes
                    .chunks_exact(3)
                    .map(|b| (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0),
            ),
            (Encoding::Pcm, 32) => out.extend(
                bytes
                    .chunks_exact(4)
                    .map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0),
            ),
            (Encoding::Float, 32) => out.extend(bytes.chunks_exact(4).map(|b| {
                let v = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                if v.is_finite() {
                    v
                } else {
                    0.0
                }
            })),
            (Encoding::Float, 64) => out.extend(bytes.chunks_exact(8).map(|b| {
                let v = f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]) as f32;
                if v.is_finite() {
                    v
                } else {
                    0.0
                }
            })),
            (Encoding::MuLaw, 8) => {
                out.extend(bytes.iter().map(|&b| mulaw_to_linear(b) as f32 / 32768.0))
            }
            (Encoding::ALaw, 8) => {
                out.extend(bytes.iter().map(|&b| alaw_to_linear(b) as f32 / 32768.0))
            }
            _ => unreachable!("format validated when the header was parsed"),
        }
        Ok(n)
    }

    /// Decode everything that is left.
    pub fn read_all(&mut self) -> io::Result<Vec<f32>> {
        let mut out = Vec::new();
        if let Some(n) = self.samples_remaining() {
            out.reserve(n.min(1 << 28) as usize);
        }
        while self.read_samples(&mut out, 1 << 16)? > 0 {}
        Ok(out)
    }
}

fn parse_fmt(fmt: &[u8]) -> Result<WavSpec, WavError> {
    let u16_at = |i: usize| u16::from_le_bytes([fmt[i], fmt[i + 1]]);
    let mut tag = u16_at(0);
    let channels = u16_at(2);
    let sample_rate = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
    let bits = u16_at(14);
    if tag == 0xfffe {
        // WAVE_FORMAT_EXTENSIBLE: the real tag opens the sub-format GUID.
        if fmt.len() < 40 {
            return Err(WavError::Invalid("truncated extensible fmt chunk"));
        }
        tag = u16_at(24);
    }
    let encoding = match tag {
        1 => Encoding::Pcm,
        3 => Encoding::Float,
        6 => Encoding::ALaw,
        7 => Encoding::MuLaw,
        other => {
            return Err(WavError::Unsupported(format!(
                "format tag {other:#06x} (only PCM, float, A-law and mu-law are supported)"
            )))
        }
    };
    let ok = match encoding {
        Encoding::Pcm => matches!(bits, 8 | 16 | 24 | 32),
        Encoding::Float => matches!(bits, 32 | 64),
        Encoding::ALaw | Encoding::MuLaw => bits == 8,
    };
    if !ok {
        return Err(WavError::Unsupported(format!(
            "{bits}-bit {encoding:?} samples"
        )));
    }
    if channels == 0 {
        return Err(WavError::Invalid("zero channels"));
    }
    if sample_rate == 0 {
        return Err(WavError::Invalid("zero sample rate"));
    }
    Ok(WavSpec {
        sample_rate,
        channels,
        bits_per_sample: bits,
        encoding,
    })
}

/// Streaming WAV encoder.
#[derive(Debug)]
pub struct WavWriter<W> {
    writer: W,
    spec: WavSpec,
    data_bytes: u64,
    buf: Vec<u8>,
}

const HEADER_LEN: u64 = 44;

fn write_header<W: Write>(
    writer: &mut W,
    spec: WavSpec,
    data_bytes: Option<u64>,
) -> io::Result<()> {
    let block = spec.channels as u32 * spec.bytes_per_sample() as u32;
    let (riff_size, data_size) = match data_bytes {
        Some(n) if n + HEADER_LEN - 8 <= u32::MAX as u64 => ((n + HEADER_LEN - 8) as u32, n as u32),
        // Unknown or too long for a 32-bit header: mark as "until the end".
        _ => (u32::MAX, u32::MAX),
    };
    let tag: u16 = match spec.encoding {
        Encoding::Float => 3,
        _ => 1,
    };
    let mut h = [0u8; HEADER_LEN as usize];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&riff_size.to_le_bytes());
    h[8..12].copy_from_slice(b"WAVE");
    h[12..16].copy_from_slice(b"fmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&tag.to_le_bytes());
    h[22..24].copy_from_slice(&spec.channels.to_le_bytes());
    h[24..28].copy_from_slice(&spec.sample_rate.to_le_bytes());
    h[28..32].copy_from_slice(&(spec.sample_rate.wrapping_mul(block)).to_le_bytes());
    h[32..34].copy_from_slice(&(block as u16).to_le_bytes());
    h[34..36].copy_from_slice(&spec.bits_per_sample.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data_size.to_le_bytes());
    writer.write_all(&h)
}

fn check_writable(spec: WavSpec) -> io::Result<()> {
    if spec.writable() != spec || spec.channels == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "WAV output must be 16/24/32-bit PCM or 32-bit float",
        ));
    }
    Ok(())
}

impl<W: Write> WavWriter<W> {
    /// Start a WAV stream of unknown length, for pipes and sockets. The
    /// header marks the length as open-ended, which common readers accept.
    pub fn new_streaming(mut writer: W, spec: WavSpec) -> io::Result<Self> {
        check_writable(spec)?;
        write_header(&mut writer, spec, None)?;
        Ok(Self {
            writer,
            spec,
            data_bytes: 0,
            buf: Vec::new(),
        })
    }

    /// Format being written.
    pub fn spec(&self) -> WavSpec {
        self.spec
    }

    /// Encode and write interleaved samples.
    pub fn write_samples(&mut self, samples: &[f32]) -> io::Result<()> {
        self.buf.clear();
        encode_samples(self.spec, samples, &mut self.buf);
        self.data_bytes += self.buf.len() as u64;
        self.writer.write_all(&self.buf)
    }

    /// Flush the underlying writer.
    pub fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

impl<W: Write + Seek> WavWriter<W> {
    /// Start a WAV file; call [`finalize`](Self::finalize) when done so the
    /// header records the length.
    pub fn new(writer: W, spec: WavSpec) -> io::Result<Self> {
        Self::new_streaming(writer, spec)
    }

    /// Write the final length into the header and return the writer.
    pub fn finalize(mut self) -> io::Result<W> {
        self.writer.seek(SeekFrom::Start(0))?;
        write_header(&mut self.writer, self.spec, Some(self.data_bytes))?;
        self.writer.seek(SeekFrom::End(0))?;
        self.writer.flush()?;
        Ok(self.writer)
    }
}

fn encode_samples(spec: WavSpec, samples: &[f32], out: &mut Vec<u8>) {
    out.reserve(samples.len() * spec.bytes_per_sample());
    match (spec.encoding, spec.bits_per_sample) {
        (Encoding::Pcm, 16) => crate::pcm::f32_to_s16le(samples, out),
        (Encoding::Pcm, 24) => {
            for &s in samples {
                let v = (s as f64 * 8_388_608.0)
                    .round()
                    .clamp(-8_388_608.0, 8_388_607.0) as i32;
                out.extend_from_slice(&v.to_le_bytes()[..3]);
            }
        }
        (Encoding::Pcm, 32) => {
            for &s in samples {
                let v = (s as f64 * 2_147_483_648.0)
                    .round()
                    .clamp(-2_147_483_648.0, 2_147_483_647.0) as i32;
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        (Encoding::Float, 32) => crate::pcm::f32_to_f32le(samples, out),
        _ => unreachable!("format validated when the writer was created"),
    }
}

/// Decode a complete WAV file held in memory.
pub fn decode(bytes: &[u8]) -> Result<(WavSpec, Vec<f32>), WavError> {
    let mut reader = WavReader::new(bytes)?;
    let samples = reader.read_all()?;
    Ok((reader.spec(), samples))
}

/// Encode samples as a complete WAV file in memory.
pub fn encode(spec: WavSpec, samples: &[f32]) -> io::Result<Vec<u8>> {
    let capacity = HEADER_LEN as usize + samples.len() * spec.bytes_per_sample();
    let mut writer = WavWriter::new(Cursor::new(Vec::with_capacity(capacity)), spec)?;
    writer.write_samples(samples)?;
    Ok(writer.finalize()?.into_inner())
}

/// Read a WAV file from disk.
pub fn read_file(path: impl AsRef<std::path::Path>) -> Result<(WavSpec, Vec<f32>), WavError> {
    let file = std::fs::File::open(path)?;
    let mut reader = WavReader::new(io::BufReader::with_capacity(1 << 16, file))?;
    let samples = reader.read_all()?;
    Ok((reader.spec(), samples))
}

/// Write a WAV file to disk.
pub fn write_file(
    path: impl AsRef<std::path::Path>,
    spec: WavSpec,
    samples: &[f32],
) -> io::Result<()> {
    let file = std::fs::File::create(path)?;
    let mut writer = WavWriter::new(io::BufWriter::with_capacity(1 << 16, file), spec)?;
    writer.write_samples(samples)?;
    writer.finalize()?.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(n: usize) -> Vec<f32> {
        (0..n).map(|i| (i as f32 * 0.37).sin() * 0.8).collect()
    }

    #[test]
    fn roundtrips_every_writable_format() {
        let samples = ramp(1000);
        for (spec, tol) in [
            (WavSpec::pcm16(16000, 2), 1.0 / 32768.0),
            (
                WavSpec {
                    bits_per_sample: 24,
                    ..WavSpec::pcm16(48000, 1)
                },
                1.0 / 8_388_608.0,
            ),
            (
                WavSpec {
                    bits_per_sample: 32,
                    ..WavSpec::pcm16(44100, 2)
                },
                1e-7,
            ),
            (WavSpec::float32(8000, 1), 0.0),
        ] {
            let bytes = encode(spec, &samples).unwrap();
            assert_eq!(bytes.len(), 44 + samples.len() * spec.bytes_per_sample());
            let (got_spec, got) = decode(&bytes).unwrap();
            assert_eq!(got_spec, spec);
            assert_eq!(got.len(), samples.len());
            for (a, b) in samples.iter().zip(got.iter()) {
                assert!((a - b).abs() <= tol, "{spec:?}: {a} vs {b}");
            }
        }
    }

    #[test]
    fn skips_unknown_chunks_and_reads_extensible_headers() {
        let samples = ramp(64);
        let plain = encode(WavSpec::pcm16(16000, 1), &samples).unwrap();
        let data = &plain[44..];

        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF\0\0\0\0WAVE");
        // An odd-sized chunk that must be skipped along with its pad byte.
        wav.extend_from_slice(b"LIST");
        wav.extend_from_slice(&5u32.to_le_bytes());
        wav.extend_from_slice(b"hello\0");
        // Extensible fmt chunk.
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&40u32.to_le_bytes());
        wav.extend_from_slice(&0xfffeu16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&16000u32.to_le_bytes());
        wav.extend_from_slice(&32000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(&22u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(&4u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&[0u8; 14]);
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
        wav.extend_from_slice(data);

        let (spec, got) = decode(&wav).unwrap();
        assert_eq!(spec, WavSpec::pcm16(16000, 1));
        assert_eq!(got.len(), samples.len());
    }

    #[test]
    fn reads_streams_of_unknown_length_and_truncated_files() {
        let samples = ramp(300);
        let mut bytes = Vec::new();
        {
            let mut writer = WavWriter::new_streaming(&mut bytes, WavSpec::pcm16(8000, 1)).unwrap();
            writer.write_samples(&samples).unwrap();
        }
        assert_eq!(&bytes[40..44], &[0xff; 4]);
        let (_, got) = decode(&bytes).unwrap();
        assert_eq!(got.len(), samples.len());

        // A header that promises more data than the file holds.
        let mut cut = encode(WavSpec::pcm16(8000, 1), &samples).unwrap();
        cut.truncate(44 + 101);
        let (_, got) = decode(&cut).unwrap();
        assert_eq!(got.len(), 50);
    }

    #[test]
    fn rejects_garbage() {
        assert!(matches!(decode(b"not a wav"), Err(WavError::Invalid(_))));
        assert!(matches!(
            decode(b"RIFF\0\0\0\0WAVEdata\0\0\0\0"),
            Err(WavError::Invalid(_))
        ));
        let mut mp3 = encode(WavSpec::pcm16(8000, 1), &[0.0; 4]).unwrap();
        mp3[20] = 0x55; // MPEG layer 3 format tag
        assert!(matches!(decode(&mp3), Err(WavError::Unsupported(_))));
    }

    #[test]
    fn g711_decoding_matches_reference_points() {
        assert_eq!(mulaw_to_linear(0xff), 0);
        assert_eq!(mulaw_to_linear(0x7f), 0);
        assert_eq!(mulaw_to_linear(0x80), 32124);
        assert_eq!(mulaw_to_linear(0x00), -32124);
        assert_eq!(alaw_to_linear(0xd5), 8);
        assert_eq!(alaw_to_linear(0x55), -8);
        assert_eq!(alaw_to_linear(0xaa), 32256);
        assert_eq!(alaw_to_linear(0x2a), -32256);
    }
}
