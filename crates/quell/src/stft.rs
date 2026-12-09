//! Streaming short-time Fourier analysis and synthesis.
//!
//! Every supported sample rate uses a 20 ms window advanced in 10 ms hops, so
//! bins are always 50 Hz apart. The window is the power-complementary Vorbis
//! window applied on both analysis and synthesis, which reconstructs the
//! input exactly when the spectrum is left untouched. The only algorithmic
//! delay is the 10 ms overlap.
//!
//! Spectra are scaled by `1 / hop`, which makes bin values independent of the
//! sample rate for the same physical signal: a tone or a noise floor measures
//! the same at 8 kHz as at 48 kHz.

use crate::fft::RealFft;
use crate::Error;
use std::f64::consts::PI;
use std::sync::{Arc, Mutex, OnceLock};

/// Frames per second at every sample rate.
pub const FRAMES_PER_SECOND: u32 = 100;
/// Width of one spectrum bin in Hz at every sample rate.
pub const BIN_HZ: f32 = 50.0;

/// Input samples are limited to this magnitude (+24 dB over full scale).
const MAX_SAMPLE: f32 = 16.0;

/// Lowest and highest sample rates the engine accepts.
pub const MIN_SAMPLE_RATE: u32 = 8_000;
pub const MAX_SAMPLE_RATE: u32 = 192_000;

/// Immutable tables for one sample rate, shared by every stream at that rate.
#[derive(Debug)]
pub struct Plan {
    sample_rate: u32,
    hop: usize,
    rfft: RealFft,
    analysis: Box<[f32]>,
    synthesis: Box<[f32]>,
}

impl Plan {
    /// Fetch the shared plan for `sample_rate`, building it on first use.
    pub fn get(sample_rate: u32) -> Result<Arc<Plan>, Error> {
        static CACHE: OnceLock<Mutex<Vec<Arc<Plan>>>> = OnceLock::new();
        let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
        let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(plan) = cache.iter().find(|p| p.sample_rate == sample_rate) {
            return Ok(plan.clone());
        }
        let plan = Arc::new(Plan::build(sample_rate)?);
        cache.push(plan.clone());
        Ok(plan)
    }

    fn build(sample_rate: u32) -> Result<Plan, Error> {
        let unsupported = Error::UnsupportedSampleRate(sample_rate);
        if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&sample_rate)
            || !sample_rate.is_multiple_of(FRAMES_PER_SECOND)
        {
            return Err(unsupported);
        }
        let hop = (sample_rate / FRAMES_PER_SECOND) as usize;
        let frame = 2 * hop;
        let rfft = RealFft::new(frame).ok_or(unsupported)?;

        let window: Vec<f64> = (0..frame)
            .map(|n| {
                let s = (PI * (n as f64 + 0.5) / frame as f64).sin();
                (0.5 * PI * s * s).sin()
            })
            .collect();
        let analysis = window.iter().map(|&w| (w / hop as f64) as f32).collect();
        let synthesis = window.iter().map(|&w| (w * hop as f64) as f32).collect();

        Ok(Plan {
            sample_rate,
            hop,
            rfft,
            analysis,
            synthesis,
        })
    }

    #[inline(always)]
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Samples per 10 ms frame.
    #[inline(always)]
    pub fn hop(&self) -> usize {
        self.hop
    }

    /// Number of spectrum bins, `hop + 1`.
    #[inline(always)]
    pub fn bins(&self) -> usize {
        self.hop + 1
    }

    /// Floats of scratch memory that [`Stft::analyze`] and
    /// [`Stft::synthesize`] borrow for the length of the call.
    #[inline(always)]
    pub fn scratch_len(&self) -> usize {
        scratch_len(self.hop)
    }
}

/// Scratch memory for a frame of `hop` samples: the windowed frame and the
/// work area of the transform.
pub const fn scratch_len(hop: usize) -> usize {
    2 * hop + RealFft::scratch_len_for(2 * hop)
}

/// Whether `sample_rate` can be processed.
pub fn is_supported_sample_rate(sample_rate: u32) -> bool {
    Plan::get(sample_rate).is_ok()
}

/// Per-stream analysis/synthesis state: 20 ms of audio. Everything else a
/// frame needs is scratch memory that the caller lends.
#[derive(Debug)]
pub struct Stft {
    plan: Arc<Plan>,
    /// The previous hop of input, then the second half of the previous
    /// output frame.
    history: Box<[f32]>,
}

impl Stft {
    pub fn new(plan: Arc<Plan>) -> Self {
        let hop = plan.hop;
        Self {
            plan,
            history: vec![0.0; 2 * hop].into_boxed_slice(),
        }
    }

    #[inline(always)]
    pub fn plan(&self) -> &Arc<Plan> {
        &self.plan
    }

    /// Forget all buffered audio.
    pub fn reset(&mut self) {
        self.history.fill(0.0);
    }

