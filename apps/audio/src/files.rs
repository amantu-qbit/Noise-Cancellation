//! Files that are cleaned.

mod boxes;
mod chunks;
mod clean;
mod convert;
#[cfg(test)]
mod damage;
mod decode;
mod flac;
mod folder;
mod formats;
mod matroska;
mod ogg;
mod packets;
#[cfg(test)]
mod pages;
mod pair;
mod part;
mod peaks;
mod pieces;
mod sizes;
mod source;
mod tags;
mod trail;

pub use clean::{clean, Report, Settings, Trouble};
pub use decode::Decoder;
pub use folder::{base, remove, tidy, Folder};
pub use formats::Failure;
pub use pair::{Pair, Sides};
pub use peaks::Peaks;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::Tape;
    use crate::state::{Model, PEAKS};
    use quell::synth::{mix_at_snr, rms, speech_like, white_noise, Rng};
    use quell::wav::{self, Encoding, WavSpec};
    use std::path::{Path, PathBuf};

    /// A folder for the files of a test.
    pub fn place(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("quell-test-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    /// Files with sound of all kinds. Every one holds a second: a tone of 440 Hz on the left and
    /// one of 660 Hz, half as loud, on the right, from 0.25 s to 0.9 s. Those with a single channel
    /// have the mean of both. The one of a film has more tones in the middle and all around.
    pub fn sounds() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sounds")
    }

    /// The whole sound of a file, by channels, and the decoder that has read it.
    pub fn decode(path: &Path) -> (Decoder, Vec<Vec<f32>>) {
        let mut decoder = Decoder::open(path).unwrap_or_else(|error| panic!("{path:?}: {error:?}"));
        let mut samples = Vec::new();
        while decoder.read(&mut samples).unwrap() {}
        let channels = decoder.channels();
        let channel = |c| samples.iter().skip(c).step_by(channels).copied().collect();
        (decoder, (0..channels).map(channel).collect())
    }

    fn read(path: &Path) -> (u32, Vec<Vec<f32>>) {
        let (decoder, sides) = decode(path);
        (decoder.rate(), sides)
    }

    /// The level of a tone of `hz` in `samples`.
    pub fn tone(samples: &[f32], rate: u32, hz: f32) -> f32 {
        let turn = |i: usize| std::f32::consts::TAU * (i as f32 * hz / rate as f32).fract();
        let sum = |wave: fn(f32) -> f32| {
            samples
                .iter()
                .enumerate()
                .map(|(i, sample)| sample * wave(turn(i)))
                .sum::<f32>()
        };
        2.0 * sum(f32::sin).hypot(sum(f32::cos)) / samples.len() as f32
    }

    #[test]
    fn files_of_all_kinds_are_read() {
        let mut kinds = 0;
        for file in std::fs::read_dir(sounds()).unwrap() {
            let path = file.unwrap().path();
            let (rate, sides) = read(&path);
            let name = path.file_name().unwrap().to_str().unwrap();
            let channels = match name {
                "film.opus" => 6,
                _ if name.starts_with("voice") => 1,
                _ => 2,
            };
            assert_eq!(sides.len(), channels, "{name}");
            let seconds = |t: f32| (t * rate as f32) as usize;
            let middle = seconds(0.3)..seconds(0.85);
            let share = if channels == 1 { 0.5 } else { 1.0 };
            // In the order of WAV files: left, right, the middle, the deepest sounds, and behind.
            let tones = [440.0, 660.0, 880.0, 55.0, 1100.0, 1320.0];
            for (place, hz) in tones.into_iter().enumerate().take(channels.max(2)) {
                let side = &sides[place.min(channels - 1)][middle.clone()];
                let level = if place == 0 { 0.5 } else { 0.25 };
                let heard = tone(side, rate, hz) / share;
                assert!(
                    (heard / level - 1.0).abs() < 0.06,
                    "{name}: {heard} at {hz} Hz"
                );
            }
            let begin = sides[0]
                .iter()
                .position(|sample| sample.abs() > 0.1 * share)
                .unwrap();
            let begin = begin as f32 / rate as f32;
            // Here nobody says, or notices, what the encoder has put in front.
            let late = match name {
                "tones.aac" | "tones.m4a" | "pieces.m4a" => 0.0232,
                "tones.mp2" => 0.0109,
                _ => 0.0,
            };
            println!(
                "{name}: {rate} Hz, {} frames, begins at {begin:.4} s",
                sides[0].len()
            );
            assert!(
                (begin - late - 0.25).abs() < 0.004,
                "{name} begins at {begin} s"
            );
            assert!(
                (sides[0].len() as f32 / rate as f32 - 1.0).abs() < 0.06,
                "{name}"
            );
            if rate == 48_000 {
                // Files with Opus tell exactly what is part of the sound.
                assert_eq!(sides[0].len(), 48_000, "{name}");
            }
            kinds += 1;
        }
        assert_eq!(kinds, 20);
    }

    #[test]
    fn the_size_of_the_samples_is_kept() {
        let folder = sounds();
        for (name, fine) in [
            ("tones.aiff", true),
            ("fine.m4a", true),
            ("alac.m4a", false),
            ("tones.flac", false),
            ("tones.caf", false),
            ("tones.mka", false),
            ("tones.mp3", false),
        ] {
            assert_eq!(
                Decoder::open(&folder.join(name)).unwrap().fine(),
                fine,
                "{name}"
            );
        }
    }

    #[test]
    fn wav_files_of_all_kinds_are_read() {
        let folder = place("wav");
        let rate = 44_100;
        let sound = speech_like(&mut Rng::new(4), rate, rate as usize);
        for (encoding, bits) in [
            (Encoding::Pcm, 16),
            (Encoding::Pcm, 24),
            (Encoding::Pcm, 32),
            (Encoding::Float, 32),
        ] {
            let spec = WavSpec {
                sample_rate: rate,
                channels: 1,
                bits_per_sample: bits,
                encoding,
            };
            let path = folder.join(format!("{encoding:?}{bits}.wav"));
            wav::write_file(&path, spec, &sound).unwrap();
            let decoder = Decoder::open(&path).unwrap();
            assert_eq!(
                (decoder.fine(), decoder.length()),
                (bits > 16, Some(44_100))
            );
            let (_, sides) = read(&path);
            let worst = sound
                .iter()
                .zip(&sides[0])
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f32::max);
            assert!(
                sides[0].len() == sound.len() && worst < 2e-5,
                "{path:?} is off by {worst}"
            );
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn what_is_no_sound_is_refused() {
        let folder = place("odd");
        let text = folder.join("notes.mp3");
        std::fs::write(&text, "these are notes, not sound. ".repeat(1000)).unwrap();
        let empty = folder.join("empty.wav");
        std::fs::write(&empty, "").unwrap();
        let open = |path| Decoder::open(path).err().unwrap();
        assert!(matches!(open(&text), Failure::Unknown));
        assert!(matches!(open(&empty), Failure::Empty));
        assert!(matches!(open(&folder), Failure::Folder));
        let gone = Decoder::open(&folder.join("gone.wav"));
        assert!(matches!(gone, Err(Failure::Closed(_))));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_file_that_was_cut_off_is_good_up_to_there() {
        let folder = place("cut");
        let sounds = sounds();
        // Some files say how long they are, so that everybody can see that the end is missing.
        for (name, tenths, knows) in [
            ("tones.flac", 7, true),
            ("tones.mp3", 7, true),
            ("tones.aiff", 7, true),
            ("tones.mka", 7, true),
            ("opus.mp4", 5, true),
            ("voice.webm", 7, true),
            ("adpcm.wav", 7, true),
            ("tones.aac", 7, false),
            ("tones.mp2", 7, false),
            ("voice.ogg", 7, false),
        ] {
            let whole = std::fs::read(sounds.join(name)).unwrap();
            let path = folder.join(name);
            std::fs::write(&path, &whole[..whole.len() * tenths / 10]).unwrap();
            let (decoder, sides) = decode(&path);
            let seconds = sides[0].len() as f32 / decoder.rate() as f32;
            println!("{name}: {seconds} s, {:?}", decoder.harm());
            assert!((0.3..0.95).contains(&seconds), "{name}: {seconds} s");
            let harm = decoder.harm().unwrap_or_default();
            assert_eq!(harm.contains("shorter than it says"), knows, "{name}");
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn damaged_files_do_no_harm() {
        let folder = place("damaged");
        let sounds = sounds();
        let mut rng = Rng::new(3);
        let (mut files, mut opened) = (0, 0);
        for entry in std::fs::read_dir(&sounds).unwrap() {
            let sound = entry.unwrap().path();
            let path = folder.join(sound.file_name().unwrap());
            for _ in 0..50 {
                let mut bytes = std::fs::read(&sound).unwrap();
                // What a file says about itself is in its first few hundred bytes, mostly.
                for reach in [400, 400, bytes.len()] {
                    let place = (rng.uniform() * reach as f32) as usize;
                    bytes[place.min(reach - 1)] = (rng.uniform() * 256.0) as u8;
                }
                std::fs::write(&path, bytes).unwrap();
                files += 1;
                let Ok(mut decoder) = Decoder::open(&path) else {
                    continue;
                };
                opened += 1;
                let (mut samples, mut length) = (Vec::new(), 0);
                while decoder.read(&mut samples).unwrap_or(false) {
                    length += std::mem::take(&mut samples).len();
                }
                assert!(length < 10_000_000, "{path:?}");
                let map = decoder.map();
                if decoder.seek(1000, Some(&map)).is_ok() {
                    let _ = decoder.read(&mut samples);
                }
            }
        }
        println!("{opened} of {files} damaged files could still be opened");
        assert!(opened > files / 4 && opened < files);

        // This one claims that its packets hold four thousand million frames.
        let mut bytes = std::fs::read(sounds.join("tones.caf")).unwrap();
        assert_eq!(bytes[40..44], [0, 0, 0, 1]);
        bytes[40..44].fill(0xff);
        let path = folder.join("huge.caf");
        std::fs::write(&path, bytes).unwrap();
        assert!(matches!(Decoder::open(&path), Err(Failure::Unknown)));
        std::fs::remove_dir_all(folder).unwrap();
    }

    const SETTINGS: Settings = Settings {
        model: Model::Neural,
        limit_db: 60.0,
        voice: false,
    };

    #[test]
    fn a_clean_file_is_as_long_as_the_file_and_in_step_with_it() {
        let folder = place("clean");
        for (rate, channels, seconds) in [
            (48_000, 1, 8.0),
            (44_100, 2, 5.0),
            (22_050, 1, 8.0),
            (11_025, 2, 5.001),
            (96_000, 6, 2.0),
        ] {
            let count = (seconds * rate as f32) as usize;
            let voice = speech_like(&mut Rng::new(1), rate, count);
            let voice: Vec<f32> = voice.iter().map(|sample| 0.3 * sample).collect();
            let noise = white_noise(&mut Rng::new(2), count, 1.0);
            let noisy = mix_at_snr(&voice, &noise, 12.0);
            let from = folder.join("noisy.wav");
            let to = folder.join("clean.wav");
            let frames: Vec<f32> = noisy.iter().flat_map(|s| vec![*s; channels]).collect();
            wav::write_file(&from, WavSpec::float32(rate, channels as u16), &frames).unwrap();
            let mut last = 0.0;
            let report = clean(&from, &to, SETTINGS, &mut |progress| {
                let report = progress.report();
                assert!(report.progress >= last && report.before.len() >= report.after.len());
                last = report.progress;
                true
            });
            let report = report.unwrap();
            assert_eq!((report.before.len(), report.after.len()), (PEAKS, PEAKS));
            assert!((report.duration.unwrap() - count as f64 / rate as f64).abs() < 1e-9);
            let removed = report.removed_db.unwrap();
            assert!(
                removed > 15.0,
                "{rate} Hz: noise is only {removed} dB lower"
            );

            let (spec, samples) = wav::read_file(&to).unwrap();
            assert_eq!(
                (spec.sample_rate, spec.channels, spec.bits_per_sample),
                (rate, channels as u16, 24)
            );
            assert_eq!(samples.len(), count * channels, "{rate} Hz");
            let clean: Vec<f32> = samples.iter().step_by(channels).copied().collect();
            // Where the voice fits best tells whether the clean file is in step.
            let fit = |shift: i32| {
                let at = |i: usize| clean[(i as i32 + shift) as usize];
                (100..count - 100).map(|i| voice[i] * at(i)).sum::<f32>()
            };
            let best = (-20..=20)
                .max_by(|&a, &b| fit(a).total_cmp(&fit(b)))
                .unwrap();
            assert_eq!(best, 0, "{rate} Hz: the clean file is off by {best} frames");
            let left: Vec<f32> = voice.iter().zip(&clean).map(|(a, b)| a - b).collect();
            let gain = 20.0 * (rms(&voice) / rms(&left)).log10();
            println!(
                "{rate} Hz, {channels} channels: {removed} dB lower, {gain:.1} dB to the voice"
            );
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_voice_in_a_file_gets_better_and_stays_where_it_is() {
        // Somebody speaks softly on the left, with a pause now and then, and the noise is all around.
        let folder = place("voice");
        let (from, to) = (folder.join("soft.wav"), folder.join("clean.wav"));
        let count = 16 * 48_000;
        let mut voice = speech_like(&mut Rng::new(1), 48_000, count);
        let level = 0.02 / rms(&voice);
        voice.iter_mut().for_each(|sample| *sample *= level);
        for second in (3..16).step_by(4) {
            voice[second * 48_000..][..48_000].fill(0.0);
        }
        let noise = white_noise(&mut Rng::new(2), 2 * count, 0.001);
        let both: Vec<f32> = (0..2 * count)
            .map(|i| voice[i / 2] / (1 + i % 2 * 2) as f32 + noise[i])
            .collect();
        wav::write_file(&from, WavSpec::float32(48_000, 2), &both).unwrap();
        let [plain, better] = [false, true].map(|voice| {
            let settings = Settings { voice, ..SETTINGS };
            let report = clean(&from, &to, settings, &mut |_| true).unwrap();
            let sides = read(&to).1;
            assert!(sides.iter().all(|side| side.len() == count));
            let spoken = |side: &Vec<f32>| rms(&side[12 * 48_000..15 * 48_000]);
            let levels: Vec<f32> = sides.iter().map(spoken).collect();
            (report.removed_db.unwrap(), levels)
        });
        println!("{plain:?}, {better:?}");
        let lift = |side: usize| 20.0 * (better.1[side] / plain.1[side]).log10();
        assert!(lift(0) > 8.0 && (lift(0) - lift(1)).abs() < 1.0);
        assert!(
            (plain.0 - better.0).abs() < 6.0,
            "the noise is as much lower"
        );
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn cleaning_stops_when_nobody_wants_the_file_any_more() {
        let folder = place("stop");
        let from = folder.join("long.wav");
        let sound = white_noise(&mut Rng::new(2), 48_000 * 20, 0.1);
        wav::write_file(&from, WavSpec::pcm16(48_000, 1), &sound).unwrap();
        let mut told = 0;
        let result = clean(&from, &folder.join("clean.wav"), SETTINGS, &mut |_| {
            told += 1;
            told < 3
        });
        assert!(matches!(result, Err(Trouble::Stopped)));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_file_and_its_clean_version_play_in_step() {
        let sounds = sounds();
        let folder = place("pair");
        // How far into the file there is sound that can be damaged without all of it being lost.
        let names = [
            ("tones.mp3", 0.5),
            ("tones.m4a", 0.5),
            ("tones.ogg", 1.0),
            ("tones.flac", 0.5),
            ("alac.m4a", 0.5),
            ("tones.mka", 0.75),
            ("tones.webm", 0.5),
            ("tones.aac", 0.5),
            ("tones.mp2", 0.5),
            ("opus.mp4", 0.5),
            ("voice.ogg", 0.5),
        ];
        // How often the file is joined to itself, and how many bytes are damaged.
        let ways = [(1, 0), (5, 0), (1, 500)];
        for ((name, place), (times, damage)) in
            names.iter().flat_map(|name| ways.map(|w| (*name, w)))
        {
            let mut bytes = std::fs::read(sounds.join(name)).unwrap().repeat(times);
            let place = (place * bytes.len() as f64) as usize;
            bytes
                .iter_mut()
                .skip(place)
                .take(damage)
                .for_each(|byte| *byte = 0x55);
            let source = folder.join(name);
            std::fs::write(&source, bytes).unwrap();
            // The "clean version" is the file itself, so both have to be the same everywhere.
            let (decoder, sound) = decode(&source);
            let right = sound.len() - 1;
            let samples: Vec<f32> = (0..2 * sound[0].len())
                .map(|i| sound[(i % 2).min(right)][i / 2])
                .collect();
            let sides = Sides {
                before: source,
                after: folder.join("copy.wav"),
                map: decoder.map().into(),
            };
            let spec = WavSpec::float32(decoder.rate(), 2);
            wav::write_file(&sides.after, spec, &samples).unwrap();
            for seconds in [0.0, 0.41, 0.77] {
                // In the last of the files that were joined.
                let position = ((times - 1) as f64 + seconds) / times as f64;
                let mut pair = Pair::open(&sides, position).unwrap();
                assert_eq!(pair.length(), sound[0].len() as u64);
                let mut frames = Vec::new();
                while frames.len() < 6000 {
                    pair.read(&mut frames);
                }
                // Matroska knows the time only to a millisecond.
                let most = if name == "tones.mka" { 45 } else { 0 };
                let error = |shift: i32| {
                    let after = &frames[(100 + shift) as usize..];
                    let pairs = frames[100..5000].iter().zip(after);
                    let pairs = pairs.map(|(a, b)| (a[0] - b[2]).abs().max((a[1] - b[3]).abs()));
                    pairs.fold(0.0, f32::max)
                };
                let shift = (-most..=most)
                    .min_by(|&a, &b| error(a).total_cmp(&error(b)))
                    .unwrap();
                // One frame out of step would make 0.03. Some decoders make up a bit of noise.
                let worst = error(shift);
                let what = format!("{name}, {times} times, {damage} bytes damaged, at {seconds} s");
                assert!(worst < 5e-3, "{what}: off by {worst} at {shift}");
                let is_loud = frames[100..5000].iter().any(|frame| frame[0].abs() > 0.1);
                assert_eq!(is_loud, seconds > 0.0, "{what}");
            }
        }
        std::fs::remove_dir_all(folder).unwrap();
    }
}
