//! Tests with Ogg files that were put together page by page.

use super::packets::{Event, Packets};
use super::tests::{decode, place, sounds};
use quell::synth::Rng;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use symphonia::core::checksum::Crc32;
use symphonia::core::io::Monitor;

const SILENT: Option<&str> = Some("Some parts of this file were damaged and are silent.");
const MISSING: Option<&str> = Some("Some parts of this file were damaged and are missing.");

#[derive(Clone)]
struct Page {
    /// 2 on the first page of a recording, 4 on the last one.
    flags: u8,
    /// The frame at which its sound ends.
    end: i64,
    serial: u32,
    number: u32,
    packets: Vec<Vec<u8>>,
}

impl Page {
    fn write(&self) -> Vec<u8> {
        let mut sizes = Vec::new();
        for packet in &self.packets {
            sizes.extend(vec![255; packet.len() / 255]);
            sizes.push((packet.len() % 255) as u8);
        }
        let mut bytes = b"OggS\0".to_vec();
        bytes.push(self.flags);
        bytes.extend(self.end.to_le_bytes());
        for number in [self.serial, self.number, 0] {
            bytes.extend(number.to_le_bytes());
        }
        bytes.push(sizes.len() as u8);
        bytes.extend(sizes);
        bytes.extend(self.packets.concat());
        let mut sum = Crc32::new(0);
        sum.process_buf_bytes(&bytes);
        bytes[22..26].copy_from_slice(&sum.crc().to_le_bytes());
        bytes
    }
}

/// One of the sounds with five packets on every page, behind the two pages that tell about it.
fn pages(name: &str, serial: u32) -> Vec<Page> {
    let path = sounds().join(name);
    let bytes = std::fs::read(&path).unwrap();
    let (mut packets, mut packet, mut place) = (Vec::new(), Vec::new(), 0);
    while place < bytes.len() {
        let sizes = &bytes[place + 27..][..bytes[place + 26] as usize];
        place += 27 + sizes.len();
        for &size in sizes {
            packet.extend(&bytes[place..place + size as usize]);
            place += size as usize;
            if size < 255 {
                packets.push(std::mem::take(&mut packet));
            }
        }
    }
    // The frames at which they end, but for those in front that tell about the sound.
    let mut reader = Packets::open(&path).unwrap();
    let mut ends = Vec::new();
    loop {
        match reader.next().unwrap().0 {
            Event::Packet(packet) => {
                let frames = packet.trim_start.get() + packet.dur.get();
                ends.push(packet.pts.get() + frames as i64);
            }
            Event::Part(_) => {}
            Event::End => break,
        }
    }
    let sound = packets.split_off(packets.len() - ends.len());
    let told = [(vec![packets.remove(0)], 0), (packets, 0)];
    let ends = ends.chunks(5).map(|ends| ends[ends.len() - 1]);
    let sound = sound.chunks(5).map(|packets| packets.to_vec()).zip(ends);
    let pages = told.into_iter().chain(sound).zip(0..);
    let mut pages: Vec<_> = pages
        .map(|((packets, end), number)| Page {
            flags: if number == 0 { 2 } else { 0 },
            end,
            serial,
            number,
            packets,
        })
        .collect();
    pages.last_mut().unwrap().flags = 4;
    pages
}

/// What comes out of a file with these pages if some of them are damaged, on the left, and what is
/// said about it.
fn heard(name: &str, pages: &[Page], damaged: &[usize]) -> (Vec<f32>, Option<&'static str>) {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let folder = place(&format!("pages-{}", COUNT.fetch_add(1, Relaxed)));
    let mut rng = Rng::new(7);
    let mut bytes = Vec::new();
    for (i, page) in pages.iter().enumerate() {
        let mut page = page.write();
        if damaged.contains(&i) {
            page.fill_with(|| rng.next_u32() as u8);
        }
        bytes.extend(page);
    }
    let path = folder.join(name);
    std::fs::write(&path, bytes).unwrap();
    let (decoder, mut sides) = decode(&path);
    std::fs::remove_dir_all(folder).unwrap();
    (sides.swap_remove(0), decoder.harm())
}

/// The tenths of a second at which two sounds differ.
fn other(one: &[f32], two: &[f32]) -> Vec<usize> {
    assert_eq!(one.len(), two.len());
    let tenths = one.chunks(4800).zip(two.chunks(4800)).enumerate();
    let other = tenths.filter(|(_, (one, two))| {
        let pairs = one.iter().zip(two.iter());
        pairs.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max) > 0.01
    });
    other.map(|(i, _)| i).collect()
}

