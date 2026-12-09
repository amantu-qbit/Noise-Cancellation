//! Deterministic test signals for tests, benchmarks and examples.
//!
//! Nothing here is used on the audio path.

use std::f32::consts::PI;

/// Small deterministic random number generator (64-bit LCG).
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(
            seed.wrapping_mul(0x9e37_79b9_7f4a_7c15)
                .wrapping_add(0x1234_5678_9abc_def1),
        )
    }

    pub fn next_u32(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 32) as u32
    }

    /// Uniform in `[0, 1)`.
    pub fn uniform(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 / (1u32 << 24) as f32
    }

    /// Uniform in `[lo, hi)`.
    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.uniform()
    }

    /// Standard normal.
    pub fn gaussian(&mut self) -> f32 {
        let u1 = self.uniform().max(1e-9);
        let u2 = self.uniform();
        (-2.0 * u1.ln()).sqrt() * (2.0 * PI * u2).cos()
    }
}

/// Root-mean-square level of a signal.
pub fn rms(x: &[f32]) -> f32 {
    if x.is_empty() {
        return 0.0;
    }
    (x.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / x.len() as f64).sqrt() as f32
}

/// White Gaussian noise with the given RMS level.
pub fn white_noise(rng: &mut Rng, len: usize, level: f32) -> Vec<f32> {
    (0..len).map(|_| level * rng.gaussian()).collect()
}

/// Pink (1/f) noise with the given RMS level.
pub fn pink_noise(rng: &mut Rng, len: usize, level: f32) -> Vec<f32> {
    // Paul Kellet's filter bank approximation.
    let mut b = [0.0f32; 7];
    let mut out: Vec<f32> = (0..len)
        .map(|_| {
            let w = rng.gaussian();
            b[0] = 0.99886 * b[0] + w * 0.055_517_9;
            b[1] = 0.99332 * b[1] + w * 0.075_075_9;
            b[2] = 0.96900 * b[2] + w * 0.153_852;
            b[3] = 0.86650 * b[3] + w * 0.310_485_6;
            b[4] = 0.55000 * b[4] + w * 0.532_952_2;
            b[5] = -0.7616 * b[5] - w * 0.016_898;
            let pink = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + w * 0.5362;
            b[6] = w * 0.115926;
            pink
        })
        .collect();
    let scale = level / rms(&out).max(1e-12);
    for v in &mut out {
        *v *= scale;
    }
    out
}

/// A crude stand-in for speech: syllables of gliding harmonic stacks shaped
/// by three formants, separated by pauses, with occasional noise bursts for
/// fricatives. It has the properties a suppressor cares about: harmonic
/// structure, fast onsets, pauses, and energy concentrated below 4 kHz.
pub fn speech_like(rng: &mut Rng, sample_rate: u32, len: usize) -> Vec<f32> {
    let sr = sample_rate as f32;
    let top = (0.45 * sr).min(4500.0);
    let mut out = vec![0.0f32; len];
    let mut pos = 0usize;
    while pos < len {
        pos += (rng.range(0.05, 0.35) * sr) as usize;
        if pos >= len {
            break;
        }
        let dur = (rng.range(0.12, 0.40) * sr) as usize;
        let end = (pos + dur).min(len);
        if rng.uniform() < 0.8 {
            let f0_start = rng.range(90.0, 240.0);
            let f0_end = f0_start * rng.range(0.8, 1.25);
            let formants = [
                (rng.range(300.0, 900.0), 110.0, 1.0),
                (rng.range(900.0, 2300.0), 160.0, 0.6),
                (rng.range(2300.0, 3400.0), 220.0, 0.3),
            ];
            let mut phase = 0.0f32;
            for (i, sample) in out[pos..end].iter_mut().enumerate() {
                let t = i as f32 / dur as f32;
                let f0 = f0_start + (f0_end - f0_start) * t;
                phase += 2.0 * PI * f0 / sr;
                if phase > 2.0 * PI {
                    phase -= 2.0 * PI;
                }
                let envelope = (PI * t).sin().sqrt();
                let mut acc = 0.0f32;
                let mut h = 1.0f32;
                while h * f0 < top {
                    let f = h * f0;
                    let mut a = 0.01;
                    for &(centre, width, weight) in &formants {
                        let d = (f - centre) / width;
                        a += weight / (1.0 + d * d);
                    }
                    acc += a * (h * phase).sin();
                    h += 1.0;
                }
                *sample += 0.12 * envelope * acc;
            }
        } else {
            let mut prev = 0.0f32;
            for (i, sample) in out[pos..end].iter_mut().enumerate() {
                let t = i as f32 / dur as f32;
                let w = rng.gaussian();
                *sample += 0.04 * (PI * t).sin() * (w - prev);
                prev = w;
            }
        }
        pos = end;
    }
    out
}

/// Scale `noise` so that `speech + noise` has the requested signal-to-noise
/// ratio, measured over the whole signal, and return the mixture.
pub fn mix_at_snr(speech: &[f32], noise: &[f32], snr_db: f32) -> Vec<f32> {
    let gain = rms(speech) / (rms(noise).max(1e-12) * 10f32.powf(snr_db / 20.0));
    speech
        .iter()
        .zip(noise.iter().cycle())
        .map(|(&s, &n)| s + gain * n)
        .collect()
}

/// Signal-to-noise ratio in dB of `estimate` against `reference`.
pub fn snr_db(reference: &[f32], estimate: &[f32]) -> f32 {
    let mut signal = 0.0f64;
    let mut error = 0.0f64;
    for (&r, &e) in reference.iter().zip(estimate) {
        signal += r as f64 * r as f64;
        error += (r as f64 - e as f64).powi(2);
    }
    (10.0 * (signal / error.max(1e-30)).log10()) as f32
}
