//! Statistical noise suppression.
//!
//! Classic estimators work together, per 50 Hz bin:
//!
//! * the noise floor is tracked with the speech-presence-probability MMSE
//!   estimator of Gerkmann & Hendriks (2012), which follows a drifting noise
//!   level without a voice activity detector;
//! * that tracker cannot see noise that suddenly became much louder (it looks
//!   like speech to it), so two safeguards sit on top. A minimum of the
//!   smoothed spectrum over the last 1.5 to 3 seconds, in the spirit of
//!   Martin's minimum statistics and Cohen's MCRA, is a lower bound that no
//!   sustained sound can stay above for long. And a jump of a whole steady,
//!   noise-like floor is recognised directly and adopted within half a
//!   second;
//! * the gain is the optimally-modified log-spectral-amplitude estimator of
//!   Cohen & Berdugo (2001): a decision-directed a-priori SNR, a soft
//!   speech-presence decision built from local, global and frame-level SNR,
//!   and a floor that keeps the residual noise smooth instead of "musical".
//!
//! It needs no model and costs a few hundred vectorised operations a frame.

use crate::fastmath::{exp, expint_e1, ln};

/// A-priori SNR assumed when speech is present, for the noise tracker (15 dB).
const XI_H1: f32 = 31.622_776;
const XI_H1_FRAC: f32 = XI_H1 / (1.0 + XI_H1);
/// Recursive smoothing of the noise estimate.
const NOISE_SMOOTH: f32 = 0.8;
/// The tracker's soft decision removes slightly more of the loud noise
/// frames than of the quiet ones, so its steady state sits about 1.1 dB under
/// the true noise power. Scaling the estimate where it is used corrects this
/// without feeding the correction back into the recursion.
pub(crate) const NOISE_BIAS: f32 = 1.3;
/// Recursive smoothing of the spectrum whose minimum is tracked.
const MIN_SMOOTH: f32 = 0.7;
/// The slow minimum is taken over a sliding window of one to two of these
/// periods (1.5 s to 3 s). It is a lower bound for the noise estimate, which
/// guarantees recovery after any change in the noise, yet is too slow to
/// follow speech: a bin would have to stay loud for seconds without a dip.
const SLOW_PERIOD: u32 = 150;
/// For the first 0.4 s there is too little history for the tracker, and the
/// estimate is built directly: the mean of the first few frames, and after
/// those the running minimum of the smoothed spectrum, corrected for the
/// bias of a minimum over that many frames. The minimum makes the estimate
/// fall at once should the stream have opened with speech.
const INIT_FRAMES: u32 = 40;
/// Frames averaged before the minimum starts. Starting the minimum from a
/// single frame would leave one bin in ten a factor of three too low.
const INIT_MEAN_FRAMES: u32 = 5;
/// The bias of the minimum over `m` further frames is `1 + A ln(1 + B m)`,
/// fitted to a simulation with stationary noise (within 1 %).
const INIT_BIAS_A: f32 = 0.615;
const INIT_BIAS_B: f32 = 0.239;
/// A jump of the whole noise floor is adopted when, for this many frames in
/// a row, most of the band is well above the estimate while the spectrum is
/// steady on average and random in detail. Running speech is not steady, and
/// a held vowel or a tone is not random.
const JUMP_FRAMES: u32 = 50;
/// A bin counts as "well above" beyond this a-posteriori SNR.
const JUMP_SNR: f32 = 3.0;
/// Share of the band that must be well above the estimate.
const JUMP_SHARE: f32 = 0.75;
/// Largest swing of the mean log spectrum during the run, in nepers (4.3 dB).
/// Stationary noise stays within about 0.7, running speech exceeds 4.
const JUMP_RANGE: f32 = 1.0;
/// Smallest spectral flux, relative to the level, averaged over the run.
/// Noise measures 0.39 whatever its colour; voiced sounds stay below 0.15.
const JUMP_FLUX: f32 = 0.25;
/// Frames skipped at the start of a run before its statistics are taken, so
/// the smoothed spectrum has forgotten the old level.
const JUMP_SETTLE: u32 = 4;
/// Bias of the minimum over the rest of the run.
const JUMP_BIAS: f32 = 3.0;
/// Bins weaker than this carry nothing (band-limited or upsampled audio) and
/// do not vote on a jump.
const LIVE_POWER: f32 = 1e-14;
/// Fewest live bins for a vote.
const MIN_LIVE: u32 = 8;
/// Decision-directed weight on the previous frame's clean-speech estimate.
const DD_ALPHA: f32 = 0.92;
/// Lower bound of the a-priori SNR (-18 dB).
const XI_MIN: f32 = 0.015_848_93;
/// Time smoothing of the a-priori SNR used for the presence decision.
const ZETA_SMOOTH: f32 = 0.7;
/// The presence decision ramps from 0 to 1 between -10 dB and -5 dB.
const LN_ZETA_MIN: f32 = -std::f32::consts::LN_10;
const INV_LN_ZETA_RANGE: f32 = 0.868_588_9;
const ZETA_MIN: f32 = 0.1;
const ZETA_MAX: f32 = 0.316_227_77;
/// Limits of the tracked frame-level SNR peak (0 dB to 10 dB).
const ZETA_PEAK_MIN: f32 = 1.0;
const ZETA_PEAK_MAX: f32 = 10.0;
/// Upper bound of the speech-absence probability.
const Q_MAX: f32 = 0.95;
/// Half width of the "global" frequency smoothing window, in bins (500 Hz).
const GLOBAL_HALF_WIDTH: usize = 10;
/// Smallest power any estimate may take; keeps divisions and logs finite and
/// states out of the denormal range.
pub(crate) const POWER_FLOOR: f32 = 1e-16;
/// Speech-to-noise energy ratio of a frame at which it is as likely as not
/// to be reported as speech (-10 dB).
const SPEECH_ODDS: f32 = 0.1;
/// Frame-level decisions look at 100 Hz to 8 kHz.
const DECISION_LOW_BIN: usize = 2;
const DECISION_HIGH_BIN: usize = 161;
/// The flux starts at 200 Hz: below, rumble that the window cannot resolve
/// changes too slowly to look random.
const FLUX_LOW_BIN: usize = 4;

