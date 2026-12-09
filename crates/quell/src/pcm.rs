//! Sample format conversion.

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
}
