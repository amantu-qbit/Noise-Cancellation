//! The adaptive filter: how what a loudspeaker plays comes back into the
//! microphone.
//!
//! The way from one to the other is described by its response up to 160 ms
//! after the direct sound, cut into parts of 10 ms. In the frequency domain
//! each part is one complex factor per bin, and the echo is the sum of the
//! last blocks of the loudspeaker signal, each times the factor of its age.
//!
//! The factors are learned from what is left in the microphone. How much a
//! block may teach is a matter of doubt: every factor carries the variance
//! of its error, and what is not echo in the microphone, somebody talking
//! above all, is noise of known power that the lesson is weighed against.
//! This is a Kalman filter in the frequency domain, after Enzner and Vary,
//! "Frequency-domain adaptive Kalman filter for acoustic echo control in
//! hands-free telephones" (2006). It needs no detector of double talk.
//!
//! Left to itself such a filter can run away. In a bin where the loudspeaker
//! plays next to nothing it learns from noise, and as the doubt about a
//! factor grows with its size, the factor grows without end; a dial tone
//! was enough for that, within minutes. Three things keep it in bounds:
//!
//! - The hard edges of a block spill a little of every loud frequency over
//!   all the others. Bins with nothing else in them hardly teach anything
//!   ([`spilled`]).
//! - Factors that have grown for no reason give themselves away. What is
//!   predicted fills a whole transform, of which only the second half is
//!   compared with the microphone; the first one is wrong by design, but as a
//!   rule about as loud. Growth that nobody hears ends up there. Where the
//!   first half is much louder than the second, the factors fade
//!   ([`Filter::look_back`]).
//! - Should all that not be enough, a part whose factors are larger than any
//!   echo could make them starts again ([`ABSURD`]).

use super::{Bins, Complex, Spectra, STRIDE};
use crate::lanes::Lanes;

/// What a part knows at first about its factors: nothing, but an echo is
/// hardly louder than what was played, and it dies away, by this much from
/// one part to the next.
const DECAY: f32 = 0.63;
/// The power of what is not echo is smoothed over some blocks, because a
/// single one says little about it.
const NEAR_KEEP: f32 = 0.8;
/// Added to that power, about that of white noise at -92 dBFS.
const NEAR_FLOOR: f32 = 4e-12;
/// This much of a loud frequency counts as spilled over into the next bin.
/// It falls with the square of the distance.
const SPILLED: f32 = 0.2;
/// The powers of the two halves of the predictions are means over about ten
/// blocks. From here on the first one is too loud, and at twice that the
/// factors fade as fast as they ever do.
const HALVES_KEEP: f32 = 0.9;
const TOO_LOUD: f32 = 4.0;
/// The mean square of the factors of a part never exceeds this: an echo that
/// is louder than what was played by 20 dB, in one part and at every
/// frequency.
const ABSURD: f32 = 100.0;

/// One part of the response: 10 ms.
#[repr(C, align(64))]
#[derive(Clone, Debug)]
struct Part {
    factor: Complex,
    /// Variance of the error of each factor.
    doubt: Bins,
}

#[derive(Debug)]
pub(super) struct Filter {
    parts: Box<[Part]>,
    /// Mean square of the factors of each part.
    sizes: Box<[f32]>,
    /// Power of what is not echo in the microphone.
    near: Bins,
    /// Power of the predictions in the half of a transform that is wrong by
    /// design, and in the other one.
    wrong: Bins,
    right: Bins,
    /// What is kept of the factors from one block to the next.
    keep: Bins,
    /// How much of its square a factor may change by from block to block.
    change: f32,
    /// The most that a factor may fade by from block to block.
    fade: f32,
    /// The part that is next to be cut to its length.
    turn: usize,
}

/// What the filter expects to hear.
#[repr(C, align(64))]
pub(super) struct Expected {
    pub(super) echo: Complex,
    /// Variance of the error of that.
    doubt: Bins,
}

impl Expected {
    pub(super) const NOTHING: Self = Self {
        echo: Complex::ZERO,
        doubt: [0.0; STRIDE],
    };
}

/// Variance of the error of the factors of a part that has learned nothing.
fn ignorance(part: usize) -> f32 {
    DECAY.powi(part as i32)
}

impl Filter {
    /// A filter of `parts` parts whose factors change by `change` of their
    /// size from block to block, and fade by `fade` if they must.
    pub(super) fn new(parts: usize, change: f32, fade: f32) -> Self {
        let mut filter = Self {
            parts: vec![Part::NEW; parts].into_boxed_slice(),
            sizes: vec![0.0; parts].into_boxed_slice(),
            near: [0.0; STRIDE],
            wrong: [0.0; STRIDE],
            right: [0.0; STRIDE],
            keep: [1.0; STRIDE],
            // Both the factor before and the change of it count.
            change: change * (2.0 - change),
            fade,
            turn: 0,
        };
        filter.reset();
        filter
    }