/// Sum with eight independent accumulators so the loop vectorises.
#[inline(always)]
pub(crate) fn sum(x: &[f32]) -> f32 {
    sum_by(x, x, |v, _| v)
}

/// Sum of `f(a[i], b[i])`, with eight independent accumulators so the loop
/// vectorises (a plain float reduction may not be reordered by the compiler).
#[inline(always)]
pub(crate) fn sum_by(a: &[f32], b: &[f32], f: impl Fn(f32, f32) -> f32) -> f32 {
    let n = a.len().min(b.len());
    let (a, a_rest) = a[..n].as_chunks::<8>();
    let (b, b_rest) = b[..n].as_chunks::<8>();
    let mut acc = [0.0f32; 8];
    for (x, y) in a.iter().zip(b) {
        for j in 0..8 {
            acc[j] += f(x[j], y[j]);
        }
    }
    let mut total =
        ((acc[0] + acc[4]) + (acc[1] + acc[5])) + ((acc[2] + acc[6]) + (acc[3] + acc[7]));
    for (&x, &y) in a_rest.iter().zip(b_rest) {
        total += f(x, y);
    }
    total
}

/// Arrays of per-bin state a stream carries, see [`State`].
const STATE_ARRAYS: usize = 8;

/// Floats of scratch memory that [`StatSuppressor::update`] borrows for a
/// spectrum of `bins` bins.
pub(crate) const fn scratch_len(bins: usize) -> usize {
    3 * bins + 2 * GLOBAL_HALF_WIDTH
}

/// Per-stream state of the statistical suppressor.
#[derive(Debug)]
pub(crate) struct StatSuppressor {
    bins: usize,
    /// Frames processed, wrapped so that period boundaries stay aligned.
    frames: u32,
    /// Everything that is kept per bin, in one allocation.
    state: Box<[f32]>,
    /// Length of the current candidate jump, in frames.
    run: u32,
    /// Lowest and highest mean log spectrum of the current candidate jump.
    run_low: f32,
    run_high: f32,
    /// Spectral flux and level accumulated over the current candidate jump.
    run_flux: f32,
    run_level: f32,
    window: [f32; GLOBAL_HALF_WIDTH + 1],
    presence: FramePresence,
    floor: f32,
    ln_floor: f32,
}

