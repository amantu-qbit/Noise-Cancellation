//! Streaming short-time Fourier analysis and synthesis.
//!
//! Every sample rate uses a 20 ms window advanced in 10 ms hops. The window
//! is the power-complementary Vorbis window applied on both analysis and
//! synthesis, which reconstructs the input exactly when the spectrum is left
//! untouched. The only algorithmic delay is the 10 ms overlap.
//!
//! Bins are 50 Hz apart where the transform is fast at the length of the
//! window, which it is at 8, 16, 24, 32, 48 and 96 kHz. At other rates the
//! window is extended with zeros to the next length the transform is fast
//! at ([`transform_size`]), which moves the bins slightly closer together:
//! 49.2 Hz at 44.1 kHz. The zeros cost nothing in quality, and save a
//! transform that would otherwise take several times as long.
//!
//! Spectra are scaled by `1 / hop`, which makes bin values independent of the
//! sample rate for the same physical signal: a tone or a noise floor measures
//! the same at 8 kHz as at 48 kHz.

use crate::fft::RealFft;
use crate::Error;
use std::f64::consts::PI;
use std::sync::{Arc, Mutex, OnceLock, Weak};

/// Frames per second at every sample rate.
pub const FRAMES_PER_SECOND: u32 = 100;
/// Input samples are limited to this magnitude (+24 dB over full scale).
const MAX_SAMPLE: f32 = 16.0;
/// Input below this level (-300 dB) is taken as silence.
const MIN_SAMPLE: f32 = 1e-15;

/// Lowest and highest sample rates the engine accepts.
pub const MIN_SAMPLE_RATE: u32 = 8_000;
pub const MAX_SAMPLE_RATE: u32 = 192_000;

/// Keeps NaN, infinity and absurd levels out of the state of a stream, and
/// also levels so low that the arithmetic on them would be slow (denormal
/// numbers cost x86 dozens of times the usual).
#[inline(always)]
pub(crate) fn sane(x: f32) -> f32 {
    if x.is_finite() && x.abs() >= MIN_SAMPLE {
        x.max(-MAX_SAMPLE).min(MAX_SAMPLE)
    } else {
        0.0
    }
}

/// Bins that [`Plan::low`] is for: 0 to 8 kHz.
pub(crate) const LOW_BINS: usize = 161;

/// Immutable tables for one sample rate, shared by every stream at that rate.
#[derive(Debug)]
pub struct Plan {
    sample_rate: u32,
    hop: usize,
    rfft: RealFft,
    /// See [`Plan::low`]. None if there is no transform smaller than `rfft`.
    low: Option<RealFft>,
    analysis: Box<[f32]>,
    synthesis: Box<[f32]>,
}

impl Plan {
    /// Fetch the shared plan for `sample_rate`, building it on first use.
    pub fn get(sample_rate: u32) -> Result<Arc<Plan>, Error> {
        // A plan lives as long as a stream uses it: the tables of a rate that
        // nobody uses any more are not kept (all 1841 rates together would
        // take 65 MiB).
        static CACHE: OnceLock<Mutex<Vec<Weak<Plan>>>> = OnceLock::new();
        let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
        let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|plan| plan.strong_count() > 0);
        let known = cache.iter().filter_map(Weak::upgrade);
        if let Some(plan) = known.into_iter().find(|p| p.sample_rate == sample_rate) {
            return Ok(plan);
        }
        let plan = Arc::new(Plan::build(sample_rate)?);
        cache.push(Arc::downgrade(&plan));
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
        let rfft = RealFft::new(transform_size(frame)).ok_or(unsupported)?;

        let window: Vec<f64> = (0..frame)
            .map(|n| {
                let s = (PI * (n as f64 + 0.5) / frame as f64).sin();
                (0.5 * PI * s * s).sin()
            })
            .collect();
        let analysis = window.iter().map(|&w| (w / hop as f64) as f32).collect();
        let synthesis = window.iter().map(|&w| (w * hop as f64) as f32).collect();

