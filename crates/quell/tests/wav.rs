//! WAV files that are unusual, cut short or simply wrong.

use std::io::Cursor;

use quell::wav::{decode, WavError, WavSpec, WavWriter};

/// A WAV file with the given `fmt ` fields, data size field and bytes after it.
fn file(
    tag: u16,
    channels: u16,
    bits: u16,
    block: u16,
    riff: u32,
    data: u32,
    rest: &[u8],
) -> Vec<u8> {
    let mut f = Vec::new();
    f.extend_from_slice(b"RIFF");
    f.extend_from_slice(&riff.to_le_bytes());
    f.extend_from_slice(b"WAVEfmt ");
    f.extend_from_slice(&16u32.to_le_bytes());
    f.extend_from_slice(&tag.to_le_bytes());
    f.extend_from_slice(&channels.to_le_bytes());
    f.extend_from_slice(&16000u32.to_le_bytes());
    f.extend_from_slice(&(16000 * block as u32).to_le_bytes());
    f.extend_from_slice(&block.to_le_bytes());
    f.extend_from_slice(&bits.to_le_bytes());
    f.extend_from_slice(b"data");
    f.extend_from_slice(&data.to_le_bytes());
    f.extend_from_slice(rest);
    f
}

#[test]
fn an_odd_data_chunk_is_padded_and_the_sizes_say_so() {
    let spec = WavSpec {
        bits_per_sample: 24,
        ..WavSpec::pcm16(16000, 1)
    };
    // By seeking back, as for a file.
    let mut writer = WavWriter::new(Cursor::new(Vec::new()), spec).unwrap();
    writer.write_samples(&[0.25, -0.5, 0.125]).unwrap();
    let bytes = writer.finalize().unwrap().into_inner();
    assert_eq!(bytes.len(), 44 + 9 + 1);
    assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 36 + 10);
    assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 9);

    // With the length known up front, as for a network reply.
    let mut writer = WavWriter::with_length(Vec::new(), spec, 3).unwrap();
    writer.write_samples(&[0.25, -0.5, 0.125]).unwrap();
    writer.pad().unwrap();
    writer.pad().unwrap();
    assert_eq!(writer.get_mut().as_slice(), bytes.as_slice());

    let (read, samples) = decode(&bytes).unwrap();
    assert_eq!(read, spec);
    assert_eq!(samples, [0.25, -0.5, 0.125]);
}

#[test]
fn an_empty_recording_stays_empty_whatever_follows_it() {
    let mut rest = Vec::new();
    rest.extend_from_slice(b"LIST");
    rest.extend_from_slice(&8u32.to_le_bytes());
    rest.extend_from_slice(b"INFOabcd");
    let known = file(1, 1, 16, 2, 36 + 16, 0, &rest);
    assert!(
        decode(&known).unwrap().1.is_empty(),
        "a chunk was read as audio"
    );

    // A writer that did not know the length leaves both sizes open.
    for open in [0u32, u32::MAX] {
        let streamed = file(1, 1, 16, 2, open, open, &[0, 0x40, 0, 0xc0]);
        assert_eq!(decode(&streamed).unwrap().1, [0.5, -0.5]);
    }
}

#[test]
fn padded_sample_blocks_are_refused_rather_than_read_as_noise() {
    // 24-bit samples kept in four bytes each.
    let padded = file(1, 1, 24, 4, 36 + 8, 8, &[0; 8]);
    assert!(matches!(decode(&padded), Err(WavError::Unsupported(_))));
    // Some writers leave the field empty; the rest of the header is enough.
    let lazy = file(1, 2, 16, 0, 36 + 4, 4, &[0; 4]);
    assert_eq!(decode(&lazy).unwrap().1.len(), 2);
}

#[test]
fn a_header_that_promises_a_gigabyte_costs_nothing() {
    let liar = file(1, 1, 16, 2, u32::MAX - 8, 0x7fff_fff0, &[0, 0x40]);
    assert_eq!(decode(&liar).unwrap().1, [0.5]);
}