/// The per-bin state, one slice of `bins` floats each.
struct State<'a> {
    /// Noise power estimate.
    noise: &'a mut [f32],
    /// Spectrum smoothed over time.
    smooth: &'a mut [f32],
    /// Minimum of `smooth` over the slow sliding window.
    min: &'a mut [f32],
    /// Minimum of `smooth` over the current period.
    min_next: &'a mut [f32],
    /// Minimum of `smooth` over the current candidate jump.
    run_min: &'a mut [f32],
    /// Noise estimate from just before the current candidate jump.
    run_ref: &'a mut [f32],
    /// Clean-speech power estimate of the previous frame.
    clean: &'a mut [f32],
    /// A-priori SNR smoothed over time, up to the previous frame.
    zeta: &'a mut [f32],
}

impl<'a> State<'a> {
    #[inline(always)]
    fn of(state: &'a mut [f32], bins: usize) -> Self {
        let (noise, rest) = state.split_at_mut(bins);
        let (smooth, rest) = rest.split_at_mut(bins);
        let (min, rest) = rest.split_at_mut(bins);
        let (min_next, rest) = rest.split_at_mut(bins);
        let (run_min, rest) = rest.split_at_mut(bins);
        let (run_ref, rest) = rest.split_at_mut(bins);
        let (clean, rest) = rest.split_at_mut(bins);
        Self {
            noise,
            smooth,
            min,
            min_next,
            run_min,
            run_ref,
            clean,
            zeta: &mut rest[..bins],
        }
    }
}

impl StatSuppressor {
    pub(crate) fn new(bins: usize, floor_gain: f32) -> Self {
        // Normalised Hann window of 2w+1 taps; only one half is stored.
        let w = GLOBAL_HALF_WIDTH;
        let mut window = [0.0f32; GLOBAL_HALF_WIDTH + 1];
        let mut total = 0.0f64;
        let tap = |i: usize| {
            0.5 * (1.0 - (2.0 * std::f64::consts::PI * (i + 1) as f64 / (2 * w + 2) as f64).cos())
        };
        for i in 0..=2 * w {
            total += tap(i);
        }
        for (i, slot) in window.iter_mut().enumerate() {
            *slot = (tap(i) / total) as f32;
        }

        let mut this = Self {
            bins,
            frames: 0,
            state: vec![0.0; STATE_ARRAYS * bins].into_boxed_slice(),
            run: 0,
            run_low: 0.0,
            run_high: 0.0,
            run_flux: 0.0,
            run_level: 0.0,
            window,
            presence: FramePresence::new(),
            floor: 1.0,
            ln_floor: 0.0,
        };
        this.set_floor_gain(floor_gain);
        this.reset();
        this
    }

    pub(crate) fn reset(&mut self) {
        let state = State::of(&mut self.state, self.bins);
        state.noise.fill(POWER_FLOOR);
        state.smooth.fill(POWER_FLOOR);
        state.min.fill(POWER_FLOOR);
        state.min_next.fill(POWER_FLOOR);
        state.run_min.fill(POWER_FLOOR);
        state.run_ref.fill(POWER_FLOOR);
        state.clean.fill(0.0);
        state.zeta.fill(XI_MIN);
        self.frames = 0;
        self.run = 0;
        self.run_low = 0.0;
        self.run_high = 0.0;
        self.run_flux = 0.0;
        self.run_level = 0.0;
        self.presence = FramePresence::new();
    }

    /// Set the smallest gain ever applied (linear amplitude); this is the
    /// gain noise-only regions settle at.
    pub(crate) fn set_floor_gain(&mut self, floor_gain: f32) {
        self.floor = floor_gain.clamp(1e-5, 1.0);
        self.ln_floor = self.floor.ln();
    }

    /// Raw noise power estimate per bin; multiply by [`NOISE_BIAS`] for the
    /// unbiased noise power.
    #[inline(always)]
    pub(crate) fn noise(&self) -> &[f32] {
        &self.state[..self.bins]
    }