    pub(super) fn reset(&mut self) {
        for (i, part) in self.parts.iter_mut().enumerate() {
            part.forget(i);
        }
        self.sizes.fill(0.0);
        self.near.fill(0.0);
        self.wrong.fill(0.0);
        self.right.fill(0.0);
        self.keep.fill(1.0);
        self.turn = 0;
    }

    /// The start of the response has moved by so many parts: keep what is
    /// known about the rest.
    pub(super) fn shift(&mut self, by: isize) {
        let len = self.parts.len();
        let distance = by.unsigned_abs().min(len);
        if by > 0 {
            self.parts.rotate_left(distance);
            self.sizes.rotate_left(distance);
        } else {
            self.parts.rotate_right(distance);
            self.sizes.rotate_right(distance);
        }
        let new = if by > 0 {
            len - distance..len
        } else {
            0..distance
        };
        for i in new {
            self.parts[i].forget(i);
            self.sizes[i] = 0.0;
        }
    }

    /// Take over what `other` knows about the bins `from..to`. It may have
    /// fewer parts; what this one knows about the others stays, or is
    /// forgotten if it was `nonsense`.
    pub(super) fn adopt(&mut self, other: &Filter, from: usize, to: usize, nonsense: bool) {
        for (mine, theirs) in self.parts.iter_mut().zip(&other.parts) {
            mine.factor.re[from..to].copy_from_slice(&theirs.factor.re[from..to]);
            mine.factor.im[from..to].copy_from_slice(&theirs.factor.im[from..to]);
            for k in from..to {
                mine.doubt[k] = mine.doubt[k].max(theirs.doubt[k]);
            }
        }
        if nonsense {
            for (i, mine) in self.parts.iter_mut().enumerate().skip(other.parts.len()) {
                mine.factor.re[from..to].fill(0.0);
                mine.factor.im[from..to].fill(0.0);
                // Where there is no echo, this happens as well. To know
                // nothing at all again would do harm then.
                for doubt in &mut mine.doubt[from..to] {
                    *doubt = doubt.min(ignorance(i));
                }
            }
        }
    }

    /// What of the blocks from `delay` on comes back now. Before that the
    /// doubt grows a little: the way may have changed since the last block.
    /// No factor is left with less than the share `open` of its first doubt.
    ///
    /// # Safety
    /// The processor must have the instructions of `S`.
    #[inline(always)]
    pub(super) unsafe fn expect<S: Lanes>(
        &mut self,
        spectra: &Spectra,
        delay: usize,
        open: f32,
        expected: &mut Expected,
    ) {
        let half = S::splat(0.5);
        // Once, and again if there was something absurd to forget.
        for _ in 0..2 {
            *expected = Expected::NOTHING;
            let out_re = expected.echo.re.as_mut_ptr();
            let out_im = expected.echo.im.as_mut_ptr();
            let out_doubt = expected.doubt.as_mut_ptr();
            let mut absurd = false;
            for (i, (part, size)) in self.parts.iter_mut().zip(&mut self.sizes).enumerate() {
                let (played, scale) = spectra.back(delay + i);
                let scale = S::splat(scale);
                // A factor is taken to be as large as itself and its
                // neighbours.
                let own = S::splat(0.5 * self.change);
                let others = S::splat(0.5 * self.change * *size);
                let least = S::splat(open * ignorance(i));
                let mut sum = S::splat(0.0);
                for k in (0..STRIDE).step_by(S::N) {
                    let x_re = S::load_i16(played.re.as_ptr().add(k)).mul(scale);
                    let x_im = S::load_i16(played.im.as_ptr().add(k)).mul(scale);
                    let w_re = S::load(part.factor.re.as_ptr().add(k));
                    let w_im = S::load(part.factor.im.as_ptr().add(k));
                    let y_re = S::load(out_re.add(k));
                    let y_im = S::load(out_im.add(k));
                    w_re.mul_add(x_re, y_re)
                        .sub(w_im.mul(x_im))
                        .store(out_re.add(k));
                    w_re.mul_add(x_im, y_im)
                        .add(w_im.mul(x_re))
                        .store(out_im.add(k));

                    let square = w_im.mul_add(w_im, w_re.mul(w_re));
                    sum = sum.add(square);
                    let at = part.doubt.as_mut_ptr().add(k);
                    let doubt = square.mul_add(own, S::load(at).add(others)).max(least);
                    doubt.store(at);
                    let power = x_im.mul_add(x_im, x_re.mul(x_re));
                    // A block of the microphone is half a block of the
                    // loudspeaker, so half of the power counts.
                    let doubtful = doubt.mul(half).mul_add(power, S::load(out_doubt.add(k)));
                    doubtful.store(out_doubt.add(k));
                }
                *size = sum.sum() * (1.0 / STRIDE as f32);
                if *size > ABSURD || !size.is_finite() {
                    part.forget(i);
                    *size = 0.0;
                    absurd = true;
                }
            }
            if !absurd {
                break;
            }
        }
    }