    /// Consume one hop of input and produce the spectrum of the frame ending
    /// at its last sample, as `hop + 1` real and imaginary parts.
    ///
    /// # Panics
    /// If `input` is not one hop, `re` or `im` not `hop + 1` long, or
    /// `scratch` shorter than [`Plan::scratch_len`].
    #[inline(always)]
    pub fn analyze(&mut self, input: &[f32], re: &mut [f32], im: &mut [f32], scratch: &mut [f32]) {
        let plan = &*self.plan;
        let hop = plan.hop;
        assert_eq!(input.len(), hop);
        let (time, scratch) = scratch.split_at_mut(2 * hop);
        let prev = &mut self.history[..hop];
        let (w_old, w_new) = plan.analysis.split_at(hop);
        let (t_old, t_new) = time.split_at_mut(hop);
        for ((t, &x), &w) in t_old.iter_mut().zip(prev.iter()).zip(w_old) {
            *t = x * w;
        }
        for (((t, p), &x), &w) in t_new.iter_mut().zip(prev.iter_mut()).zip(input).zip(w_new) {
            // Keep NaN, infinity and absurd levels out of the filter state.
            let x = if x.is_finite() {
                x.max(-MAX_SAMPLE).min(MAX_SAMPLE)
            } else {
                0.0
            };
            *p = x;
            *t = x * w;
        }
        plan.rfft.forward(time, re, im, scratch);
    }

    /// Turn a spectrum back into one hop of output. The output is the input
    /// from one hop earlier (10 ms of delay).
    ///
    /// # Panics
    /// As [`analyze`](Self::analyze).
    #[inline(always)]
    pub fn synthesize(&mut self, re: &[f32], im: &[f32], output: &mut [f32], scratch: &mut [f32]) {
        let plan = &*self.plan;
        let hop = plan.hop;
        assert_eq!(output.len(), hop);
        let (time, scratch) = scratch.split_at_mut(2 * hop);
        plan.rfft.inverse(re, im, time, scratch);
        let overlap = &mut self.history[hop..];
        let (w_old, w_new) = plan.synthesis.split_at(hop);
        let (t_old, t_new) = time.split_at(hop);
        for (((o, &t), &w), &tail) in output.iter_mut().zip(t_old).zip(w_old).zip(overlap.iter()) {
            *o = tail + t * w;
        }
        for ((tail, &t), &w) in overlap.iter_mut().zip(t_new).zip(w_new) {
            *tail = t * w;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(len: usize, seed: &mut u64) -> Vec<f32> {
        (0..len)
            .map(|_| {
                *seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                ((*seed >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
            })
            .collect()
    }

    #[test]
    fn supported_rates() {
        for rate in [8000, 12000, 16000, 24000, 32000, 44100, 48000, 88200, 96000] {
            assert!(is_supported_sample_rate(rate), "{rate} should be supported");
        }
        for rate in [0, 4000, 11025, 22050, 16001, 384000] {
            assert!(!is_supported_sample_rate(rate), "{rate} should be rejected");
        }
    }

    #[test]
    fn untouched_spectrum_reconstructs_the_input_one_hop_late() {
        let mut seed = 3;
        for rate in [8000, 16000, 24000, 32000, 44100, 48000] {
            let plan = Plan::get(rate).unwrap();
            let hop = plan.hop();
            let mut stft = Stft::new(plan.clone());
            let x = noise(hop * 12, &mut seed);
            let mut y = vec![0.0f32; x.len()];
            let mut re = vec![0.0f32; plan.bins()];
            let mut im = vec![0.0f32; plan.bins()];
            let mut scratch = vec![f32::NAN; plan.scratch_len()];
            for (i, o) in x.chunks_exact(hop).zip(y.chunks_exact_mut(hop)) {
                stft.analyze(i, &mut re, &mut im, &mut scratch);
                stft.synthesize(&re, &im, o, &mut scratch);
            }
            for n in hop..x.len() {
                assert!(
                    (y[n] - x[n - hop]).abs() < 2e-5,
                    "rate {rate} n {n}: {} vs {}",
                    y[n],
                    x[n - hop]
                );
            }
        }
    }

    #[test]
    fn bin_values_do_not_depend_on_the_sample_rate() {
        // The same 1 kHz tone must measure the same at every rate.
        let mut reference = None;
        for rate in [8000u32, 16000, 44100, 48000] {
            let plan = Plan::get(rate).unwrap();
            let hop = plan.hop();
            let mut stft = Stft::new(plan.clone());
            let mut re = vec![0.0f32; plan.bins()];
            let mut im = vec![0.0f32; plan.bins()];
            let mut scratch = vec![0.0f32; plan.scratch_len()];
            let tone: Vec<f32> = (0..hop * 4)
                .map(|n| (2.0 * PI * 1000.0 * n as f64 / rate as f64).sin() as f32 * 0.5)
                .collect();
            for frame in tone.chunks_exact(hop) {
                stft.analyze(frame, &mut re, &mut im, &mut scratch);
            }
            let power = re[20] * re[20] + im[20] * im[20];
            match reference {
                None => reference = Some(power),
                Some(r) => assert!(
                    (power / r - 1.0).abs() < 1e-3,
                    "rate {rate}: {power} vs {r}"
                ),
            }
        }
    }
}