    /// Advance the noise tracker by one frame of bin powers.
    #[inline(always)]
    fn track_noise(&mut self, power: &[f32]) {
        let n = self.bins;
        let power = &power[..n];
        let State {
            noise,
            smooth,
            min,
            min_next,
            run_min,
            run_ref,
            ..
        } = State::of(&mut self.state, n);
        let lo = DECISION_LOW_BIN.min(n - 1);
        let hi = DECISION_HIGH_BIN.min(n);
        let flux_lo = FLUX_LOW_BIN.clamp(lo, hi - 1);

        // Start-up: build the estimate directly from the first frames.
        if self.frames < INIT_FRAMES {
            let count = self.frames + 1;
            let bias = if count <= INIT_MEAN_FRAMES {
                let weight = 1.0 / count as f32;
                for k in 0..n {
                    smooth[k] += (power[k] - smooth[k]) * weight;
                }
                min.copy_from_slice(smooth);
                min_next.copy_from_slice(smooth);
                1.0
            } else {
                for k in 0..n {
                    let s = MIN_SMOOTH * smooth[k] + (1.0 - MIN_SMOOTH) * power[k];
                    smooth[k] = s;
                    min[k] = min[k].min(s);
                    min_next[k] = min_next[k].min(s);
                }
                1.0 + INIT_BIAS_A * (1.0 + INIT_BIAS_B * (count - INIT_MEAN_FRAMES) as f32).ln()
            };
            let scale = bias / NOISE_BIAS;
            for k in 0..n {
                noise[k] = (scale * min[k]).max(POWER_FLOOR);
            }
            self.frames += 1;
            return;
        }

        // Votes for a jump of the noise floor, and how much this frame
        // differs from the recent average. The votes compare against the
        // estimate from before the candidate jump: the tracker below starts
        // to creep up during one, which must not end it.
        if self.run == 0 {
            run_ref.copy_from_slice(noise);
        }
        let threshold = JUMP_SNR * NOISE_BIAS;
        let mut live = 0u32;
        let mut above = 0u32;
        for k in lo..hi {
            let alive = power[k] > LIVE_POWER;
            live += alive as u32;
            above += (alive & (power[k] > threshold * run_ref[k])) as u32;
        }
        let flux = sum_by(&power[flux_lo..hi], &smooth[flux_lo..hi], |p, s| {
            (p - s).abs()
        });
        let level = sum_by(&power[flux_lo..hi], &smooth[flux_lo..hi], |p, s| p + s);

        // Smoothed spectrum and its slow sliding minimum.
        if self.frames.is_multiple_of(SLOW_PERIOD) {
            for k in 0..n {
                let s = MIN_SMOOTH * smooth[k] + (1.0 - MIN_SMOOTH) * power[k];
                smooth[k] = s;
                min[k] = min_next[k].min(s);
                min_next[k] = s;
            }
        } else {
            for k in 0..n {
                let s = MIN_SMOOTH * smooth[k] + (1.0 - MIN_SMOOTH) * power[k];
                smooth[k] = s;
                min[k] = min[k].min(s);
                min_next[k] = min_next[k].min(s);
            }
        }

        // Soft-decision tracking, bounded below by the slow minimum.
        for k in 0..n {
            let old = noise[k];
            let snr = (power[k] / old).min(80.0);
            let p = 1.0 / (1.0 + (1.0 + XI_H1) * exp(-snr * XI_H1_FRAC));
            let estimate = p * old + (1.0 - p) * power[k];
            let tracked = NOISE_SMOOTH * old + (1.0 - NOISE_SMOOTH) * estimate;
            noise[k] = tracked.max(min[k]).max(POWER_FLOOR);
        }

        // Fast recovery from a jump of the whole noise floor.
        if live >= MIN_LIVE && above as f32 >= JUMP_SHARE * live as f32 {
            let mean_log = sum_by(&power[lo..hi], &power[lo..hi], |p, _| ln(p + LIVE_POWER))
                / (hi - lo) as f32;
            if self.run == 0
                || mean_log - self.run_low > JUMP_RANGE
                || self.run_high - mean_log > JUMP_RANGE
            {
                // A new candidate starts here; if one was running, its
                // level moved, so it was not a steady floor.
                self.run = 0;
                self.run_low = mean_log;
                self.run_high = mean_log;
                self.run_flux = 0.0;
                self.run_level = 0.0;
            }
            self.run_low = self.run_low.min(mean_log);
            self.run_high = self.run_high.max(mean_log);
            self.run += 1;
            if self.run == JUMP_SETTLE {
                run_min.copy_from_slice(smooth);
            } else if self.run > JUMP_SETTLE {
                for k in 0..n {
                    run_min[k] = run_min[k].min(smooth[k]);
                }
                self.run_flux += flux;
                self.run_level += level;
            }
            if self.run >= JUMP_FRAMES {
                if self.run_flux > JUMP_FLUX * self.run_level {
                    let bias = JUMP_BIAS / NOISE_BIAS;
                    for k in 0..n {
                        noise[k] = noise[k].max(bias * run_min[k]);
                    }
                }
                self.run = 0;
            }
        } else {
            self.run = 0;
        }

        // Count frames, wrapping so that the period boundaries are kept.
        self.frames += 1;
        if self.frames >= INIT_FRAMES + 2 * SLOW_PERIOD {
            self.frames -= SLOW_PERIOD;
        }
    }