    /// Decide which factors have to fade. `right` is what was expected,
    /// without the first half of the transform.
    ///
    /// # Safety
    /// The processor must have the instructions of `S`.
    #[inline(always)]
    pub(super) unsafe fn look_back<S: Lanes>(&mut self, expected: &Expected, right: &Complex) {
        let (keep, floor) = (S::splat(HALVES_KEEP), S::splat(NEAR_FLOOR));
        let (limit, fade) = (S::splat(TOO_LOUD), S::splat(self.fade));
        let (none, one) = (S::splat(0.0), S::splat(1.0));
        for k in (0..STRIDE).step_by(S::N) {
            let right_re = S::load(right.re.as_ptr().add(k));
            let right_im = S::load(right.im.as_ptr().add(k));
            let wrong_re = S::load(expected.echo.re.as_ptr().add(k)).sub(right_re);
            let wrong_im = S::load(expected.echo.im.as_ptr().add(k)).sub(right_im);
            let wrong = wrong_im.mul_add(wrong_im, wrong_re.mul(wrong_re));
            let right = right_im.mul_add(right_im, right_re.mul(right_re));
            let wrong = S::load(self.wrong.as_ptr().add(k)).mul_add(keep, wrong);
            let right = S::load(self.right.as_ptr().add(k)).mul_add(keep, right);
            wrong.store(self.wrong.as_mut_ptr().add(k));
            right.store(self.right.as_mut_ptr().add(k));
            let excess = wrong.div(right.mul_add(limit, floor)).sub(one);
            let faded = excess.max(none).min(one).mul(fade);
            one.sub(faded).store(self.keep.as_mut_ptr().add(k));
        }
    }

    /// Learn from what was left after what was expected had been taken out
    /// of the microphone.
    ///
    /// # Safety
    /// The processor must have the instructions of `S`.
    #[inline(always)]
    pub(super) unsafe fn learn<S: Lanes>(
        &mut self,
        spectra: &Spectra,
        delay: usize,
        expected: &Expected,
        left: &Complex,
    ) {
        // The power of what is left, smoothed over three bins. One copy of
        // the first and one after the last stand in for neighbours.
        let mut power = [0.0f32; STRIDE + 32];
        for k in (0..STRIDE).step_by(S::N) {
            let e_re = S::load(left.re.as_ptr().add(k));
            let e_im = S::load(left.im.as_ptr().add(k));
            let square = e_im.mul_add(e_im, e_re.mul(e_re));
            square.store(power.as_mut_ptr().add(k + 16));
        }
        power[15] = power[16];
        let spilled = spilled::<S>(&expected.doubt);
        let mut lesson = Complex::ZERO;
        let mut relief = [0.0f32; STRIDE];
        let (keep, take) = (S::splat(NEAR_KEEP), S::splat(1.0 - NEAR_KEEP));
        let (third, one, half) = (S::splat(1.0 / 3.0), S::splat(1.0), S::splat(0.5));
        for k in (0..STRIDE).step_by(S::N) {
            let at = power.as_ptr().add(k + 16);
            let now = S::load(at.sub(1)).add(S::load(at)).add(S::load(at.add(1)));
            let now = now.mul(third);
            let near = S::load(self.near.as_ptr().add(k));
            let near = near.mul_add(keep, now.mul(take));
            near.store(self.near.as_mut_ptr().add(k));
            let doubt = S::load(expected.doubt.as_ptr().add(k));
            let doubt = doubt.add(S::load(spilled.as_ptr().add(k)));
            let total = doubt.add(near.max(now)).add(S::splat(NEAR_FLOOR));
            let weight = one.div(total);
            let e_re = S::load(left.re.as_ptr().add(k));
            let e_im = S::load(left.im.as_ptr().add(k));
            e_re.mul(weight).store(lesson.re.as_mut_ptr().add(k));
            e_im.mul(weight).store(lesson.im.as_mut_ptr().add(k));
            weight.mul(half).store(relief.as_mut_ptr().add(k));
        }
        for (i, part) in self.parts.iter_mut().enumerate() {
            let (played, scale) = spectra.back(delay + i);
            let scale = S::splat(scale);
            for k in (0..STRIDE).step_by(S::N) {
                let x_re = S::load_i16(played.re.as_ptr().add(k)).mul(scale);
                let x_im = S::load_i16(played.im.as_ptr().add(k)).mul(scale);
                let l_re = S::load(lesson.re.as_ptr().add(k));
                let l_im = S::load(lesson.im.as_ptr().add(k));
                let at = part.doubt.as_mut_ptr().add(k);
                let doubt = S::load(at);
                let (re, im) = (
                    part.factor.re.as_mut_ptr().add(k),
                    part.factor.im.as_mut_ptr().add(k),
                );
                let step_re = x_im.mul_add(l_im, x_re.mul(l_re));
                let step_im = x_re.mul(l_im).sub(x_im.mul(l_re));
                let kept = S::load(self.keep.as_ptr().add(k));
                doubt.mul_add(step_re, S::load(re).mul(kept)).store(re);
                doubt.mul_add(step_im, S::load(im).mul(kept)).store(im);
                let power = x_im.mul_add(x_im, x_re.mul(x_re));
                let share = doubt.mul(power).mul(S::load(relief.as_ptr().add(k)));
                doubt.mul(one.sub(share)).store(at);
            }
        }
    }

