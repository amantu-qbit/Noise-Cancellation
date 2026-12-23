//! Sample format conversion.

use crate::Error;

/// How the samples of raw audio are laid out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SampleFormat {
    /// Signed 16-bit little-endian integers.
    #[default]
    S16le,
    /// 32-bit little-endian floats in the range -1 to 1.
    F32le,
    /// G.711 mu-law, the 8-bit code of telephone networks in North America
    /// and Japan.
    MuLaw,
    /// G.711 A-law, the one of telephone networks elsewhere.
    ALaw,
}

impl SampleFormat {
    /// Every format, the default one first.
    pub const ALL: [SampleFormat; 4] = [Self::S16le, Self::F32le, Self::MuLaw, Self::ALaw];

    /// The name used on command lines and in requests, which is also that of
    /// ffmpeg.
    pub fn name(self) -> &'static str {
        match self {
            Self::S16le => "s16le",
            Self::F32le => "f32le",
            Self::MuLaw => "mulaw",
            Self::ALaw => "alaw",
        }
    }

    /// Bytes per sample.
    pub fn bytes(self) -> usize {
        match self {
            Self::S16le => 2,
            Self::F32le => 4,
            Self::MuLaw | Self::ALaw => 1,
        }
    }

    /// Decode samples and append them to `out`. Bytes at the end that do not
    /// make up a whole sample are ignored.
    pub fn decode(self, bytes: &[u8], out: &mut Vec<f32>) {
        let scaled = |x: i16| x as f32 * (1.0 / 32768.0);
        match self {
            Self::S16le => _ = s16le_to_f32(bytes, out),
            Self::F32le => _ = f32le_to_f32(bytes, out),
            Self::MuLaw => out.extend(bytes.iter().map(|&b| scaled(mulaw_to_linear(b)))),
            Self::ALaw => out.extend(bytes.iter().map(|&b| scaled(alaw_to_linear(b)))),
        }
    }

    /// Encode samples and append the bytes to `out`.
    pub fn encode(self, samples: &[f32], out: &mut Vec<u8>) {
        match self {
            Self::S16le => f32_to_s16le(samples, out),
            Self::F32le => f32_to_f32le(samples, out),
            Self::MuLaw => out.extend(samples.iter().map(|&s| linear_to_mulaw(sample_to_i16(s)))),
            Self::ALaw => out.extend(samples.iter().map(|&s| linear_to_alaw(sample_to_i16(s)))),
        }
    }
}

impl std::fmt::Display for SampleFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(self.name())
    }
}

impl std::str::FromStr for SampleFormat {
    type Err = Error;

    /// Reads a [`name`](Self::name), or another common one of the format.
    fn from_str(name: &str) -> Result<Self, Error> {
        match name.to_ascii_lowercase().as_str() {
            "s16le" | "s16" | "pcm16" | "pcm_s16le" | "int16" => Ok(Self::S16le),
            "f32le" | "f32" | "float32" | "pcm_f32le" => Ok(Self::F32le),
            "mulaw" | "ulaw" | "pcmu" | "pcm_mulaw" => Ok(Self::MuLaw),
            "alaw" | "pcma" | "pcm_alaw" => Ok(Self::ALaw),
            _ => Err(Error::InvalidConfig(
                "sample format must be s16le, f32le, mulaw or alaw",
            )),
        }
    }
}

// Both G.711 codes hold a sign, one of eight segments, each twice as wide as
// the one below, and one of sixteen steps within the segment.

fn mulaw_to_linear(byte: u8) -> i16 {
    let u = !byte;
    let t = ((((u & 0x0f) as i32) << 3) + 0x84) << ((u >> 4) & 0x07);
    (if u & 0x80 != 0 { 0x84 - t } else { t - 0x84 }) as i16
}