    /// Take in one frame of bin powers for the noise estimate. This is the
    /// first half of a frame; [`gains`](Self::gains) is the second, and is
    /// left out where the frame is only listened to.
    #[inline(always)]
    pub(crate) fn observe(&mut self, power: &[f32]) {
        self.track_noise(power);
    }

    /// Both halves of a frame, see [`gains`](Self::gains).
    #[cfg(test)]
    pub(crate) fn update(&mut self, power: &[f32], gain: &mut [f32], scratch: &mut [f32]) -> f32 {
        self.observe(power);
        self.gains::<false>(power, &[], gain, scratch)
    }

    /// Write the suppression gain of each bin for the frame of bin powers
    /// that [`observe`](Self::observe) just took in. Returns the
    /// power-weighted probability that the frame holds speech. `scratch`
    /// lends [`scratch_len`] floats.
    ///
    /// With `ECHO`, `echo` is the power that an echo has in each bin. It is
    /// treated as noise, but unlike noise it is not left in place at a lower
    /// level: it goes down to where the noise ends up.
    #[inline(always)]
    pub(crate) fn gains<const ECHO: bool>(
        &mut self,
        power: &[f32],
        echo: &[f32],
        gain: &mut [f32],
        scratch: &mut [f32],
    ) -> f32 {
        let n = self.bins;
        let w = GLOBAL_HALF_WIDTH;
        let lo = DECISION_LOW_BIN.min(n - 1);
        let hi = DECISION_HIGH_BIN.min(n);

        let power = &power[..n];
        let gain = &mut gain[..n];
        let echo = &echo[..if ECHO { n } else { 0 }];
        let (prob, scratch) = scratch.split_at_mut(n);
        let (global, scratch) = scratch.split_at_mut(n);
        let padded = &mut scratch[..n + 2 * w];
        let State {
            noise, clean, zeta, ..
        } = State::of(&mut self.state, n);
        let p_frame = self.presence.update(sum(&zeta[lo..hi]) / (hi - lo) as f32);

        // Speech-absence probability per bin, from the a-priori SNR smoothed
        // over frequency: 3 taps locally, 2w+1 taps globally.
        padded[..w].fill(zeta[0]);
        padded[w..w + n].copy_from_slice(zeta);
        padded[w + n..].fill(zeta[n - 1]);

        let centre = self.window[w];
        for k in 0..n {
            global[k] = centre * padded[k + w];
        }
        for i in 0..w {
            let tap = self.window[i];
            let left = &padded[i..i + n];
            let right = &padded[2 * w - i..2 * w - i + n];
            for k in 0..n {
                global[k] += tap * (left[k] + right[k]);
            }
        }

        {
            let left = &padded[w - 1..w - 1 + n];
            let mid = &padded[w..w + n];
            let right = &padded[w + 1..w + 1 + n];
            for k in 0..n {
                let local = 0.25 * (left[k] + right[k]) + 0.5 * mid[k];
                let p_local = ((ln(local) - LN_ZETA_MIN) * INV_LN_ZETA_RANGE)
                    .max(0.0)
                    .min(1.0);
                let p_global = ((ln(global[k]) - LN_ZETA_MIN) * INV_LN_ZETA_RANGE)
                    .max(0.0)
                    .min(1.0);
                prob[k] = (1.0 - p_local * p_global * p_frame).min(Q_MAX);
            }
        }

        // While the noise estimate is still a guess the suppression is held
        // back and deepens over the start-up, so that a stream which opens
        // with speech loses little of it.
        let (floor, ln_floor) = if self.frames < INIT_FRAMES {
            let ln_floor = self.ln_floor * (self.frames as f32 / INIT_FRAMES as f32);
            (exp(ln_floor), ln_floor)
        } else {
            (self.floor, self.ln_floor)
        };
        for k in 0..n {
            let steady = NOISE_BIAS * noise[k];
            let (inv, floor, ln_floor) = if ECHO {
                let inv = 1.0 / (steady + echo[k]);
                let ln_floor = ln_floor + 0.5 * ln(steady * inv);
                (inv, exp(ln_floor), ln_floor)
            } else {
                (1.0 / steady, floor, ln_floor)
            };
            let gamma = power[k] * inv;
            let xi =
                (DD_ALPHA * clean[k] * inv + (1.0 - DD_ALPHA) * (gamma - 1.0).max(0.0)).max(XI_MIN);
            let wiener = xi / (1.0 + xi);
            let v = (wiener * gamma).max(1e-6).min(80.0);
            let ev = exp(-v);
            let e1 = expint_e1(v, ln(v), ev);
            // Gain under the hypothesis that speech is present.
            let g1 = (wiener * exp(0.5 * e1)).min(1.0);
            clean[k] = g1 * g1 * power[k];
            // The next frame's presence decision starts from this SNR.
            zeta[k] = ZETA_SMOOTH * zeta[k] + (1.0 - ZETA_SMOOTH) * xi;

            let q = prob[k];
            let p = 1.0 / (1.0 + q / (1.0 - q) * (1.0 + xi) * ev);
            prob[k] = p;
            gain[k] = exp(p * ln(g1) + (1.0 - p) * ln_floor).max(floor);
        }

        // Share of the frame's energy that is estimated to be speech, over
        // the decision band, turned into a probability: even odds are
        // reached when speech is 10 dB below the noise.
        let speech = sum_by(&prob[lo..hi], &clean[lo..hi], |p, c| p * c);
        let total = sum(&power[lo..hi]);
        if total > 0.0 {
            let share = (speech / total).max(0.0).min(1.0);
            share / (share + SPEECH_ODDS * (1.0 - share))
        } else {
            0.0
        }
    }
}

