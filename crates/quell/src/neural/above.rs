//! The spectrum above 8 kHz, which the network does not read.
//!
//! It is lowered in eight bands. A small network of its own says by how
//! much, from the levels of these bands and from what the large one knows
//! about its highest bands.

use super::kernels::apply;
use super::{recall, sigmoid, Weights, BINS, DIM, INPUT_SCALE, SILENCE};
use crate::lanes::Lanes;

pub(super) const BANDS: usize = 8;
/// Frequencies each band covers, 50 Hz apart. The last one also decides
/// about everything above 24 kHz.
const WIDTHS: [usize; BANDS] = [20, 20, 30, 30, 40, 50, 50, 80];
/// How many bands of the large network it looks at.
pub(super) const READS: usize = 8;
/// Numbers it is told: those bands, and the levels in this frame and the
/// last.
pub(super) const INPUTS: usize = READS * DIM + 2 * BANDS;

/// What a stream above 16 kHz carries from frame to frame in addition.
#[derive(Debug)]
pub(super) struct Above {
    /// Real, then imaginary parts of the last frame.
    late: Box<[f32]>,
    memory: [f32; DIM],
    /// The levels in the last frame.
    levels: [f32; BANDS],
}

impl Above {
    /// `None` if a spectrum of `bins` does not go beyond 8 kHz.
    pub(super) fn new(bins: usize) -> Option<Self> {
        (bins > BINS + 1).then(|| Self {
            late: vec![0.0; 2 * (bins - BINS - 1)].into_boxed_slice(),
            memory: [0.0; DIM],
            levels: [0.0; BANDS],
        })
    }

    pub(super) fn reset(&mut self) {
        self.forget_audio();
        self.forget();
    }

    /// Forget what the network has learned about the stream.
    pub(super) fn forget(&mut self) {
        self.memory = [0.0; DIM];
    }

    pub(super) fn forget_audio(&mut self) {
        self.late.fill(0.0);
        self.levels = [0.0; BANDS];
    }

    /// Decide how much of each band in the last frame is speech. `known`
    /// holds the numbers of the highest bands of the large network, `level`
    /// is what it divides magnitudes by.
    ///
    /// # Safety
    /// The processor must have the instructions of `S`.
    #[inline(always)]
    pub(super) unsafe fn gains<S: Lanes>(
        &mut self,
        weights: &Weights,
        re: &[f32],
        im: &[f32],
        known: &[f32; READS * DIM],
        level: f32,
    ) -> [f32; BANDS] {
        let mut input = [0.0f32; INPUTS];
        let (bands, levels) = input.split_at_mut(READS * DIM);
        let (now, last) = levels.split_at_mut(BANDS);
        bands.copy_from_slice(known);
        last.copy_from_slice(&self.levels);
        let mut from = 0;
        for (level, width) in now.iter_mut().zip(WIDTHS) {
            // A band beyond half the sample rate is empty.
            let to = (from + width).min(re.len());
            let power = crate::spectral::sum_by(&re[from..to], &im[from..to], |a, b| a * a + b * b);
            *level = power / (to - from).max(1) as f32;
            from = to;
        }
        let scale = 1.0 / level;
        for level in now.iter_mut() {
            *level = (*level * INPUT_SCALE + SILENCE).sqrt().sqrt().sqrt() * scale;
        }
        self.levels.copy_from_slice(now);

        let mut told = [0.0f32; 3 * DIM];
        let (matrix, bias) = (weights.above(), weights.above_bias());
        apply::<S>(&input, 3 * DIM, matrix, bias, told.as_mut_ptr());
        let mut x = [0.0f32; DIM];
        let (forget, reset) = (weights.above_forget(), weights.above_reset());
        let memory = self.memory.as_mut_ptr();
        recall::<S>(told.as_ptr(), forget, reset, memory, x.as_mut_ptr());
        let mut out = [0.0f32; 16];
        let (matrix, bias) = (weights.above_out(), weights.above_out_bias());
        apply::<S>(&x, 16, matrix, bias, out.as_mut_ptr());
        std::array::from_fn(|band| sigmoid(out[band]))
    }

    /// Replace a frame with the one before it, lowered by `gains`.
    #[inline(always)]
    pub(super) fn filter(&mut self, re: &mut [f32], im: &mut [f32], gains: &[f32; BANDS]) {
        let bins = re.len();
        let (late_re, late_im) = self.late.split_at_mut(bins);
        assert!(late_re.len() == bins && late_im.len() == bins && im.len() == bins);
        let mut from = 0;
        for band in 0..BANDS {
            let to = if band + 1 < BANDS {
                (from + WIDTHS[band]).min(bins)
            } else {
                bins
            };
            for k in from..to {
                let (now_re, now_im) = (re[k], im[k]);
                re[k] = late_re[k] * gains[band];
                im[k] = late_im[k] * gains[band];
                late_re[k] = now_re;
                late_im[k] = now_im;
            }
            from = to;
        }
    }
}
