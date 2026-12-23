//! Conversion between sample rates, by a ratio that may change a little at any time.
//!
//! Every output sample is the input weighted with a sinc function around the place where the
//! sample lies, cut to a finite length by a Kaiser window. The weights are tabulated for
//! [`PHASES`] places between two input samples and interpolated in between, so any place will do:
//! the ratio need not be a fraction, and may follow a clock that drifts.

use std::f64::consts::PI;

/// Length of the filter for sound that somebody waits for: it delays by 0.7 ms at 48 kHz, passes
/// 0.45 of the lower rate and stops from 0.55 on. What comes back from in between lands up there
/// again, above 21 kHz for the usual rates.
pub const LIVE: usize = 64;

/// Length of the filter for files, which can wait: it passes 0.487 of the lower rate.
pub const THOROUGH: usize = 256;

/// Places between two samples for which there is a row of weights.
const PHASES: usize = 512;

/// Shape of the window; this one puts the side lobes 100 dB down.
const BETA: f64 = 10.0;

/// Samples taken in at a time.
const BLOCK: usize = 256;

/// The table of weights, for looking at sound in between its samples.
pub struct Weights {
    /// `length` per row, for one place after the other.
    rows: Box<[f32]>,
    length: usize,
}

impl Weights {
    /// For sound at `from` Hz that is to be converted to `to` Hz. The filter covers `length`
    /// samples of the lower rate, a multiple of eight.
    pub fn new(from: u32, to: u32, length: usize) -> Self {
        // Going down, the filter has to cut at the new limit and grows accordingly.
        let cutoff = (to as f64 / from as f64).min(1.0);
        let length = (length as f64 / cutoff).ceil() as usize;
        let length = length.next_multiple_of(8);
        Self {
            rows: rows(length, cutoff),
            length,
        }
    }

    /// Samples that are needed on either side of a place.
    pub fn reach(&self) -> usize {
        self.length / 2
    }

    /// The sound at `place`, counted in samples of `input`, or nothing if not all that is needed
    /// for it is there.
    #[inline]
    pub fn at(&self, input: &[f32], place: f64) -> Option<f32> {
        let whole = place as usize;
        let input = input.get((whole + 1).checked_sub(self.reach())?..=whole + self.reach())?;
        let phase = (place - whole as f64) * PHASES as f64;
        let row = phase as usize;
        let between = (phase - row as f64) as f32;
        let (low, high) = self.rows[row * self.length..][..2 * self.length].split_at(self.length);
        // Eight sums side by side, which the compiler puts into vector registers.
        let mut sums = [0.0f32; 8];
        let [input, low, high] = [input, low, high].map(|part| part.as_chunks::<8>().0);
        for ((input, low), high) in input.iter().zip(low).zip(high) {
            for i in 0..8 {
                sums[i] += input[i] * (low[i] + between * (high[i] - low[i]));
            }
        }
        Some(sums.iter().sum())
    }
}

pub struct Resampler {
    weights: Weights,
    /// Input samples per output sample, by the nominal rates.
    step: f64,
    speed: f64,
    /// The input that is still needed.
    input: Vec<f32>,
    /// Where the next output sample lies in `input`.
    place: f64,
}

impl Resampler {
    /// Convert from `from` to `to`, both in Hz. The filter covers `length` samples of the lower
    /// rate, a multiple of eight.
    pub fn new(from: u32, to: u32, length: usize) -> Self {
        let step = from as f64 / to as f64;
        let weights = Weights::new(from, to, length);
        let mut input = Vec::with_capacity(4 * weights.reach() + BLOCK + step as usize + 1);
        input.resize(weights.reach() - 1, 0.0);
        Self {
            weights,
            step,
            speed: 1.0,
            place: input.len() as f64,
            input,
        }
    }

    /// Go through the input `speed` times as fast as the nominal rates say. Meant for values so
    /// close to one that nobody hears the pitch change.
    pub fn set_speed(&mut self, speed: f64) {
        self.speed = speed;
    }

    /// Input samples from the place of the next output sample to the end of the input: the time
    /// by which the filter holds the sound back.
    pub fn behind(&self) -> f64 {
        self.input.len() as f64 - self.place
    }