/// Speech presence of a whole frame, from the mean over the band of the
/// smoothed a-priori SNR and the peak that mean has come down from.
#[derive(Clone, Copy, Debug)]
struct FramePresence {
    /// The mean of the previous frame.
    frame: f32,
    /// The peak the mean is measured against while it falls.
    peak: f32,
}

impl FramePresence {
    fn new() -> Self {
        Self {
            frame: XI_MIN,
            peak: ZETA_PEAK_MIN,
        }
    }

    /// The probability for a frame whose mean is `frame`.
    #[inline(always)]
    fn update(&mut self, frame: f32) -> f32 {
        let p = if frame > ZETA_MIN {
            if frame > self.frame {
                self.peak = frame.clamp(ZETA_PEAK_MIN, ZETA_PEAK_MAX);
                1.0
            } else if frame <= self.peak * ZETA_MIN {
                0.0
            } else if frame >= self.peak * ZETA_MAX {
                1.0
            } else {
                (frame / (self.peak * ZETA_MIN)).ln() * INV_LN_ZETA_RANGE
            }
        } else {
            0.0
        };
        self.frame = frame;
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rng(u64);
    impl Rng {
        fn uniform(&mut self) -> f32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((self.0 >> 40) as f32 + 0.5) / (1u64 << 24) as f32
        }
        /// Power of a complex Gaussian bin with unit variance.
        fn exponential(&mut self) -> f32 {
            -self.uniform().ln()
        }
    }

    #[test]
    fn sum_matches_a_plain_loop() {
        let x: Vec<f32> = (0..37).map(|i| i as f32 * 0.25).collect();
        let want: f32 = x.iter().sum();
        assert!((sum(&x) - want).abs() < 1e-3);
        assert_eq!(sum(&[]), 0.0);
    }