#[test]
fn pages_that_are_damaged_are_silent_or_told_to_be_missing() {
    let name = "tones.opus";
    let pages = pages(name, 1);
    assert_eq!(pages.len(), 13);
    let (whole, told) = heard(name, &pages, &[]);
    assert_eq!((whole.len(), told), (48_000, None));
    assert_eq!(whole, decode(&sounds().join(name)).1[0]);

    // Without the tags, nothing is missing.
    let (sound, told) = heard(name, &pages, &[1]);
    assert_eq!((other(&whole, &sound), told), (vec![], None));
    // The sound begins behind 0.25 s, and the decoder needs a moment behind a damage.
    for (damaged, right) in [
        (&[2, 3, 4, 5][..], 0..2),
        (&[1, 2, 3, 4, 5], 0..2),
        (&[7], 0..4),
        (&[5, 9], 0..2),
    ] {
        let (sound, told) = heard(name, &pages, damaged);
        assert_eq!(told, SILENT, "{damaged:?}");
        let other = other(&whole, &sound);
        let last = damaged[damaged.len() - 1] - 2;
        assert!(
            other.iter().all(|i| !right.contains(i) && *i <= last + 2),
            "{damaged:?}: {other:?}"
        );
        let begin = 4800 * last;
        assert!(sound[begin..begin + 4000]
            .iter()
            .all(|&sample| sample == 0.0));
    }
    // Nobody knows how much there was at the end.
    let (sound, told) = heard(name, &pages, &[11, 12]);
    assert_eq!((sound.len(), told), (9 * 4800 - 312, MISSING));
    assert!(other(&whole[..sound.len()], &sound).is_empty());
}

#[test]
fn the_beginning_is_read_although_its_pages_are_damaged_a_bit() {
    for (name, sign) in [
        ("tones.ogg", &b"\x03vorbis"[..]),
        ("tones.opus", b"OpusTags"),
    ] {
        let folder = place(&format!("bits-{name}"));
        let bytes: Vec<_> = pages(name, 1).iter().flat_map(Page::write).collect();
        let (_, whole) = decode(&sounds().join(name));
        // The check sum of the first page, and the name of the program that has written the file.
        let tags = bytes.windows(sign.len()).position(|there| there == sign);
        for place in [23, tags.unwrap() + sign.len() + 4] {
            let mut bytes = bytes.clone();
            bytes[place] ^= 4;
            let path = folder.join(name);
            std::fs::write(&path, bytes).unwrap();
            let (decoder, sides) = decode(&path);
            assert_eq!(decoder.harm(), None, "{name}, {place}");
            assert_eq!(sides, whole, "{name}, {place}");
        }
        std::fs::remove_dir_all(folder).unwrap();
    }
}

#[test]
fn time_that_was_left_out_is_no_damage() {
    let name = "tones.opus";
    let (whole, _) = heard(name, &pages(name, 1), &[]);
    for (is_numbered, told) in [(true, None), (false, SILENT)] {
        let mut pages = pages(name, 1);
        pages.drain(6..8);
        if is_numbered {
            for (page, number) in pages.iter_mut().zip(0..) {
                page.number = number;
            }
        }
        let (sound, harm) = heard(name, &pages, &[]);
        assert_eq!(harm, told);
        let other = other(&whole, &sound);
        assert!(other.iter().all(|i| (3..7).contains(i)), "{other:?}");
    }
    // A page may also end before its last packet does. Nothing of the others is lost for that.
    let name = "tones.ogg";
    let (whole, _) = heard(name, &pages(name, 1), &[]);
    let mut pages = pages(name, 1);
    let place = pages[5].end as usize;
    for page in &mut pages[5..] {
        page.end -= 300;
    }
    let (sound, told) = heard(name, &pages, &[]);
    assert_eq!((sound.len(), told), (whole.len() - 300, None));
    let after = whole[place..].iter().zip(&sound[place - 300..]);
    let worst = after.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    assert!(worst < 1e-3, "off by {worst}");
}

#[test]
fn a_recording_is_lost_only_if_its_first_page_is() {
    let name = "tones.opus";
    let (whole, _) = heard(name, &pages(name, 1), &[]);
    let chain: Vec<_> = (1..4).flat_map(|serial| pages(name, serial)).collect();
    let page = |recording: usize, number: usize| 13 * recording + number;
    for (damaged, count, told) in [
        (vec![], 3, None),
        // The tags, and the first page with sound, on which there is none yet.
        (vec![page(1, 1)], 3, None),
        (vec![page(1, 1), page(1, 2)], 3, SILENT),
        (vec![page(1, 0)], 2, MISSING),
        (vec![page(2, 0)], 2, MISSING),
    ] {
        let (sound, harm) = heard(name, &chain, &damaged);
        assert_eq!(harm, told, "{damaged:?}");
        let other = other(&whole.repeat(count), &sound);
        assert!(
            other.iter().all(|i| [10, 11].contains(i)),
            "{damaged:?}: {other:?}"
        );
    }
}