    /// Convert `samples` and hand what comes out to `out`. Never allocates.
    pub fn convert(&mut self, samples: &[f32], mut out: impl FnMut(f32)) {
        for block in samples.chunks(BLOCK) {
            self.input.extend_from_slice(block);
            while let Some(sample) = self.weights.at(&self.input, self.place) {
                out(sample);
                self.place += self.step * self.speed;
            }
            // The filter reaches back half its length.
            let spent = self.place as usize + 1 - self.weights.reach();
            self.input.drain(..spent);
            self.place -= spent as f64;
        }
    }

    /// The end of the input: hand out what the filter still holds back.
    pub fn finish(&mut self, out: impl FnMut(f32)) {
        self.convert(&vec![0.0; self.weights.reach()], out);
    }
}

/// The table of weights: `PHASES + 1` rows, so that the last place has a next one.
fn rows(length: usize, cutoff: f64) -> Box<[f32]> {
    let half = length as f64 / 2.0;
    let mut rows = Vec::with_capacity((PHASES + 1) * length);
    for phase in 0..=PHASES {
        let place = half - 1.0 + phase as f64 / PHASES as f64;
        let row = (0..length).map(|i| {
            let x = i as f64 - place;
            let window = bessel(BETA * (1.0 - (x / half).powi(2)).max(0.0).sqrt());
            window
                * if x == 0.0 {
                    1.0
                } else {
                    (PI * cutoff * x).sin() / (PI * cutoff * x)
                }
        });
        let row: Vec<f64> = row.collect();
        // A constant stays exactly what it is, wherever the samples lie.
        let sum: f64 = row.iter().sum();
        rows.extend(row.iter().map(|weight| (weight / sum) as f32));
    }
    rows.into()
}

