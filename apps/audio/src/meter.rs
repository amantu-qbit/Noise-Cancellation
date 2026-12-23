//! The picture of the sound that the window draws: levels, and a spectrum before and after.

use crate::ring::{ring, Reader, Writer};
use crate::state::{self, BANDS};
use quell::fft::RealFft;
use std::f32::consts::PI;

/// Frames of 10 ms from one picture to the next.
const EVERY: usize = 3;
/// Frames of 10 ms that a spectrum looks at.
const WINDOW: usize = 4;
/// Range of the bands, in Hz.
const RANGE: [f32; 2] = [80.0, 12_000.0];
/// Levels of a band, in dB of full scale, that are drawn as 0 and as 1: from the hiss of a good
/// microphone to a loud voice.
const DRAWN: [f32; 2] = [-85.0, -20.0];
/// The lowest level that is told, in dB.
const FLOOR: f32 = -90.0;
/// Below this probability of speech, what is heard is noise.
const NOISE: f32 = 0.3;

/// Numbers of a picture: four levels and two spectra.
const NUMBERS: usize = 4 + 2 * BANDS;

/// Make a meter for sound at `rate` Hz that is cleaned with a delay of up to `latency` samples.
pub fn meter(rate: u32, latency: usize) -> (Meter, Pictures) {
    let frame = rate as usize / 100;
    let window = WINDOW * frame;
    let fft = RealFft::new(window).expect("a window of whole frames has a transform");
    let (writer, reader) = ring(4, NUMBERS);
    let meter = Meter {
        frame,
        window: (0..window)
            .map(|i| 0.5 - 0.5 * (2.0 * PI * (i as f32 + 0.5) / window as f32).cos())
            .collect(),
        bands: bands(rate as f32 / window as f32, fft.bins()),
        scratch: vec![0.0; fft.scratch_len()],
        spectrum: [vec![0.0; fft.bins()], vec![0.0; fft.bins()]],
        windowed: vec![0.0; window],
        fft,
        before: vec![0.0; window + latency],
        after: vec![0.0; window],
        frames: 0,
        speech: 0.0,
        noise: [0.0; 2],
        pictures: writer,
    };
    (meter, Pictures(reader))
}

/// The end of the meter on the thread that works on the sound. Never allocates.
pub struct Meter {
    frame: usize,
    window: Vec<f32>,
    /// For each band the first bin, and the weights of that bin and those after it.
    bands: Vec<(usize, Vec<f32>)>,
    fft: RealFft,
    scratch: Vec<f32>,
    spectrum: [Vec<f32>; 2],
    windowed: Vec<f32>,
    /// The latest sound. That from before the cleaning goes back further, so that the instant that
    /// is just coming out of the cleaning is still there.
    before: Vec<f32>,
    after: Vec<f32>,
    frames: usize,
    speech: f32,
    /// Power of the noise, before and after.
    noise: [f32; 2],
    pictures: Writer,
}

impl Meter {
    /// Take in a frame of 10 ms: what was recorded, and what the cleaning has given for it, which
    /// lies `latency` samples further back.
    pub fn take(&mut self, before: &[f32], after: &[f32], latency: usize, speech: f32) {
        for (history, frame) in [(&mut self.before, before), (&mut self.after, after)] {
            let kept = history.len() - self.frame;
            history.copy_within(self.frame.., 0);
            history[kept..].copy_from_slice(frame);
        }
        self.speech = if self.frames == 0 {
            speech
        } else {
            self.speech.max(speech)
        };
        self.frames += 1;
        let end = self.before.len() - latency;
        let powers = [power(&self.before[end - self.frame..end]), power(after)];
        if speech < NOISE {
            for (noise, power) in self.noise.iter_mut().zip(powers) {
                *noise += 0.05 * (power - *noise);
            }
        }
        if self.frames == EVERY {
            self.frames = 0;
            self.draw(end);
        }
    }