        let size = low_size(rfft.len(), hop);
        let low = (size < rfft.len()).then(|| RealFft::new(size)).flatten();
        Ok(Plan {
            sample_rate,
            hop,
            rfft,
            low,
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

    /// Length of the transform: the 20 ms window, or slightly more.
    #[inline(always)]
    pub fn transform_size(&self) -> usize {
        self.rfft.len()
    }

    /// Number of spectrum bins: half the length of the transform, plus one.
    #[inline(always)]
    pub fn bins(&self) -> usize {
        self.rfft.bins()
    }

    /// Distance between two bins in Hz: 50, or slightly less.
    #[inline(always)]
    pub fn bin_hz(&self) -> f32 {
        self.sample_rate as f32 / self.rfft.len() as f32
    }

    /// The transform itself.
    #[inline(always)]
    pub(crate) fn transform(&self) -> &RealFft {
        &self.rfft
    }

    /// The smallest transform for signals without anything above 8 kHz: as
    /// long as the other one in time, and with the same bins, but of fewer
    /// samples. Also how many of those are 10 ms.
    #[inline(always)]
    pub(crate) fn low(&self) -> (&RealFft, usize) {
        let low = self.low.as_ref().unwrap_or(&self.rfft);
        (low, self.hop * low.len() / self.rfft.len())
    }

    /// Floats of scratch memory that [`Stft::analyze`] and
    /// [`Stft::synthesize`] borrow for the length of the call.
    #[inline(always)]
    pub fn scratch_len(&self) -> usize {
        scratch_len(self.rfft.len())
    }
}

/// Scratch memory for a transform of `size` points: the windowed frame and
/// the work area of the transform.
pub const fn scratch_len(size: usize) -> usize {
    size + RealFft::scratch_len_for(size)
}

/// Length of the transform used for a window of `frame` samples: the first
/// length from `frame` up that is eight times a product of twos, threes,
/// fives and sevens. Those are the lengths at which the transform works on
/// four values at a time with its cheapest passes. The windows of 8, 16, 24,
/// 32, 48 and 96 kHz have such a length already; the 882 samples of 44.1 kHz
/// are extended to 896.
pub const fn transform_size(frame: usize) -> usize {
    let mut size = if frame < 32 {
        32
    } else {
        frame.next_multiple_of(8)
    };
    loop {
        let mut rest = size / 8;
        let mut factor = 2;
        while factor <= 7 {
            while rest % factor == 0 {
                rest /= factor;
            }
            factor += 1;
        }
        if rest == 1 {
            return size;
        }
        size += 8;
    }
}

/// Length of [`Plan::low`] beside a transform of `size` samples: 10 ms have to
/// be a whole number of samples in it as well.
fn low_size(size: usize, hop: usize) -> usize {
    (2 * (LOW_BINS - 1)..size)
        .find(|&low| transform_size(low) == low && (hop * low).is_multiple_of(size))
        .unwrap_or(size)
}

/// Whether `sample_rate` can be processed.
pub fn is_supported_sample_rate(sample_rate: u32) -> bool {
    (MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&sample_rate)
        && sample_rate.is_multiple_of(FRAMES_PER_SECOND)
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

    /// What the last frame adds to the next hop of output. The window hides
    /// little of its beginning.
    #[inline(always)]
    pub(crate) fn overlap(&self) -> &[f32] {
        &self.history[self.plan.hop..]
    }

    /// Forget all buffered audio.
    pub fn reset(&mut self) {
        self.history.fill(0.0);
    }

    /// Consume one hop of input and produce the spectrum of the frame ending
    /// at its last sample, as [`Plan::bins`] real and imaginary parts.
    ///
    /// # Panics
    /// If `input` is not one hop, `re` or `im` not [`Plan::bins`] long, or
    /// `scratch` shorter than [`Plan::scratch_len`].
    #[inline(always)]
    pub fn analyze(&mut self, input: &[f32], re: &mut [f32], im: &mut [f32], scratch: &mut [f32]) {
        let plan = &*self.plan;
        let hop = plan.hop;
        assert_eq!(input.len(), hop);
        let (time, scratch) = scratch.split_at_mut(plan.rfft.len());
        let (window, padding) = time.split_at_mut(2 * hop);
        padding.fill(0.0);
        let prev = &mut self.history[..hop];
        let (w_old, w_new) = plan.analysis.split_at(hop);
        let (t_old, t_new) = window.split_at_mut(hop);
        for ((t, &x), &w) in t_old.iter_mut().zip(prev.iter()).zip(w_old) {
            *t = x * w;
        }
        for (((t, p), &x), &w) in t_new.iter_mut().zip(prev.iter_mut()).zip(input).zip(w_new) {
            let x = sane(x);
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
        let (time, scratch) = scratch.split_at_mut(plan.rfft.len());
        plan.rfft.inverse(re, im, time, scratch);
        // What the gains spread past the end of the window is dropped.
        let time = &time[..2 * hop];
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
        let usual = [8000, 12000, 16000, 24000, 32000, 44100, 48000, 88200, 96000];
        for rate in usual.into_iter().chain([8100, 14800, 176400, 192000]) {
            assert!(is_supported_sample_rate(rate), "{rate} should be supported");
        }
        // Too low, too high, or not a whole number of samples in 10 ms.
        for rate in [0, 4000, 7900, 11025, 22050, 16001, 192100, 384000] {
            assert!(!is_supported_sample_rate(rate), "{rate} should be rejected");
        }
    }

    #[test]
    fn plans_are_shared_and_go_with_their_last_user() {
        let rate = 8_300; // used by no other test
        let plan = Plan::get(rate).unwrap();
        assert!(Arc::ptr_eq(&plan, &Plan::get(rate).unwrap()));
        let gone = Arc::downgrade(&plan);
        drop(plan);
        assert!(gone.upgrade().is_none());
    }

    #[test]
    fn the_transform_is_the_window_or_slightly_longer() {
        // These rates need no padding.
        for rate in [8000u32, 12000, 16000, 24000, 32000, 48000, 96000, 192000] {
            let plan = Plan::get(rate).unwrap();
            assert_eq!(plan.transform_size(), 2 * plan.hop(), "rate {rate}");
            assert_eq!(plan.bins(), plan.hop() + 1);
            assert_eq!(plan.bin_hz(), 50.0);
        }
        for (rate, size) in [(44100u32, 896), (88200, 1792), (176400, 3528), (8100, 168)] {
            let plan = Plan::get(rate).unwrap();
            assert_eq!(plan.transform_size(), size, "rate {rate}");
            assert_eq!(plan.bins(), size / 2 + 1);
        }
        // Every rate gets a length that four lanes can work on, within a
        // seventh of the window.
        for rate in (MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).step_by(100) {
            let frame = 2 * (rate / FRAMES_PER_SECOND) as usize;
            let size = transform_size(frame);
            assert!(
                size >= frame && size * 7 <= frame * 8,
                "rate {rate}: {size}"
            );
            assert_eq!(size % 8, 0);
            let mut rest = size / 8;
            for factor in [2, 3, 5, 7] {
                while rest.is_multiple_of(factor) {
                    rest /= factor;
                }
            }
            assert_eq!(rest, 1, "rate {rate}: {size}");
        }
    }

    #[test]
    fn the_transform_for_the_lower_bins_covers_the_same_time() {
        for (rate, len, hop) in [
            (8000, 160, 80),
            (16000, 320, 160),
            (24000, 320, 160),
            (44100, 384, 189),
            (48000, 320, 160),
            (96000, 320, 160),
        ] {
            let plan = Plan::get(rate).unwrap();
            let (low, low_hop) = plan.low();
            assert_eq!((low.len(), low_hop), (len, hop), "{rate} Hz");
            assert_eq!(low_hop * plan.transform_size(), plan.hop() * len);
        }
        for rate in (MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).step_by(700) {
            let plan = Plan::build(rate).unwrap();
            assert!(
                plan.low().0.bins() >= LOW_BINS.min(plan.bins()),
                "{rate} Hz"
            );
        }
    }

    #[test]
    fn untouched_spectrum_reconstructs_the_input_one_hop_late() {
        let mut seed = 3;
        for rate in [8000, 8100, 16000, 24000, 32000, 44100, 48000, 88200] {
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
        // A tone at the centre of bin 20, which is 1 kHz or just below, must
        // measure the same at every rate.
        let mut reference = None;
        for rate in [8000u32, 16000, 44100, 48000] {
            let plan = Plan::get(rate).unwrap();
            let hop = plan.hop();
            let mut stft = Stft::new(plan.clone());
            let mut re = vec![0.0f32; plan.bins()];
            let mut im = vec![0.0f32; plan.bins()];
            let mut scratch = vec![0.0f32; plan.scratch_len()];
            let hz = 20.0 * plan.bin_hz() as f64;
            let tone: Vec<f32> = (0..hop * 4)
                .map(|n| (2.0 * PI * hz * n as f64 / rate as f64).sin() as f32 * 0.5)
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
