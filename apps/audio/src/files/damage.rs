//! Tests with files that are damaged, were cut off or never finished, or were joined.

use super::source::Source;
use super::tests::{decode, place, sounds, tone};
use super::{chunks, Decoder, Failure};
use quell::synth::{white_noise, Rng};
use quell::wav::{self, WavSpec};
use std::io::Read;
use std::path::{Path, PathBuf};

const SILENT: Option<&str> = Some("Some parts of this file were damaged and are silent.");
const GONE: Option<&str> = Some("Some parts of this file were damaged and are missing.");
const MISSING: Option<&str> =
    Some("Some parts of this file were damaged and are silent or missing.");
const SHORT: Option<&str> = Some("This file is shorter than it says. Its end may be missing.");

/// A copy of one of the sounds that `change` has been at.
fn changed(folder: &Path, name: &str, change: impl FnOnce(&mut Vec<u8>)) -> PathBuf {
    let mut bytes = std::fs::read(sounds().join(name)).unwrap();
    change(&mut bytes);
    let path = folder.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

/// Write noise over `count` bytes at `place`.
fn scratch(bytes: &mut [u8], place: usize, count: usize) {
    let mut rng = Rng::new(5);
    for byte in &mut bytes[place..place + count] {
        *byte = rng.next_u32() as u8;
    }
}

/// The largest difference between two sounds from the frame `from` on, and the frames by which the
/// second one has to be moved for that, which are `most` or fewer.
fn apart(one: &[f32], other: &[f32], from: usize, most: i32) -> (f32, i32) {
    let to = one.len().min(other.len()) - most as usize;
    let error = |shift: i32| {
        let pairs = one[from..to]
            .iter()
            .zip(&other[(from as i32 + shift) as usize..]);
        pairs.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max)
    };
    let shifts = (-most..=most).map(|shift| (error(shift), shift));
    shifts.min_by(|a, b| a.0.total_cmp(&b.0)).unwrap()
}

