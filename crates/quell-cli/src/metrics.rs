//! Objective quality measures against a clean reference.

/// Length of the analysis frames used by the segmental measures, in seconds.
const FRAME_SECONDS: f32 = 0.02;

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|&v| v as f64 * v as f64).sum()
}

/// Plain signal-to-noise ratio in dB of `estimate` against `reference`.
pub fn snr_db(reference: &[f32], estimate: &[f32]) -> f64 {
    let n = reference.len().min(estimate.len());
    let error: f64 = reference[..n]
        .iter()
        .zip(&estimate[..n])
        .map(|(&r, &e)| (r as f64 - e as f64).powi(2))
        .sum();
    10.0 * (energy(&reference[..n]) / error.max(1e-30)).log10()
}

/// Scale-invariant signal-to-distortion ratio in dB.
pub fn si_sdr_db(reference: &[f32], estimate: &[f32]) -> f64 {
    let n = reference.len().min(estimate.len());
    let (r, e) = (&reference[..n], &estimate[..n]);
    let dot: f64 = r.iter().zip(e).map(|(&a, &b)| a as f64 * b as f64).sum();
    let alpha = dot / energy(r).max(1e-30);
    let mut target = 0.0f64;
    let mut residual = 0.0f64;
    for (&a, &b) in r.iter().zip(e) {
        let t = alpha * a as f64;
        target += t * t;
        residual += (b as f64 - t).powi(2);
    }
    10.0 * (target.max(1e-30) / residual.max(1e-30)).log10()
}

/// Which 20 ms frames of the clean reference contain speech: those within
/// 40 dB of the loudest frame.
fn active_frames(reference: &[f32], frame: usize) -> Vec<bool> {
    let energies: Vec<f64> = reference.chunks_exact(frame).map(energy).collect();
    let peak = energies.iter().cloned().fold(0.0, f64::max);
    energies.iter().map(|&e| e > peak * 1e-4).collect()
}

/// Level of the active speech in `x`, as RMS over the frames within 40 dB of
/// the loudest one.
pub fn active_level(x: &[f32], sample_rate: u32) -> f64 {
    let frame = ((sample_rate as f32 * FRAME_SECONDS) as usize).max(1);
    let active = active_frames(x, frame);
    let mut total = 0.0f64;
    let mut count = 0usize;
    for (chunk, &on) in x.chunks_exact(frame).zip(&active) {
        if on {
            total += energy(chunk);
            count += frame;
        }
    }
    if count == 0 {
        return 0.0;
    }
    (total / count as f64).sqrt()
}

/// Segmental SNR: the mean of per-frame SNR over active speech frames, each
/// clamped to [-10, 35] dB.
pub fn segmental_snr_db(reference: &[f32], estimate: &[f32], sample_rate: u32) -> f64 {
    let n = reference.len().min(estimate.len());
    let frame = ((sample_rate as f32 * FRAME_SECONDS) as usize).max(1);
    let active = active_frames(&reference[..n], frame);
    let mut total = 0.0f64;
    let mut count = 0usize;
    for ((r, e), &on) in reference[..n]
        .chunks_exact(frame)
        .zip(estimate[..n].chunks_exact(frame))
        .zip(&active)
    {
        if on {
            total += snr_db(r, e).clamp(-10.0, 35.0);
            count += 1;
        }
    }
    if count == 0 {
        f64::NAN
    } else {
        total / count as f64
    }
}

/// How much quieter `processed` is than `noisy` during the pauses of the
/// clean reference, in dB.
pub fn pause_noise_reduction_db(
    reference: &[f32],
    noisy: &[f32],
    processed: &[f32],
    sample_rate: u32,
) -> f64 {
    let n = reference.len().min(noisy.len()).min(processed.len());
    let frame = ((sample_rate as f32 * FRAME_SECONDS) as usize).max(1);
    let active = active_frames(&reference[..n], frame);
    let mut before = 0.0f64;
    let mut after = 0.0f64;
    for ((x, y), &on) in noisy[..n]
        .chunks_exact(frame)
        .zip(processed[..n].chunks_exact(frame))
        .zip(&active)
    {
        if !on {
            before += energy(x);
            after += energy(y);
        }
    }
    if before <= 0.0 {
        return f64::NAN;
    }
    10.0 * (before / after.max(1e-30)).log10()
}

/// The measures reported for one signal against a clean reference.
#[derive(Clone, Copy, Debug)]
pub struct Scores {
    pub snr: f64,
    pub si_sdr: f64,
    pub segmental_snr: f64,
}

impl Scores {
    pub fn measure(reference: &[f32], estimate: &[f32], sample_rate: u32) -> Self {
        Self {
            snr: snr_db(reference, estimate),
            si_sdr: si_sdr_db(reference, estimate),
            segmental_snr: segmental_snr_db(reference, estimate, sample_rate),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(n: usize, amp: f32) -> Vec<f32> {
        (0..n).map(|i| amp * (i as f32 * 0.1).sin()).collect()
    }

    #[test]
    fn snr_of_a_known_error() {
        let clean = tone(16000, 0.5);
        let noisy: Vec<f32> = clean
            .iter()
            .enumerate()
            .map(|(i, &v)| v + if i % 2 == 0 { 0.05 } else { -0.05 })
            .collect();
        // Signal power 0.125, error power 0.0025: 17 dB.
        assert!((snr_db(&clean, &noisy) - 16.99).abs() < 0.05);
        assert!((si_sdr_db(&clean, &noisy) - 16.99).abs() < 0.05);
    }

    #[test]
    fn si_sdr_ignores_gain_but_snr_does_not() {
        let clean = tone(8000, 0.5);
        let quiet: Vec<f32> = clean.iter().map(|&v| 0.5 * v).collect();
        assert!(si_sdr_db(&clean, &quiet) > 100.0);
        assert!((snr_db(&clean, &quiet) - 6.02).abs() < 0.05);
    }

    #[test]
    fn pause_reduction_measures_only_the_pauses() {
        let rate = 16000;
        let mut clean = vec![0.0f32; rate];
        clean[..rate / 2].copy_from_slice(&tone(rate / 2, 0.5));
        let noisy: Vec<f32> = clean.iter().map(|&v| v + 0.01).collect();
        let processed: Vec<f32> = clean.iter().map(|&v| v + 0.001).collect();
        let reduction = pause_noise_reduction_db(&clean, &noisy, &processed, rate as u32);
        assert!((reduction - 20.0).abs() < 0.1, "{reduction}");
        assert!((active_level(&clean, rate as u32) - 0.3535).abs() < 0.01);
    }
}