fn linear_to_mulaw(sample: i16) -> u8 {
    // With 0x84 on top, every segment begins at a power of two.
    let size = (sample as i32).abs().min(32635) + 0x84;
    let segment = 24 - size.leading_zeros() as i32;
    let step = (size >> (segment + 3)) & 0x0f;
    let sign = if sample < 0 { 0x80 } else { 0 };
    !(sign | (segment << 4) | step) as u8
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

fn linear_to_alaw(sample: i16) -> u8 {
    let (sign, size) = if sample < 0 {
        (0, !sample as i32)
    } else {
        (0x80, sample as i32)
    };
    // The lowest two segments have steps of the same width.
    let segment = (24 - size.leading_zeros() as i32).max(0);
    let step = (size >> (segment.max(1) + 3)) & 0x0f;
    (sign | (segment << 4) | step) as u8 ^ 0x55
}

/// Convert 16-bit PCM to floats in `[-1, 1)`.
///
/// # Panics
/// If the slices differ in length.
#[inline(always)]
pub fn i16_to_f32(src: &[i16], dst: &mut [f32]) {
    assert_eq!(src.len(), dst.len());
    for (d, &s) in dst.iter_mut().zip(src) {
        *d = s as f32 * (1.0 / 32768.0);
    }
}

/// Convert floats to 16-bit PCM, rounding to nearest and saturating.
///
/// # Panics
/// If the slices differ in length.
#[inline(always)]
pub fn f32_to_i16(src: &[f32], dst: &mut [i16]) {
    assert_eq!(src.len(), dst.len());
    for (d, &s) in dst.iter_mut().zip(src) {
        *d = sample_to_i16(s);
    }
}

/// Convert one float sample to 16-bit PCM, rounding to nearest and saturating.
#[inline(always)]
pub fn sample_to_i16(s: f32) -> i16 {
    let v = s * 32768.0;
    // Round half away from zero; the cast saturates and maps NaN to zero.
    (v + 0.5f32.copysign(v)) as i16
}

/// Decode little-endian 16-bit PCM bytes into floats. A trailing odd byte is
/// ignored; the number of samples written is returned.
pub fn s16le_to_f32(bytes: &[u8], dst: &mut Vec<f32>) -> usize {
    let n = bytes.len() / 2;
    dst.reserve(n);
    for pair in bytes.chunks_exact(2) {
        dst.push(i16::from_le_bytes([pair[0], pair[1]]) as f32 * (1.0 / 32768.0));
    }
    n
}

/// Encode floats as little-endian 16-bit PCM bytes.
pub fn f32_to_s16le(src: &[f32], dst: &mut Vec<u8>) {
    dst.reserve(src.len() * 2);
    for &s in src {
        dst.extend_from_slice(&sample_to_i16(s).to_le_bytes());
    }
}

/// Decode little-endian 32-bit float bytes. Trailing bytes that do not make
/// up a whole sample are ignored; the number of samples written is returned.
pub fn f32le_to_f32(bytes: &[u8], dst: &mut Vec<f32>) -> usize {
    let n = bytes.len() / 4;
    dst.reserve(n);
    for quad in bytes.chunks_exact(4) {
        let v = f32::from_le_bytes([quad[0], quad[1], quad[2], quad[3]]);
        // Never let NaN or infinity into the filter state.
        dst.push(if v.is_finite() { v } else { 0.0 });
    }
    n
}

/// Encode floats as little-endian 32-bit float bytes.
pub fn f32_to_f32le(src: &[f32], dst: &mut Vec<u8>) {
    dst.reserve(src.len() * 4);
    for &s in src {
        dst.extend_from_slice(&s.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i16_roundtrip_is_exact() {
        let src: Vec<i16> = vec![0, 1, -1, 2, 123, -456, 32767, -32768, 16384, -16384];
        let mut f = vec![0.0f32; src.len()];
        let mut back = vec![0i16; src.len()];
        i16_to_f32(&src, &mut f);
        f32_to_i16(&f, &mut back);
        assert_eq!(src, back);
    }

    #[test]
    fn conversion_saturates_and_rounds() {
        assert_eq!(sample_to_i16(2.0), 32767);
        assert_eq!(sample_to_i16(-2.0), -32768);
        assert_eq!(sample_to_i16(1.0), 32767);
        assert_eq!(sample_to_i16(0.4 / 32768.0), 0);
        assert_eq!(sample_to_i16(0.6 / 32768.0), 1);
        assert_eq!(sample_to_i16(-0.6 / 32768.0), -1);
        assert_eq!(sample_to_i16(f32::NAN), 0);
    }

    #[test]
    fn byte_codecs_roundtrip() {
        let samples = vec![0.0f32, 0.5, -0.5, 0.25, -1.0];
        let mut bytes = Vec::new();
        f32_to_s16le(&samples, &mut bytes);
        let mut back = Vec::new();
        assert_eq!(s16le_to_f32(&bytes, &mut back), samples.len());
        assert_eq!(samples, back);

        let mut bytes = Vec::new();
        f32_to_f32le(&samples, &mut bytes);
        bytes.push(0xff); // stray byte is ignored
        let mut back = Vec::new();
        assert_eq!(f32le_to_f32(&bytes, &mut back), samples.len());
        assert_eq!(samples, back);

        let mut out = Vec::new();
        f32le_to_f32(&f32::NAN.to_le_bytes(), &mut out);
        assert_eq!(out, vec![0.0]);
    }

    #[test]
    fn telephone_codes_decode_to_the_values_of_the_standard() {
        assert_eq!(mulaw_to_linear(0xff), 0);
        assert_eq!(mulaw_to_linear(0x7f), 0);
        assert_eq!(mulaw_to_linear(0x80), 32124);
        assert_eq!(mulaw_to_linear(0x00), -32124);
        assert_eq!(alaw_to_linear(0xd5), 8);
        assert_eq!(alaw_to_linear(0x55), -8);
        assert_eq!(alaw_to_linear(0xaa), 32256);
        assert_eq!(alaw_to_linear(0x2a), -32256);
    }

    #[test]
    fn telephone_codes_survive_a_round_trip() {
        type Code = (fn(u8) -> i16, fn(i16) -> u8);
        let codes: [Code; 2] = [
            (mulaw_to_linear, linear_to_mulaw),
            (alaw_to_linear, linear_to_alaw),
        ];
        for (k, (decode, encode)) in codes.into_iter().enumerate() {
            for byte in 0..=255u8 {
                let again = encode(decode(byte));
                // Mu-law has two codes for zero.
                assert!(again == byte || (k == 0 && byte == 0x7f && again == 0xff));
            }
            // Larger samples never decode to smaller ones, and none ends up
            // further from where it was than half a step of its segment.
            let (half, largest) = [(4, 32124), (8, 32256)][k];
            let mut last = i16::MIN;
            for sample in i16::MIN..=i16::MAX {
                let heard = decode(encode(sample));
                assert!(heard >= last, "{sample} became {heard} after {last}");
                last = heard;
                let size = (sample as i32).abs().min(largest);
                let error = ((heard as i32).abs() - size).abs();
                assert!(error <= half + size / 30, "{sample} became {heard}");
                assert!(heard == 0 || (heard < 0) == (sample < 0));
            }
        }
    }

    #[test]
    fn formats_are_known_by_name() {
        for format in SampleFormat::ALL {
            assert_eq!(format.name().parse(), Ok(format));
            let mut bytes = Vec::new();
            format.encode(&[0.0, 0.25, -0.5], &mut bytes);
            assert_eq!(bytes.len(), 3 * format.bytes());
            let mut back = Vec::new();
            format.decode(&bytes, &mut back);
            for (a, b) in back.iter().zip([0.0, 0.25, -0.5]) {
                assert!((a - b).abs() < 0.02, "{format}: {a} instead of {b}");
            }
        }
        assert_eq!("PCMU".parse(), Ok(SampleFormat::MuLaw));
        assert!("mp3".parse::<SampleFormat>().is_err());
    }
}