#[test]
fn behind_a_damage_everything_is_in_its_place() {
    let folder = place("scratched");
    for (name, part, told) in [
        ("tones.m4a", 0.5, SILENT),
        ("alac.m4a", 0.5, SILENT),
        ("opus.mp4", 0.5, SILENT),
        ("tones.flac", 0.5, SILENT),
        ("tones.webm", 0.5, SILENT),
        ("voice.webm", 0.5, SILENT),
        ("tones.mka", 0.75, SILENT),
        ("voice.ogg", 0.15, SILENT),
        ("adpcm.wav", 0.5, SILENT),
        // These do not say when a packet is due. How many are missing is a guess.
        ("tones.mp3", 0.5, MISSING),
        ("tones.mp2", 0.5, MISSING),
        ("tones.aac", 0.5, MISSING),
        // Here, nothing shows it.
        ("tones.aiff", 0.5, None),
    ] {
        let (_, before) = decode(&sounds().join(name));
        let path = changed(&folder, name, |bytes| {
            let (place, count) = ((bytes.len() as f32 * part) as usize, bytes.len() / 12);
            scratch(bytes, place, count);
        });
        let (decoder, after) = decode(&path);
        assert_eq!(decoder.harm(), told, "{name}");
        let more = after[0].len() as i32 - before[0].len() as i32;
        let end = before[0].len() * 85 / 100;
        let most = match name {
            // Matroska knows the time only to a millisecond.
            "tones.mka" => 45,
            _ if told == MISSING => 1152,
            _ => 0,
        };
        let (worst, shift) = apart(&before[0], &after[0], end, most);
        println!("{name}: {more} frames more, off by {worst} at {shift}");
        assert!(
            more.abs() < 1200 && worst < 5e-3,
            "{name}: off by {worst}, {more} frames more"
        );
    }
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_beginning_that_is_damaged_is_silent() {
    let folder = place("beginning");
    for (name, sign, told, most) in [
        // What is right in front of the first packet.
        ("tones.flac", &b"\xFF\xF8"[..], SILENT, 0),
        ("alac.m4a", b"mdat", SILENT, 0),
        // The decoder learns from the first packet what the others have to be like.
        ("tones.m4a", b"mdat", SILENT, 0),
        ("tones.webm", b"\x1F\x43\xB6\x75", SILENT, 96),
        ("tones.mka", b"\x1F\x43\xB6\x75", SILENT, 160),
        // Here, how much there was is a guess.
        ("tones.mp3", b"LAME", MISSING, 3 * 1152),
        ("tones.mp2", b"\xFF\xFD", MISSING, 1152),
    ] {
        let (_, before) = decode(&sounds().join(name));
        let path = changed(&folder, name, |bytes| {
            let sign = bytes.windows(sign.len()).position(|there| there == sign);
            let place = sign.unwrap() + 4;
            scratch(bytes, place, 1500);
        });
        let (decoder, after) = decode(&path);
        assert_eq!(decoder.harm(), told, "{name}");
        let from = before[0].len() * 70 / 100;
        let (worst, shift) = apart(&before[0], &after[0], from, most);
        let more = after[0].len() as i32 - before[0].len() as i32;
        println!("{name}: {more} frames more, off by {worst} at {shift}");
        assert!(worst < 5e-3, "{name}: off by {worst} at {shift}");
        assert_eq!(after[0][0], 0.0, "{name}");
    }
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn an_end_that_is_damaged_is_told() {
    let folder = place("end");
    for (name, count, told) in [
        ("tones.flac", 9000, SHORT),
        ("tones.mka", 1000, SHORT),
        ("tones.mp3", 4000, SHORT),
        ("voice.ogg", 300, GONE),
        // Half a packet is nothing to speak of.
        ("tones.mp2", 5000, GONE),
        ("tones.mp2", 200, None),
        ("tones.aac", 3000, MISSING),
    ] {
        let path = changed(&folder, name, |bytes| {
            let place = bytes.len() - count;
            bytes[place..].fill(0x55);
        });
        let (decoder, sides) = decode(&path);
        println!("{name}: {} frames, {:?}", sides[0].len(), decoder.harm());
        assert_eq!(decoder.harm(), told, "{name}, {count} bytes");
    }
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_piece_keeps_its_time_when_another_one_is_lost() {
    let folder = place("pieces");
    let name = "pieces.m4a";
    let (_, before) = decode(&sounds().join(name));
    let check = |path: &Path, told, what: usize| {
        let (decoder, after) = decode(path);
        assert_eq!(decoder.harm(), told, "{what}");
        assert_eq!(before[0].len(), after[0].len(), "{what}");
        // The third piece ends with the 27th packet.
        let from = if told.is_some() { 28 * 1024 } else { 0 };
        let (worst, _) = apart(&before[0], &after[0], from, 0);
        assert!(worst < 5e-3, "{what}: off by {worst}");
    };
    // There are five pieces of nine packets, each with a table in front of its sound.
    let (table, sound) = (2720, 2864);
    for (place, count, told) in [
        (table, 40, SILENT),
        (table - 100, 300, SILENT),
        // A single bit in the size of the table, or in the names of what is in it.
        (table + 2, 0, SILENT),
        (table + 28, 0, SILENT),
        (table + 92, 0, SILENT),
        // In what the table says about itself.
        (table + 43, 0, SILENT),
        // In the size of the sound, or in its name. The table knows better.
        (sound + 2, 0, None),
        (sound + 4, 0, None),
    ] {
        let path = changed(&folder, name, |bytes| match count {
            0 => bytes[place] ^= 1,
            _ => scratch(bytes, place, count),
        });
        check(&path, told, place);
    }
    // Some of the sound of the second piece is missing in the file.
    let path = changed(&folder, name, |bytes| drop(bytes.drain(2000..2300)));
    check(&path, SILENT, 2000);
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_piece_is_heard_although_it_says_something_wrong() {
    let folder = place("wrong");
    let sound = |place: usize, bits| {
        let path = changed(&folder, "pieces.m4a", |bytes| {
            // The last piece, which tells how long each of its packets is, comes once more behind
            // the end, right after itself.
            let mut piece = bytes[5787..6615].to_vec();
            assert_eq!(piece[84..88], 36864u32.to_be_bytes());
            piece[84..88].copy_from_slice(&46080u32.to_be_bytes());
            bytes.extend(piece);
            bytes[place] ^= bits;
        });
        let (decoder, sides) = decode(&path);
        assert_eq!(decoder.harm(), None, "{place}");
        sides
    };
    let before = sound(0, 0);
    assert_eq!(before[0].len(), 54 * 1024);
    for (place, bits) in [
        // The name of the first table, which becomes another one that there is, and that of the
        // third one, and the number of its track.
        (683, 0x10),
        (2724, 1),
        (2767, 1),
        // How long its packets are, all of them, and when it begins, too late or too early.
        (2777, 1),
        (2805, 1),
        (2806, 0x40),
        // The time of the second one, which is too early, and its packets seem to have no length.
        (932, 0x20),
        (904, 4),
        // How long a single packet of the fifth one is.
        (5912, 1),
        // From where the first one counts its places, and how far away the sound is.
        (730, 1),
        (782, 1),
        // The size of all packets in the first one, and of a single one in the second.
        (738, 1),
        (967, 1),
        (968, 8),
    ] {
        assert!(before == sound(place, bits), "{place}");
    }
    std::fs::remove_dir_all(folder).unwrap();
}

/// Let the packets of `tones.m4a` lie in five chunks instead of a single one.
fn split(bytes: &mut Vec<u8>) {
    let number = |bytes: &[u8], place: usize| {
        let bytes = bytes[place..place + 4].try_into().unwrap();
        u32::from_be_bytes(bytes)
    };
    // Nine of the 45 packets are in each.
    assert_eq!(
        [7508, 7532, 7728].map(|place| number(bytes, place)),
        [45, 45, 1]
    );
    bytes[7511] = 9;
    bytes[7731] = 5;
    let mut starts = Vec::new();
    let mut start = number(bytes, 7732);
    for packet in 0..36 {
        start += number(bytes, 7536 + 4 * packet);
        if packet % 9 == 8 {
            starts.extend(start.to_be_bytes());
        }
    }
    bytes.splice(7736..7736, starts);
    // Everything that this is in gets longer.
    for place in [6945, 7061, 7197, 7282, 7342, 7716] {
        let size = number(bytes, place) + 16;
        bytes[place..place + 4].copy_from_slice(&size.to_be_bytes());
    }
}

#[test]
fn a_single_number_of_a_table_does_no_harm() {
    let folder = place("table");
    let name = "tones.m4a";
    let (_, before) = decode(&sounds().join(name));
    // The size of the packet with this number, and the place of the third chunk.
    let size = |packet: usize| 7536 + 4 * packet;
    let chunk = 7732 + 4 * 2;
    for (is_split, place, bits) in [
        (true, 0, 0),
        // The packet is too long, but not the longest one, or too long for the file.
        (false, size(20) + 2, 1),
        (false, size(20), 8),
        (true, size(20) + 2, 1),
        (true, size(20), 8),
        // The only chunk begins too late, or behind the end.
        (false, 7734, 1),
        (false, 7732, 1),
        // One of several chunks begins behind the next one, too late, or too early.
        (true, chunk + 2, 0x10),
        (true, chunk + 2, 4),
        (true, chunk + 2, 8),
    ] {
        let mut whole = Vec::new();
        let path = changed(&folder, name, |bytes| {
            if is_split {
                split(bytes);
            }
            whole.clone_from(bytes);
            bytes[place] ^= bits;
        });
        let (decoder, after) = decode(&path);
        assert_eq!(decoder.harm(), None, "{is_split}, {place}, {bits}");
        assert!(before == after, "{is_split}, {place}, {bits}");
        // Whoever goes to a packet directly needs the right number as well.
        let view = chunks::view(&path, 0).unwrap();
        let mut seen = Vec::new();
        let mut source = Source::open(&path, view, Default::default()).unwrap();
        source.read_to_end(&mut seen).unwrap();
        assert!(whole == seen, "{is_split}, {place}, {bits}");
    }
    // The sizes of five packets are lost.
    for (is_split, is_blank) in [(false, false), (false, true), (true, false), (true, true)] {
        let path = changed(&folder, name, |bytes| {
            if is_split {
                split(bytes);
            }
            match is_blank {
                true => bytes[size(19)..size(24)].fill(0),
                false => scratch(bytes, size(19), 20),
            }
        });
        let (decoder, after) = decode(&path);
        assert_eq!(decoder.harm(), SILENT, "{is_split}, {is_blank}");
        assert_eq!(before[0].len(), after[0].len(), "{is_split}, {is_blank}");
        assert!(before[0][..19 * 1024] == after[0][..19 * 1024]);
        // The decoder makes up some noise of its own.
        let (worst, _) = apart(&before[0], &after[0], 25 * 1024, 0);
        assert!(worst < 5e-3, "{is_split}, {is_blank}: off by {worst}");
    }
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_single_bit_does_not_hide_a_cluster() {
    let folder = place("bits");
    // The only one there is, and the second of three that do not say how long they are, like those
    // of a browser that is still recording.
    for (name, clusters, hurt, time) in [
        ("voice.webm", vec![], 438, 6),
        ("tones.webm", vec![5132, 1738, 391], 1744, 12),
    ] {
        let (_, before) = decode(&sounds().join(name));
        // In its name, its size, the name of its time, and the size of that.
        let bits = (0..time + 2).map(|place| (place, 0x10));
        // The time gets another name that there is, it has no bytes, or it is much too late.
        let more = [(time, 0x40), (time + 1, 0x02), (time + 2, 0x02)];
        let more = more.iter().take(if clusters.is_empty() { 1 } else { 3 });
        for (place, bit) in bits.chain(more.copied()) {
            let path = changed(&folder, name, |bytes| {
                for cluster in &clusters {
                    let unknown = [1, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
                    bytes.splice(cluster + 4..cluster + 6, unknown);
                }
                assert_eq!(bytes[hurt..][..4], [0x1F, 0x43, 0xB6, 0x75]);
                assert_eq!(bytes[hurt + time], 0xE7);
                bytes[hurt + place] ^= bit;
            });
            let (decoder, after) = decode(&path);
            assert_eq!(decoder.harm(), None, "{name}, {place}, {bit}");
            assert!(before == after, "{name}, {place}, {bit}");
        }
    }
    std::fs::remove_dir_all(folder).unwrap();
}

/// Move the blocks in the only cluster of `voice.webm` to later times, each by as many milliseconds
/// as `late` tells. Returns where their packets begin.
fn delay(bytes: &mut [u8], late: impl Fn(usize) -> u16) -> Vec<usize> {
    let (mut place, mut packets) = (447, Vec::new());
    loop {
        // The last one is in a group with something else.
        place += if bytes[place] == 0xA0 { 2 } else { 0 };
        let (width, size) = match [bytes[place], bytes[place + 1]] {
            [0xA1 | 0xA3, size @ 0x80..=0xFF] => (1, size as usize & 0x7F),
            [0xA1 | 0xA3, size] => (2, (size as usize & 0x3F) << 8 | bytes[place + 2] as usize),
            _ => return packets,
        };
        // In front of the packet, there are the number of the track, the time, and a few signs.
        let packet = place + 1 + width + 4;
        let time = &mut bytes[packet - 3..packet - 1];
        let there = u16::from_be_bytes([time[0], time[1]]) + late(packets.len());
        time.copy_from_slice(&there.to_be_bytes());
        packets.push(packet);
        place += 1 + width + size;
    }
}

#[test]
fn what_follows_a_packet_that_is_wrong_is_heard() {
    let folder = place("wrong-packet");
    for (name, place, bits, told) in [
        // This block says that it holds several packets.
        ("tones.webm", 1754, 2, SILENT),
        // This packet says that it has 2048 bytes more, so that it takes ten others with it. How
        // many they are is a guess.
        ("tones.aac", 3483, 1, MISSING),
    ] {
        let path = changed(&folder, name, |bytes| *bytes = bytes.repeat(2));
        let (_, before) = decode(&path);
        let path = changed(&folder, name, |bytes| {
            *bytes = bytes.repeat(2);
            bytes[place] ^= bits;
        });
        let (decoder, after) = decode(&path);
        assert_eq!(decoder.harm(), told, "{name}");
        if told == SILENT {
            assert!(before[0][60_000..] == after[0][60_000..], "{name}");
        } else {
            assert!(after[0].len() > before[0].len() * 85 / 100, "{name}");
        }
    }
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_short_loss_is_told_as_well() {
    let folder = place("short");
    let names = ["voice.webm", "tones.webm", "voice.webm", "voice.mp3"];
    for (way, name) in names.into_iter().enumerate() {
        let path = changed(&folder, name, |bytes| match way {
            // The reader takes a block for something else, or passes over the rest of a cluster.
            0 => bytes[1646] ^= 4,
            1 => bytes[4788] |= 0x3F,
            // From the middle of a block to the same place in the next one, which is as long.
            2 => drop(bytes.drain(580..611)),
            // Nearly the same. Three bytes are left over.
            _ => drop(bytes.drain(2060..2153)),
        });
        let (decoder, sides) = decode(&path);
        let seconds = sides[0].len() as f64 / decoder.rate() as f64;
        println!("{name}: {seconds} s");
        assert!((0.93..0.99).contains(&seconds), "{way}");
        assert_eq!(decoder.harm(), GONE, "{way}");
    }
    std::fs::remove_dir_all(folder).unwrap();
}

/// If a computer is too slow for a moment, a browser loses a bit of the sound that it records. What
/// it writes about the time stays right.
#[test]
fn small_gaps_add_up() {
    let folder = place("gaps");
    let path = changed(&folder, "voice.webm", |bytes| {
        delay(bytes, |block| 10 * block as u16);
        *bytes = bytes.repeat(4);
    });
    let (mut decoder, sides) = decode(&path);
    assert_eq!(decoder.harm(), None);
    let is_loud = |sample: &f32| sample.abs() > 0.05;
    let begin = sides[0].iter().position(is_loud).unwrap() as f32 / 48_000.0;
    let first = &sides[0][..sides[0].len() / 4];
    let end = first.iter().rposition(is_loud).unwrap() as f32 / 48_000.0;
    // Before every packet of 20 ms, there are 10 ms more.
    for (there, right) in [(begin, 0.25), (end, 0.9)] {
        let early = right * 1.5 - there;
        assert!((0.0..0.12).contains(&early), "{right} s: {early} s early");
    }
    // Whoever enters the file somewhere else hears the same.
    let map = decoder.map();
    for from in (0..sides[0].len() - 9600).step_by(25_000) {
        decoder.seek(from as u64, Some(&map)).unwrap();
        let mut sound = Vec::new();
        while sound.len() < 9600 {
            decoder.read(&mut sound).unwrap();
        }
        let pairs = sound.iter().zip(&sides[0][from..]);
        let worst = pairs.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(worst < 0.01, "from {from}: off by {worst}");
    }
    std::fs::remove_dir_all(folder).unwrap();
}

/// A browser does not say how long a packet is, and its clock is not steady. Neither must be taken
/// for the other.
#[test]
fn a_packet_that_has_another_length_is_silent() {
    let folder = place("other");
    let name = "voice.webm";
    let (_, before) = decode(&sounds().join(name));
    for (is_damaged, told) in [(false, None), (true, SILENT)] {
        let path = changed(&folder, name, |bytes| {
            let packets = delay(bytes, |block| [0, 1, 4, 1][block % 4]);
            if is_damaged {
                // It says that it holds 10 ms. The file says 17, since the clock is late.
                bytes[packets[26]] = 12 << 3;
            }
        });
        let (decoder, after) = decode(&path);
        assert_eq!(decoder.harm(), told);
        println!("{} frames instead of {}", after[0].len(), before[0].len());
        let (worst, shift) = apart(&before[0], &after[0], 35_000, 192);
        assert!(worst < 5e-3, "off by {worst} at {shift}");
    }
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_cluster_keeps_its_time_when_its_beginning_is_lost() {
    let folder = place("cluster");
    let name = "tones.webm";
    let (_, before) = decode(&sounds().join(name));
    // The second one begins here, and tells its time right behind that.
    let cluster = 1738;
    for (place, count, is_gone) in [
        // Something else is there instead, or nothing.
        (cluster, 24, false),
        (cluster, 12, true),
        (cluster - 2, 12, true),
        (cluster - 200, 1500, true),
    ] {
        let path = changed(&folder, name, |bytes| {
            assert_eq!(bytes[cluster..][..4], [0x1F, 0x43, 0xB6, 0x75]);
            match is_gone {
                true => drop(bytes.drain(place..place + count)),
                false => scratch(bytes, place, count),
            }
        });
        let (decoder, after) = decode(&path);
        let what = format!("{count} bytes at {place}");
        assert_eq!(decoder.harm(), SILENT, "{what}");
        assert_eq!(before[0].len(), after[0].len(), "{what}");
        let (worst, _) = apart(&before[0], &after[0], 40_000, 0);
        assert!(worst < 5e-3, "{what}: off by {worst}");
    }
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn joined_files_are_read_to_their_end() {
    let folder = place("joined");
    let names = std::fs::read_dir(sounds()).unwrap();
    let names = names.map(|file| file.unwrap().file_name().into_string().unwrap());
    let mut pairs: Vec<_> = names.map(|name| (name.clone(), name)).collect();
    // The sound may go on with another rate, other channels, and even in another format.
    for (first, second) in [
        ("tones.mp3", "voice.mp3"),
        ("voice.mp3", "tones.mp3"),
        ("tones.ogg", "voice.ogg"),
        ("voice.ogg", "tones.ogg"),
    ] {
        pairs.push((first.into(), second.into()));
    }
    for (first, second) in pairs {
        let (alone, before) = decode(&sounds().join(&first));
        let path = changed(&folder, &first, |bytes| {
            bytes.extend(std::fs::read(sounds().join(&second)).unwrap());
        });
        let (decoder, sides) = decode(&path);
        let name = format!("{first} and {second}");
        assert_eq!(
            (decoder.harm(), decoder.rate()),
            (None, alone.rate()),
            "{name}"
        );
        let rate = decoder.rate();
        let begin = before[0].len();
        let seconds = |seconds: f32| begin + (seconds * rate as f32) as usize;
        let long = sides[0].len() as f32 / rate as f32;
        assert!((1.95..2.1).contains(&long), "{name}: {long} s");
        // The mean of both sides goes to a single one.
        let is_mono = first.starts_with("voice") || second.starts_with("voice");
        let share = if is_mono { 0.5 } else { 1.0 };
        let right = sides.get(1).unwrap_or(&sides[0]);
        for (side, hz, level) in [(&sides[0], 440.0, 0.5), (right, 660.0, 0.25)] {
            let heard = tone(&side[seconds(0.35)..seconds(0.85)], rate, hz) / share;
            assert!(
                (heard / level - 1.0).abs() < 0.06,
                "{name}: {heard} at {hz} Hz"
            );
        }
    }
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn flac_files_are_joined_in_many_ways() {
    let folder = place("flac");
    let name = "tones.flac";
    let path = folder.join(name);
    let (_, sides) = decode(&sounds().join(name));
    let whole = std::fs::read(sounds().join(name)).unwrap();
    let begin = whole.windows(2).position(|there| there == [0xFF, 0xF8]);
    let (head, packets) = whole.split_at(begin.unwrap());
    // Without the length, and without the check sum of the sound.
    let mut open = head.to_vec();
    open[21] &= 0xF0;
    open[22..42].fill(0);
    let mut tag = b"TAG".to_vec();
    tag.resize(128, 0);
    let noise = [0x55; 3000];
    for (parts, times, told) in [
        (vec![&whole[..], packets, packets], 3, None),
        (vec![&open, packets, packets, packets], 3, None),
        (vec![&whole, &whole, packets], 3, None),
        (vec![&whole, &tag, &whole, &tag], 2, None),
        (vec![&open, packets, &tag], 1, None),
        (vec![&whole, &packets[4000..], &whole], 3, MISSING),
        // The reader needs what is behind a packet to see that it is whole.
        (vec![&whole, &noise], 1, GONE),
    ] {
        std::fs::write(&path, parts.concat()).unwrap();
        let (decoder, joined) = decode(&path);
        let what: Vec<_> = parts.iter().map(|part| part.len()).collect();
        let what = format!("{what:?} bytes");
        println!("{what}: {}, {:?}", joined[0].len(), decoder.harm());
        assert_eq!(decoder.harm(), told, "{what}");
        for (side, whole) in joined.iter().zip(&sides) {
            let whole = whole.repeat(times);
            let same = side.iter().zip(&whole).filter(|(a, b)| a == b).count();
            let few = if told.is_some() { 8000 } else { 0 };
            assert!(side.len() + few >= whole.len(), "{what}: {}", side.len());
            assert!(same + few >= whole.len(), "{what}: {same} right");
        }
    }
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn files_that_nobody_has_finished_are_read() {
    let folder = place("unfinished");
    let path = folder.join("sound.wav");
    let sound = white_noise(&mut Rng::new(2), 20_000, 0.1);
    wav::write_file(&path, WavSpec::pcm16(16_000, 1), &sound).unwrap();
    let whole = std::fs::read(&path).unwrap();
    assert_eq!(whole[36..40], *b"data");
    // What programs write before they know better.
    for [all, data] in [
        [0; 2],
        [36, 0],
        [u32::MAX; 2],
        [0x7FFF_FFFF; 2],
        [0x8000_0024, 0x8000_0000],
    ] {
        let mut bytes = whole.clone();
        bytes[4..8].copy_from_slice(&all.to_le_bytes());
        bytes[40..44].copy_from_slice(&data.to_le_bytes());
        std::fs::write(&path, bytes).unwrap();
        let (decoder, sides) = decode(&path);
        assert_eq!(
            (sides[0].len(), decoder.harm()),
            (20_000, None),
            "{all:x} {data:x}"
        );
    }
    // The highest number says that nobody knows how long this one is.
    let path = changed(&folder, "pieces.m4a", |bytes| {
        for place in [64, 280] {
            assert_eq!(bytes[place..place + 4], [0; 4]);
            bytes[place..place + 4].fill(0xFF);
        }
    });
    let (decoder, sides) = decode(&path);
    let (_, before) = decode(&sounds().join("pieces.m4a"));
    assert_eq!(decoder.harm(), None);
    assert!(before == sides);
    let path = folder.join("sound.wav");
    // An end that is really missing is worth a word, a few bytes are not.
    for (missing, told) in [(10_000, SHORT), (30, None)] {
        std::fs::write(&path, &whole[..whole.len() - missing]).unwrap();
        let (decoder, sides) = decode(&path);
        assert_eq!(
            (sides[0].len(), decoder.harm()),
            (20_000 - missing / 2, told)
        );
    }
    // So is sound behind the end that the file tells.
    let mut bytes = whole.clone();
    bytes[40..44].copy_from_slice(&20_000u32.to_le_bytes());
    std::fs::write(&path, bytes).unwrap();
    let (decoder, sides) = decode(&path);
    assert_eq!((sides[0].len(), decoder.harm()), (10_000, GONE));
    // Something else behind a whole file is no sound, unless it is another file that has lost the
    // name with which it begins.
    let other = [&[0; 4], &whole[4..]].concat();
    for (more, told) in [(vec![0x91; 30_000], None), (other, GONE)] {
        std::fs::write(&path, [&whole[..], &more].concat()).unwrap();
        let (decoder, sides) = decode(&path);
        assert_eq!((sides[0].len(), decoder.harm()), (20_000, told));
    }
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn what_no_recording_has_is_refused() {
    let folder = place("claims");
    let path = folder.join("sound.wav");
    let sound = white_noise(&mut Rng::new(2), 6400, 0.1);
    // What a converter needs grows with the ratio of the rates, for every channel.
    for (rate, channels, right) in [
        (1, 1, false),
        (100, 1, false),
        (1999, 1, false),
        (2000, 1, true),
        (2000, 8, true),
        (768_000, 1, true),
        (768_000, 26, false),
        (768_001, 1, false),
        (u32::MAX, 1, false),
        (48_000, 65, false),
    ] {
        wav::write_file(
            &path,
            WavSpec::pcm16(48_000, channels),
            &sound[..64 * channels as usize],
        )
        .unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[24..28].copy_from_slice(&u32::to_le_bytes(rate));
        std::fs::write(&path, bytes).unwrap();
        let result = Decoder::open(&path).map(|decoder| decoder.rate());
        match (right, result) {
            (true, Ok(there)) => assert_eq!(there, rate),
            (false, Err(Failure::Rate | Failure::Channels | Failure::Unknown)) => {}
            (_, result) => panic!("{rate} Hz, {channels} channels: {result:?}"),
        }
    }
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_kind_that_cannot_be_read_has_a_name() {
    let folder = place("foreign");
    let path = folder.join("sound");
    for (begin, name) in [
        (&b"#!AMR\n\x3C\x91\x17"[..], "AMR"),
        (b"\x30\x26\xB2\x75\x8E\x66\xCF\x11\xA6\xD9", "Windows Media"),
        (b"RF64\xFF\xFF\xFF\xFFWAVEds64", "RF64"),
        (b"wvpk\x18\x02\0\0\x10\x04", "WavPack"),
        (
            b"RIFF\x24\x08\0\0WAVEfmt \x14\0\0\0\x31\0\x01\0",
            "WAV files with GSM",
        ),
    ] {
        let mut bytes = begin.to_vec();
        bytes.resize(4000, 7);
        std::fs::write(&path, bytes).unwrap();
        let message = Decoder::open(&path).err().unwrap().message();
        assert_eq!(
            message,
            format!("Quell cannot read {name}. Convert the file to WAV first.")
        );
    }
    // A file of a kind that is known, with sound of one that is not.
    let path = changed(&folder, "tones.mka", |bytes| {
        let codec = bytes
            .windows(8)
            .position(|name| name == b"A_VORBIS")
            .unwrap();
        bytes[codec..codec + 8].copy_from_slice(b"A_EAC3\0\0");
    });
    let message = Decoder::open(&path).err().unwrap().message();
    assert_eq!(
        message,
        "Quell cannot read E-AC-3. Convert the file to WAV first."
    );
    std::fs::remove_dir_all(folder).unwrap();
}