    /// Draw the picture of the window that ends at `end` in what was recorded.
    fn draw(&mut self, end: usize) {
        let span = EVERY * self.frame;
        let input = decibels(power(&self.before[end - span..end]));
        let output = decibels(power(&self.after[self.after.len() - span..]));
        let removed = match self.noise {
            [before, _] if before < 1e-9 => 0.0,
            [before, after] => (decibels(before) - decibels(after)).max(0.0),
        };
        let mut numbers = [0.0; NUMBERS];
        numbers[..4].copy_from_slice(&[input, output, removed, self.speech]);
        let (first, second) = numbers[4..].split_at_mut(BANDS);
        self.analyze(end, true, first);
        self.analyze(self.after.len(), false, second);
        self.pictures.write(numbers.into_iter());
    }

    fn analyze(&mut self, end: usize, before: bool, bands: &mut [f32]) {
        let sound = if before { &self.before } else { &self.after };
        let sound = &sound[end - self.window.len()..end];
        for ((windowed, sample), weight) in self.windowed.iter_mut().zip(sound).zip(&self.window) {
            *windowed = sample * weight;
        }
        let [re, im] = &mut self.spectrum;
        self.fft.forward(&self.windowed, re, im, &mut self.scratch);
        // A sine of full scale gives (n / 4)² in its bin, and as much again in the two beside it.
        let scale = 2.0 / 3.0 * (4.0 / self.window.len() as f32).powi(2);
        for (band, (first, weights)) in bands.iter_mut().zip(&self.bands) {
            let bins = re[*first..].iter().zip(&im[*first..]);
            let power: f32 = weights
                .iter()
                .zip(bins)
                .map(|(w, (r, i))| w * (r * r + i * i))
                .sum();
            let level = 10.0 * (scale * power).max(1e-12).log10();
            *band = ((level - DRAWN[0]) / (DRAWN[1] - DRAWN[0])).clamp(0.0, 1.0);
        }
    }
}

/// The end of the meter that is read elsewhere.
pub struct Pictures(Reader);

impl Pictures {
    /// The latest picture, if there is a new one.
    pub fn latest(&mut self) -> Option<state::Meter> {
        self.0.skip(self.0.len().checked_sub(1)?);
        let mut numbers = [0.0; NUMBERS];
        self.0.read(&mut numbers);
        // More digits than anybody can see would only make the messages longer.
        let numbers = numbers.map(|number| (1000.0 * number).round() / 1000.0);
        let [input, output, removed, speech, ref bands @ ..] = numbers;
        let (before, after) = bands.split_at(BANDS);
        let (before, after) = (before.to_vec(), after.to_vec());
        Some(state::Meter {
            input,
            output,
            removed,
            speech,
            before,
            after,
        })
    }
}

fn power(samples: &[f32]) -> f32 {
    samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32
}

fn decibels(power: f32) -> f32 {
    (10.0 * power.max(1e-12).log10()).clamp(FLOOR, 0.0)
}