    /// The factors of the part whose turn it is. Each is the transform of a
    /// response of 10 ms, but learning does not know that, so one part after
    /// the other is cut to that length.
    pub(super) fn next_to_cut(&mut self) -> &mut Complex {
        self.turn = (self.turn + 1) % self.parts.len();
        &mut self.parts[self.turn].factor
    }
}

/// What the edges of the blocks may have carried over from other bins.
///
/// # Safety
/// The processor must have the instructions of `S`.
#[inline(always)]
unsafe fn spilled<S: Lanes>(doubt: &Bins) -> Bins {
    // The largest within 1, 3, 7, ... 127 bins on either side. There is
    // nothing beyond the ends.
    const FURTHEST: usize = 64;
    let mut largest = [0.0f32; STRIDE + 2 * FURTHEST];
    largest[FURTHEST..][..STRIDE].copy_from_slice(doubt);
    let mut out = [0.0f32; STRIDE];
    let (mut distance, mut share) = (1, SPILLED);
    while distance <= FURTHEST {
        let mut wider = [0.0f32; STRIDE + 2 * FURTHEST];
        for k in (0..STRIDE).step_by(S::N) {
            let at = largest.as_ptr().add(FURTHEST + k);
            let sides = S::load(at.sub(distance)).max(S::load(at.add(distance)));
            let all = sides.max(S::load(at));
            all.store(wider.as_mut_ptr().add(FURTHEST + k));
            let out = out.as_mut_ptr().add(k);
            all.mul(S::splat(share)).max(S::load(out)).store(out);
        }
        largest = wider;
        distance *= 2;
        share *= 0.25;
    }
    out
}

impl Part {
    const NEW: Self = Self {
        factor: Complex::ZERO,
        doubt: [0.0; STRIDE],
    };

    /// Start again as part number `index`.
    fn forget(&mut self, index: usize) {
        self.factor = Complex::ZERO;
        self.doubt = [ignorance(index); STRIDE];
    }
}

#[cfg(test)]
impl Filter {
    /// Put `value` in the place of some factors.
    pub(super) fn poison(
        &mut self,
        parts: std::ops::Range<usize>,
        bins: std::ops::Range<usize>,
        value: f32,
    ) {
        for part in self.parts.iter_mut().skip(parts.start).take(parts.len()) {
            part.factor.re[bins.clone()].fill(value);
        }
    }

    /// The largest number in any factor.
    pub(super) fn largest(&self) -> f32 {
        let parts = self.parts.iter().map(|part| &part.factor);
        let numbers = parts.flat_map(|factor| factor.re.iter().chain(&factor.im));
        numbers.fold(
            0.0,
            |largest, x| {
                if x.abs() <= largest {
                    largest
                } else {
                    x.abs()
                }
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loud_frequency_counts_in_the_bins_around_it() {
        for loud in [0, 24, 100, STRIDE - 1] {
            let mut doubt = [0.0; STRIDE];
            doubt[loud] = 1.0;
            // SAFETY: four lanes work on every processor.
            let spilled = unsafe { spilled::<crate::simd::V4>(&doubt) };
            for (k, &share) in spilled.iter().enumerate().filter(|(k, _)| *k != loud) {
                let distance = k.abs_diff(loud) as f32;
                let right = SPILLED / (distance * distance);
                let (from, to) = if distance < 128.0 {
                    (0.99, 4.0)
                } else {
                    (0.0, 0.0)
                };
                assert!(
                    (from * right..=to * right).contains(&share),
                    "{share} at a distance of {distance}"
                );
            }
        }
    }
}