    #[test]
    fn noise_estimate_is_unbiased_for_stationary_noise() {
        let bins = 161;
        let level = 3.0e-6f32;
        let mut s = StatSuppressor::new(bins, 0.1);
        let mut rng = Rng(11);
        let mut power = vec![0.0f32; bins];
        let mut gain = vec![0.0f32; bins];
        let mut scratch = vec![f32::NAN; scratch_len(bins)];
        let mut mean = 0.0f64;
        let mut count = 0u32;
        for frame in 0..600 {
            for p in power.iter_mut() {
                *p = level * rng.exponential();
            }
            s.update(&power, &mut gain, &mut scratch);
            if frame >= 200 {
                mean += s.noise().iter().map(|&v| v as f64).sum::<f64>() / bins as f64;
                count += 1;
            }
        }
        let db = 10.0 * (NOISE_BIAS as f64 * mean / count as f64 / level as f64).log10();
        assert!(db.abs() < 0.3, "noise estimate off by {db:.2} dB");
    }

    #[test]
    fn stationary_noise_is_pushed_to_the_floor() {
        let bins = 161;
        let floor = 0.1f32;
        let mut s = StatSuppressor::new(bins, floor);
        let mut rng = Rng(5);
        let mut power = vec![0.0f32; bins];
        let mut gain = vec![0.0f32; bins];
        let mut scratch = vec![f32::NAN; scratch_len(bins)];
        let mut worst = 0.0f32;
        let mut mean = 0.0f64;
        let mut count = 0u32;
        for frame in 0..400 {
            for p in power.iter_mut() {
                *p = 1e-5 * rng.exponential();
            }
            let speech = s.update(&power, &mut gain, &mut scratch);
            if frame >= 100 {
                assert!(speech < 0.5, "noise flagged as speech: {speech}");
                for &g in gain.iter() {
                    worst = worst.max(g);
                    mean += g as f64;
                    count += 1;
                }
            }
        }
        let mean = mean / count as f64;
        assert!(mean < 1.3 * floor as f64, "mean gain {mean}");
        assert!(worst <= 1.0);
    }

    #[test]
    fn a_strong_tone_over_noise_is_preserved() {
        let bins = 161;
        let mut s = StatSuppressor::new(bins, 0.1);
        let mut rng = Rng(21);
        let mut power = vec![0.0f32; bins];
        let mut gain = vec![0.0f32; bins];
        let mut scratch = vec![f32::NAN; scratch_len(bins)];
        // Noise only, then a 30 dB "voice" harmonic stack that comes and goes.
        for frame in 0..500 {
            for p in power.iter_mut() {
                *p = 1e-6 * rng.exponential();
            }
            let voiced = frame >= 200 && (frame / 20) % 2 == 0;
            if voiced {
                for k in (4..60).step_by(4) {
                    power[k] += 1e-3;
                }
            }
            let speech = s.update(&power, &mut gain, &mut scratch);
            if voiced && frame % 20 >= 3 {
                for k in (4..60).step_by(4) {
                    assert!(gain[k] > 0.9, "frame {frame} bin {k}: gain {}", gain[k]);
                }
                assert!(speech > 0.9, "frame {frame}: speech {speech}");
            }
        }
    }

    #[test]
    fn tracker_follows_a_jump_in_the_noise_level() {
        let bins = 161;
        let mut s = StatSuppressor::new(bins, 0.1);
        let mut rng = Rng(8);
        let mut power = vec![0.0f32; bins];
        let mut gain = vec![0.0f32; bins];
        let mut scratch = vec![f32::NAN; scratch_len(bins)];
        let mut feed = |s: &mut StatSuppressor, level: f32, frames: usize| {
            for _ in 0..frames {
                for p in power.iter_mut() {
                    *p = level * rng.exponential();
                }
                s.update(&power, &mut gain, &mut scratch);
            }
        };
        feed(&mut s, 1e-7, 200);
        // +20 dB; the estimate must catch up within three seconds.
        feed(&mut s, 1e-5, 300);
        let mean =
            NOISE_BIAS as f64 * s.noise().iter().map(|&v| v as f64).sum::<f64>() / bins as f64;
        let db = 10.0 * (mean / 1e-5).log10();
        assert!(db.abs() < 2.0, "estimate {db:.2} dB from the new level");
        // And fall back quickly when the noise drops again.
        feed(&mut s, 1e-7, 100);
        let mean =
            NOISE_BIAS as f64 * s.noise().iter().map(|&v| v as f64).sum::<f64>() / bins as f64;
        let db = 10.0 * (mean / 1e-7).log10();
        assert!(db.abs() < 2.0, "estimate {db:.2} dB from the lower level");
    }
}