/// Weights of the bins, `spacing` Hz apart, for bands that are spaced like hearing: evenly on the
/// scale of equivalent rectangular bandwidths.
fn bands(spacing: f32, bins: usize) -> Vec<(usize, Vec<f32>)> {
    let place = |hz: f32| (1.0 + 0.004_37 * hz).ln();
    let hz = |place: f32| (place.exp() - 1.0) / 0.004_37;
    let [low, high] = RANGE.map(place);
    let step = (high - low) / (BANDS - 1) as f32;
    let band = |band: usize| {
        let center = low + step * band as f32;
        let middle = hz(center) / spacing;
        // Bands overlap by half, and at the bottom they are at least as wide as a bin.
        let left = (middle - hz(center - step) / spacing).max(1.0);
        let right = (hz(center + step) / spacing - middle).max(1.0);
        let first = (middle - left).ceil() as usize;
        let last = ((middle + right).floor() as usize).min(bins - 1);
        let weight = |bin: usize| {
            let distance = bin as f32 - middle;
            1.0 - distance.abs() / if distance < 0.0 { left } else { right }
        };
        (first.min(bins), (first..=last).map(weight).collect())
    };
    (0..BANDS).map(band).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use quell::synth::{rms, speech_like, white_noise, Rng};

    /// The pictures of a sound and of what became of it.
    fn pictures(rate: u32, before: &[f32], after: &[f32], speech: f32) -> Vec<state::Meter> {
        let latency = rate as usize / 50;
        let (mut meter, mut pictures) = meter(rate, latency);
        let frame = rate as usize / 100;
        let mut seen = Vec::new();
        for (before, after) in before.chunks_exact(frame).zip(after.chunks_exact(frame)) {
            meter.take(before, after, latency, speech);
            seen.extend(pictures.latest());
        }
        seen
    }

    fn tone(rate: u32, hz: f32, level: f32, seconds: f32) -> Vec<f32> {
        let turn = hz / rate as f32;
        let samples = 0..(seconds * rate as f32) as usize;
        samples
            .map(|i| level * (2.0 * PI * (i as f32 * turn).fract()).sin())
            .collect()
    }

    fn delayed(samples: &[f32], by: usize) -> Vec<f32> {
        [&vec![0.0; by], &samples[..samples.len() - by]].concat()
    }

    #[test]
    fn a_tone_shows_up_in_its_band() {
        for rate in [16_000, 44_100, 48_000] {
            for (hz, band) in [(80.0, 0), (1000.0, 18), (3000.0, 31), (7000.0, 42)] {
                let sound = tone(rate, hz, 0.5, 0.3);
                let picture = pictures(rate, &sound, &sound, 0.0).pop().unwrap();
                let top = (0..BANDS).max_by(|&a, &b| picture.after[a].total_cmp(&picture.after[b]));
                let top = top.unwrap() as i32;
                assert!(
                    (top - band).abs() <= 1,
                    "{hz} Hz at {rate} Hz is drawn in band {top}"
                );
                assert!((picture.input + 9.0).abs() < 0.3, "{} dB", picture.input);
            }
        }
    }

    #[test]
    fn both_sides_show_the_same_instant() {
        let rate = 48_000;
        let voice = speech_like(&mut Rng::new(5), rate, 3 * rate as usize);
        let seen = pictures(rate, &voice, &delayed(&voice, 960), 1.0);
        assert_eq!(seen.len(), 100);
        for picture in &seen[3..] {
            assert_eq!(picture.before, picture.after);
            assert_eq!(picture.input, picture.output);
        }
    }

    #[test]
    fn what_was_removed_is_told_in_decibels() {
        let rate = 48_000;
        let noise = white_noise(&mut Rng::new(5), 2 * rate as usize, 0.01);
        let quieter: Vec<f32> = delayed(&noise, 960)
            .iter()
            .map(|sample| 0.1 * sample)
            .collect();
        let picture = pictures(rate, &noise, &quieter, 0.0).pop().unwrap();
        assert!(
            (picture.removed - 20.0).abs() < 0.1,
            "{} dB",
            picture.removed
        );
        assert!((picture.input + 40.0).abs() < 1.0, "{} dB", picture.input);
        let silence = vec![0.0; rate as usize];
        let picture = pictures(rate, &silence, &silence, 0.0).pop().unwrap();
        assert_eq!(
            (picture.input, picture.output, picture.removed),
            (-90.0, -90.0, 0.0)
        );
        assert!(picture.before.iter().all(|&band| band == 0.0));
    }

    #[test]
    fn voices_and_quiet_rooms_use_the_range() {
        let rate = 48_000;
        let count = 3 * rate as usize;
        let voice = speech_like(&mut Rng::new(5), rate, count);
        // The level of a voice in a call, by the book.
        let level = 0.05 / rms(&voice);
        let voice: Vec<f32> = voice.iter().map(|sample| level * sample).collect();
        let room = white_noise(&mut Rng::new(5), count, 1e-3);
        let highest = |sound: &[f32]| {
            let seen = pictures(rate, sound, sound, 0.0);
            seen.iter()
                .flat_map(|picture| &picture.after)
                .copied()
                .fold(0.0, f32::max)
        };
        let (voice, room) = (highest(&voice), highest(&room));
        println!("voice up to {voice}, room up to {room}");
        assert!((0.7..1.0).contains(&voice) && (0.05..0.4).contains(&room));
    }
}