/// The modified Bessel function of the first kind and order zero.
fn bessel(x: f64) -> f64 {
    let mut term = 1.0;
    let mut sum = 1.0;
    let mut k = 1.0;
    while term > 1e-12 * sum {
        term *= (x / 2.0 / k).powi(2);
        sum += term;
        k += 1.0;
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, hz: f64, count: usize) -> Vec<f32> {
        (0..count)
            .map(|i| (0.5 * (2.0 * PI * hz * i as f64 / rate as f64).sin()) as f32)
            .collect()
    }

    fn convert(resampler: &mut Resampler, input: &[f32]) -> Vec<f32> {
        let mut out = Vec::new();
        resampler.convert(input, |sample| out.push(sample));
        out
    }

    /// How much of `samples` is a sine of `hz`: its amplitude, and the rest relative to it in dB.
    fn purity(samples: &[f32], rate: f64, hz: f64) -> (f64, f64) {
        // Least squares with a sine, a cosine and a constant, by orthogonalizing them.
        let turn = 2.0 * PI * hz / rate;
        let mut basis: Vec<Vec<f64>> = vec![
            (0..samples.len())
                .map(|i| (turn * i as f64).sin())
                .collect(),
            (0..samples.len())
                .map(|i| (turn * i as f64).cos())
                .collect(),
            vec![1.0; samples.len()],
        ];
        let dot = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
        let mut rest: Vec<f64> = samples.iter().map(|&s| s as f64).collect();
        let mut power = 0.0;
        for i in 0..basis.len() {
            let (done, open) = basis.split_at_mut(i);
            for earlier in done {
                let share = dot(&open[0], earlier) / dot(earlier, earlier);
                open[0]
                    .iter_mut()
                    .zip(earlier)
                    .for_each(|(a, b)| *a -= share * *b);
            }
            let share = dot(&rest, &open[0]) / dot(&open[0], &open[0]);
            rest.iter_mut()
                .zip(&open[0])
                .for_each(|(a, b)| *a -= share * b);
            if i < 2 {
                power += share * share;
            }
        }
        let noise = dot(&rest, &rest) / samples.len() as f64;
        (power.sqrt(), 10.0 * (noise / (power / 2.0)).log10())
    }

    const RATES: [(u32, u32); 9] = [
        (48_000, 48_000),
        (44_100, 48_000),
        (48_000, 44_100),
        (16_000, 48_000),
        (48_000, 16_000),
        (96_000, 48_000),
        (48_000, 96_000),
        (8_000, 44_100),
        (192_000, 44_100),
    ];

    #[test]
    fn tones_keep_their_level_and_stay_pure() {
        for (from, to) in RATES {
            for share in [0.01, 0.1, 0.3, 0.44] {
                let hz = share * from.min(to) as f64;
                let mut resampler = Resampler::new(from, to, LIVE);
                let out = convert(&mut resampler, &sine(from, hz, from as usize / 4));
                let (level, rest) = purity(&out[to as usize / 20..], to as f64, hz);
                let gain = 20.0 * (level / 0.5).log10();
                assert!(
                    gain.abs() < 0.02,
                    "{from} to {to}, {hz} Hz: gain of {gain:.3} dB"
                );
                assert!(
                    rest < -90.0,
                    "{from} to {to}, {hz} Hz: the rest is at {rest:.1} dB"
                );
            }
        }
    }

    #[test]
    fn what_the_new_rate_cannot_carry_is_gone() {
        for (from, to) in RATES.into_iter().filter(|(from, to)| from > to) {
            for share in [0.56, 0.7, 0.95] {
                let hz = share * to as f64;
                if hz >= 0.5 * from as f64 {
                    continue;
                }
                let mut resampler = Resampler::new(from, to, LIVE);
                let out = convert(&mut resampler, &sine(from, hz, from as usize / 4));
                let peak = out[to as usize / 20..]
                    .iter()
                    .fold(0.0f32, |peak, s| peak.max(s.abs()));
                let down = 20.0 * (peak / 0.5).log10();
                assert!(
                    down < -90.0,
                    "{from} to {to}: {hz} Hz comes through at {down:.1} dB"
                );
            }
        }
    }

    #[test]
    fn a_changed_speed_changes_the_pitch_and_nothing_else() {
        for speed in [0.998, 1.0003, 1.002] {
            let mut resampler = Resampler::new(48_000, 48_000, LIVE);
            resampler.set_speed(speed);
            let out = convert(&mut resampler, &sine(48_000, 1000.0, 48_000));
            let expected = 48_000.0 / speed;
            assert!(
                (out.len() as f64 - expected).abs() < 40.0,
                "{} samples",
                out.len()
            );
            let (level, rest) = purity(&out[2400..], 48_000.0, 1000.0 * speed);
            assert!((level - 0.5).abs() < 1e-3, "{level}");
            assert!(rest < -90.0, "the rest is at {rest:.1} dB");
        }
    }

    #[test]
    fn blocks_of_any_size_give_the_same() {
        let input = sine(44_100, 777.0, 9000);
        let whole = convert(&mut Resampler::new(44_100, 48_000, LIVE), &input);
        let mut resampler = Resampler::new(44_100, 48_000, LIVE);
        let (mut parts, mut rest) = (Vec::new(), input.as_slice());
        let mut size = 1;
        while !rest.is_empty() {
            let (part, later) = rest.split_at(size.min(rest.len()));
            parts.extend(convert(&mut resampler, part));
            (rest, size) = (later, size * 3 % 700 + 1);
        }
        assert_eq!(whole, parts);
    }

    #[test]
    fn sound_stays_in_place() {
        for (from, to) in RATES {
            let mut input = vec![0.0; from as usize / 10];
            let at = input.len() / 3;
            input[at] = 1.0;
            let mut resampler = Resampler::new(from, to, THOROUGH);
            let mut out = convert(&mut resampler, &input);
            resampler.finish(|sample| out.push(sample));
            let expected = input.len() as f64 * to as f64 / from as f64;
            assert!(
                (out.len() as f64 - expected).abs() <= 1.0,
                "{} for {expected}",
                out.len()
            );
            let peak = (0..out.len())
                .max_by(|&a, &b| out[a].total_cmp(&out[b]))
                .unwrap();
            let place = at as f64 * to as f64 / from as f64;
            assert!((peak as f64 - place).abs() <= 1.0, "{peak} for {place}");
        }
    }

    #[test]
    fn behind_tells_how_much_the_filter_holds_back() {
        let mut resampler = Resampler::new(48_000, 48_000, LIVE);
        assert_eq!(resampler.behind(), 0.0);
        let out = convert(&mut resampler, &[0.0; 500]);
        assert_eq!(resampler.behind(), (500 - out.len()) as f64);
        assert_eq!(resampler.behind(), LIVE as f64 / 2.0);
    }
}
