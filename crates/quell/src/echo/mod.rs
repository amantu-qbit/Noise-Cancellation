//! Takes out of a microphone what a loudspeaker next to it plays.
//!
//! What the far side of a call says comes out of a loudspeaker, crosses the
//! room and enters the microphone, and unless something is done about it the
//! far side hears itself, late. The signal that goes to the loudspeaker is
//! known. For every 10 ms of it and of the microphone this module
//!
//! 1. finds out how long ago was played what the microphone hears now
//!    ([`delay`]);
//! 2. predicts the echo with a filter that has learned the way through the
//!    loudspeaker and the room, and subtracts it ([`filter`]).
//!
//! There are two filters. One learns slowly and arrives at a precise
//! picture, the other one forgets quickly, so it is the first to be right
//! again after somebody has moved. Whichever predicts better is used, and
//! the slow one takes over what the quick one knows when that is clearly
//! ahead. How much of the prediction is subtracted depends on how well the
//! predictions before have matched, all of which were made before the sound
//! they were compared with had arrived. So a filter that has learned nothing
//! yet, or nonsense, does no harm.
//!
//! What a linear filter cannot predict is left: the rattle of a small
//! loudspeaker, the end of a long reverberation, the first moments after a
//! change. The suppressors take care of that, with the prediction and the
//! signal of the loudspeaker as hints ([`Hints`]). The network has learned
//! what to do with them, for the statistical model see [`residual`].
//!
//! Somebody who wears headphones has no echo, and then the hints do harm: the
//! network takes pieces of the voice for what is left of one whenever
//! something is played. So they are given only while the predictions come true
//! ([`EchoCanceller::finds_echo`]). Until they do, hardly anything is
//! subtracted either.
//!
//! The filters work up to 8 kHz. All spectra are of the last 20 ms, or
//! slightly more (see [`crate::stft`]), where a block of the microphone only
//! fills the second half: a product of such spectra is a filter whose output
//! is right in that half ("overlap-save"). What is wrong in it, or must be
//! zero, is removed with the smallest transform that holds 8 kHz
//! ([`Plan::low`]), whatever the sample rate of the stream.

mod delay;
mod filter;
mod residual;

use crate::fft::RealFft;
use crate::lanes::Lanes;
use crate::neural::Kernel;
use crate::simd::V4;
use crate::stft::{sane, Plan, LOW_BINS};
use delay::Search;
use filter::{Expected, Filter};
pub(crate) use residual::{Residual, Through};
use std::ops::Range;
use std::sync::Arc;

/// Bins the filters work on: 0 to 8 kHz, in whole registers of any size.
pub const BINS: usize = LOW_BINS;
const STRIDE: usize = BINS.next_multiple_of(16);
/// Parts of 10 ms that the two filters have.
const SLOW_PARTS: usize = 16;
const QUICK_PARTS: usize = 8;
/// How much of its size a factor may change by from one block to the next.
const SLOW_CHANGE: f32 = 0.0005;
const QUICK_CHANGE: f32 = 0.01;
/// How much of its size it loses at the most if it has grown for no reason.
const SLOW_FADE: f32 = 0.002;
const QUICK_FADE: f32 = 0.01;
/// Delays that are looked at, in blocks, and the blocks that are kept.
const LAGS: usize = 128;
const SLOTS: usize = LAGS + SLOW_PARTS;
/// Mean power per bin below which the loudspeaker counts as silent: that of
/// white noise at -90 dBFS, a little more than rounding to 16 bits makes.
const SILENCE: f32 = 1e-11;

/// No sample of a microphone that is turned off is larger, -120 dBFS.
const OFF: f32 = 1e-6;

/// The bands the filters are compared in: 100 to 200 Hz wide at the bottom,
/// up to 1.3 kHz at the top.
const EDGES: [usize; ZONES + 1] = [
    1, 4, 7, 10, 14, 18, 23, 29, 36, 44, 53, 64, 77, 93, 112, 135, 161,
];
const ZONES: usize = 16;
/// Of the evidence for the quick filter this much is kept per block. It is
/// counted in units of log-likelihood; one block of a band adds at most half
/// of its bins, and at [`CONVINCED`] the slow filter gives in.
const EVIDENCE_KEEP: f32 = 0.9;
const CONVINCED: f32 = 6.0;
/// A prediction that leaves less than this share of the power is right.
const RIGHT: f32 = 0.25;
/// Trust rests on about the last 200 ms.
const TRUST_KEEP: f32 = 0.95;
/// Matches that must be missing in the count before trust is complete.
const DOUBT: f32 = 0.3;
/// From here on a prediction counts as fully trusted.
const TRUSTED: f32 = 0.92;
/// Whether there is an echo at all shows in the trust in all zones. Its mean
/// is followed over 0.6 s upwards, and over 3 s downwards, because somebody
/// who talks on this side makes it fall for a while. Below the first of these
/// values there is no echo, and above the second there is one again. Chance
/// alone makes 0.2, and an echo 0.6 to 1.
const GONE: f32 = 0.4;
const THERE: f32 = 0.55;
const FOUND_UP: f32 = 1.0 / 60.0;
const FOUND_DOWN: f32 = 1.0 / 300.0;
const CHANCE: f32 = 0.2;
/// An echo that is only expected counts for less than one that was found, so
/// that it takes 2.5 s and not 4 to notice that somebody wears headphones.
const LIKELY: f32 = 0.7;
/// Only blocks tell something about that in which the loudspeaker is louder
/// than this, about noise at -50 dBFS, and than this share of the loudest
/// block, which is forgotten by 1.5 dB in 10 s. While the far side is silent
/// its noise may go on, and that is no echo that anybody could find.
const PLAYS: f32 = 7.5e-6;
const USUAL: f32 = 0.005;
const FORGET: f32 = 1.0 - 1.0 / 3000.0;
/// Headphones leak a little, and the filters find that. But nobody can hear
/// what they leave of it if even the loudest echo of the last second is softer
/// than the first of these, about noise at -44 dBFS, and than this share of
/// the loudest block of the microphone: 27 dB below the voice next to it. Such
/// an echo counts as none.
const FAINT: f32 = 3e-5;
const BESIDE: f32 = 0.002;
const PASSES: f32 = 1.0 - 1.0 / 100.0;
/// Where nothing comes back, the filters are soon certain that nothing ever
/// will. If somebody then pulled out the headphones, it would take them up to
/// twelve seconds to learn the echo. So they keep this share of their first
/// doubt while there seems to be none.
const OPEN: f32 = 0.01;
/// A filter with doubts learns from a voice as well if that happens to sound
/// like what is played, and then takes pieces out of it. So while there seems
/// to be no echo, nothing is subtracted unless the mean trust is above
/// [`GONE`], and all that was predicted only from this value on.
const SURE: f32 = 0.8;
/// Added to powers that something is divided by.
const TINY: f32 = 4e-12;

type Bins = [f32; STRIDE];

/// A spectrum up to 8 kHz.
#[repr(C, align(64))]
#[derive(Clone, Debug)]
struct Complex {
    re: Bins,
    im: Bins,
}

impl Complex {
    const ZERO: Self = Self {
        re: [0.0; STRIDE],
        im: [0.0; STRIDE],
    };

    fn power(&self, from: usize, to: usize) -> f32 {
        let mut sum = 0.0;
        for k in from..to {
            sum += self.re[k] * self.re[k] + self.im[k] * self.im[k];
        }
        sum
    }
}

/// The same in half the memory: whole numbers, `scale` times too large. What
/// is lost lies 98 dB below the loudest bin.
#[repr(C, align(64))]
#[derive(Clone, Debug)]
struct Packed {
    re: [i16; STRIDE],
    im: [i16; STRIDE],
}

impl Packed {
    const ZERO: Self = Self {
        re: [0; STRIDE],
        im: [0; STRIDE],
    };
}

/// The spectra of the last blocks of the loudspeaker signal, more than a
/// second of them.
#[derive(Debug)]
struct Spectra {
    slots: Box<[Packed]>,
    scales: [f32; SLOTS],
    newest: usize,
}

impl Spectra {
    /// The block `age` blocks before the newest one, and what its numbers
    /// have to be multiplied by.
    #[inline(always)]
    fn back(&self, age: usize) -> (&Packed, f32) {
        let slot = (self.newest + age) % SLOTS;
        (&self.slots[slot], self.scales[slot])
    }

    /// The same as it was.
    #[inline(always)]
    fn unpacked(&self, age: usize) -> Complex {
        let (packed, scale) = self.back(age);
        let mut out = Complex::ZERO;
        for (out, &x) in out.re.iter_mut().zip(&packed.re) {
            *out = scale * x as f32;
        }
        for (out, &x) in out.im.iter_mut().zip(&packed.im) {
            *out = scale * x as f32;
        }
        out
    }

    /// A new block, instead of the oldest one.
    #[inline(always)]
    fn push(&mut self, re: &[f32], im: &[f32]) {
        self.newest = (self.newest + SLOTS - 1) % SLOTS;
        let slot = &mut self.slots[self.newest];
        let mut largest = 0.0f32;
        for (&re, &im) in re.iter().zip(im) {
            largest = largest.max(re.abs()).max(im.abs());
        }
        if largest <= 0.0 {
            *slot = Packed::ZERO;
            self.scales[self.newest] = 0.0;
            return;
        }
        // 1.5 * 2^23: adding and subtracting it rounds to a whole number.
        const ROUND: f32 = 12_582_912.0;
        let whole = |x: f32| {
            let x = x * (32767.0 / largest) + ROUND - ROUND;
            // SAFETY: none is larger than 32767.
            unsafe { x.to_int_unchecked::<i32>() as i16 }
        };
        for (out, &x) in slot.re.iter_mut().zip(re) {
            *out = whole(x);
        }
        for (out, &x) in slot.im.iter_mut().zip(im) {
            *out = whole(x);
        }
        self.scales[self.newest] = largest / 32767.0;
    }
}

/// What the suppressors may know about the echo in a block: its power as far
/// as it was predicted, and that of the loudspeaker signal it stems from.
/// Both are of windows that end with the block.
#[derive(Clone, Debug)]
pub(crate) struct Hints {
    pub(crate) echo: Bins,
    pub(crate) played: Bins,
}

impl Hints {
    pub(crate) const NONE: Self = Self {
        echo: [0.0; STRIDE],
        played: [0.0; STRIDE],
    };
}

#[derive(Debug)]
pub(crate) struct EchoCanceller {
    plan: Arc<Plan>,
    kernel: Kernel,
    /// Bins the filters work on: up to 8 kHz, or half the sample rate.
    bins: usize,
    /// The samples of the loudspeaker that belong to the next block as well.
    before: Box<[f32]>,
    /// The same for the microphone. Empty where the lower bins have no
    /// transform of their own, because then a block can be taken alone.
    before_heard: Box<[f32]>,
    spectra: Spectra,
    /// Blocks in a row in which the loudspeaker was silent, up to [`SLOTS`].
    silent: usize,
    /// Whether what is played during the next block is known already.
    told: bool,
    search: Search,
    /// The filters begin this many blocks ago, and so many at first.
    start: usize,
    first_start: usize,
    /// How many blocks the echo has just turned out to come before the
    /// signal that it stems from.
    ahead: usize,
    slow: Filter,
    quick: Filter,
    /// For the quick filter, against the slow one, in every zone.
    evidence: [f32; ZONES],
    /// Where the slow filter is about to take over what the quick one knows,
    /// and whether what it knew itself was nonsense.
    convinced: [Option<bool>; ZONES],
    /// Sums of how the predictions matched what came, and of their own power.
    matched: [f32; ZONES],
    predicted: [f32; ZONES],
    /// The power of the loudest blocks of late: of what was played, of what
    /// was heard, and of the echo in it.
    loudest_played: f32,
    loudest_heard: f32,
    loudest_echo: f32,
    /// How far the predictions could be trusted of late, and whether that
    /// means that there is an echo.
    found: f32,
    there: bool,
}

/// What there is to do with a block of 10 ms.
pub(crate) enum Task<'a> {
    /// The loudspeaker plays this during the next block of the microphone.
    Listen(&'a [f32]),
    /// Take the echo out of `heard`.
    Cancel {
        heard: &'a [f32],
        out: &'a mut [f32],
        hints: &'a mut Hints,
    },
}

/// Memory that a block is worked on in.
struct Workspace<'a> {
    /// The whole spectrum of a block.
    re: &'a mut [f32],
    im: &'a mut [f32],
    /// A block, and what the transform borrows.
    time: &'a mut [f32],
    transform: &'a mut [f32],
}

impl EchoCanceller {
    pub(crate) fn new(plan: Arc<Plan>, kernel: Kernel) -> Self {
        let beyond = plan.transform_size() - plan.hop();
        // The last bin of a transform is a special one: it cannot tell sine
        // from cosine. That does not matter where nothing is above it.
        let low = plan.low().0;
        let above = low.len() < plan.transform_size();
        Self {
            bins: (low.bins() - above as usize).min(BINS),
            before: vec![0.0; beyond].into_boxed_slice(),
            before_heard: vec![0.0; if above { beyond } else { 0 }].into_boxed_slice(),
            spectra: Spectra {
                slots: vec![Packed::ZERO; SLOTS].into_boxed_slice(),
                scales: [0.0; SLOTS],
                newest: 0,
            },
            silent: SLOTS,
            told: false,
            search: Search::new(),
            start: 0,
            first_start: 0,
            ahead: 0,
            slow: Filter::new(SLOW_PARTS, SLOW_CHANGE, SLOW_FADE),
            quick: Filter::new(QUICK_PARTS, QUICK_CHANGE, QUICK_FADE),
            evidence: [0.0; ZONES],
            convinced: [None; ZONES],
            matched: [0.0; ZONES],
            predicted: [0.0; ZONES],
            loudest_played: 0.0,
            loudest_heard: 0.0,
            loudest_echo: 0.0,
            found: LIKELY,
            there: true,
            plan,
            kernel,
        }
    }

    pub(crate) fn set_kernel(&mut self, kernel: Kernel) {
        self.kernel = kernel;
    }

    /// Before the first block: expect no echo of the last `blocks` blocks of
    /// the loudspeaker, because the microphone is held back.
    pub(crate) fn expect_after(&mut self, blocks: usize) {
        // As always, leave a little room.
        self.first_start = blocks.saturating_sub(1);
        self.start = self.first_start;
    }

    /// How many blocks the echo comes before the signal that it stems from,
    /// if the last block has made that clear, and 0 otherwise.
    pub(crate) fn ahead(&self) -> usize {
        self.ahead
    }

    /// Take it for granted that there is an echo, or that there is none, until
    /// what is heard shows otherwise. If nothing is said, there is one.
    pub(crate) fn expect(&mut self, there: bool) {
        self.there = there;
        self.found = if there { LIKELY } else { CHANCE };
        self.loudest_played = 0.0;
        self.loudest_heard = 0.0;
        self.loudest_echo = 0.0;
    }

    /// Whether the microphone hears what is played.
    pub(crate) fn finds_echo(&self) -> bool {
        self.there
    }

    /// Forget everything about the stream.
    pub(crate) fn reset(&mut self) {
        self.told = false;
        self.forget_audio();
        self.search.reset();
        self.start = self.first_start;
        self.slow.reset();
        self.quick.reset();
        self.evidence = [0.0; ZONES];
        self.matched = [0.0; ZONES];
        self.predicted = [0.0; ZONES];
        self.expect(true);
    }

    /// Forget what was played, but not what was learned from it. Only what
    /// is played during the next block stays, if that is known already.
    pub(crate) fn forget_audio(&mut self) {
        let keep = self.told && self.silent == 0;
        for (i, slot) in self.spectra.slots.iter_mut().enumerate() {
            if !(keep && i == self.spectra.newest) {
                *slot = Packed::ZERO;
            }
        }
        self.search.forget_audio(keep);
        self.before_heard.fill(0.0);
        if !keep {
            self.before.fill(0.0);
            self.silent = SLOTS;
        }
    }

    /// Do a piece of work. `re` and `im` hold as many floats as the plan has
    /// bins, `scratch` as many as it asks for; what is in them does not
    /// matter. Returns whether there was anything that could have caused an
    /// echo in the block; if not, it comes out as it was, and the hints are
    /// not touched.
    pub(crate) fn process(
        &mut self,
        task: Task<'_>,
        re: &mut [f32],
        im: &mut [f32],
        scratch: &mut [f32],
    ) -> bool {
        let (time, transform) = scratch.split_at_mut(self.plan.transform_size());
        let work = Workspace {
            re,
            im,
            time,
            transform,
        };
        match self.kernel {
            Kernel::Base => self.process_base(task, work),
            #[cfg(target_arch = "x86_64")]
            // SAFETY: this variant is only chosen on processors with AVX2
            // and FMA.
            Kernel::Avx2 => unsafe { self.process_avx2(task, work) },
            #[cfg(target_arch = "x86_64")]
            // SAFETY: this variant is only chosen on processors with AVX-512.
            Kernel::Avx512 => unsafe { self.process_avx512(task, work) },
        }
    }

    #[inline(never)]
    fn process_base(&mut self, task: Task<'_>, work: Workspace<'_>) -> bool {
        // SAFETY: four lanes work on every processor.
        unsafe { self.run::<V4>(task, work) }
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn process_avx2(&mut self, task: Task<'_>, work: Workspace<'_>) -> bool {
        self.run::<crate::lanes::V8>(task, work)
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx512f,avx2,fma")]
    unsafe fn process_avx512(&mut self, task: Task<'_>, work: Workspace<'_>) -> bool {
        self.run::<crate::lanes::V16>(task, work)
    }

    /// # Safety
    /// The processor must have the instructions of `S`.
    #[inline(always)]
    unsafe fn run<S: Transform>(&mut self, task: Task<'_>, mut work: Workspace<'_>) -> bool {
        let (played, cancel) = match task {
            Task::Listen(played) => (Some(played), None),
            Task::Cancel { heard, out, hints } => {
                assert!(heard.len() == self.plan.hop() && out.len() == heard.len());
                // Nobody has said what is played: nothing, then.
                (
                    (!self.told).then_some([].as_slice()),
                    Some((heard, out, hints)),
                )
            }
        };
        if let Some(played) = played {
            self.listen::<S>(played, &mut work);
        }
        self.told = cancel.is_none();
        match cancel {
            Some((heard, out, hints)) => self.cancel::<S>(heard, out, hints, &mut work),
            None => false,
        }
    }

    /// Take the echo out of a block of the microphone.
    #[inline(always)]
    unsafe fn cancel<S: Transform>(
        &mut self,
        heard: &[f32],
        out: &mut [f32],
        hints: &mut Hints,
        work: &mut Workspace<'_>,
    ) -> bool {
        out.copy_from_slice(heard);
        self.ahead = 0;
        // A microphone that has been turned off hears no echo either, and
        // the filters must not take that for a change of the room.
        if self.silent == SLOTS || heard.iter().all(|x| x.abs() <= OFF) {
            if !self.before_heard.is_empty() {
                append(&mut self.before_heard, heard, work.time);
            }
            self.search.skip();
            return false;
        }
        let mut now = Complex::ZERO;
        self.spectrum_of_block::<S>(heard, &mut now, work);
        if let Some(lag) = self.search.step::<S>(&now.re, &now.im, self.start) {
            self.ahead = lag.min(0).unsigned_abs();
            // Leave a little room before the strongest sound.
            let start = (lag - 1).max(0) as usize;
            let by = start as isize - self.start as isize;
            self.slow.shift(by);
            self.quick.shift(by);
            self.start = start;
        }
        if self.silent >= self.start + SLOW_PARTS {
            return false;
        }

        // Predict, and see what is left.
        let mut expected = [Expected::NOTHING, Expected::NOTHING];
        let mut left = [Complex::ZERO, Complex::ZERO];
        let open = if self.there { 0.0 } else { OPEN };
        for (i, filter) in [&mut self.slow, &mut self.quick].into_iter().enumerate() {
            filter.expect::<S>(&self.spectra, self.start, open, &mut expected[i]);
        }
        let (low, hop) = self.plan.low();
        for (i, filter) in [&mut self.slow, &mut self.quick].into_iter().enumerate() {
            // Of what was predicted only the last block is right.
            let left = &mut left[i];
            *left = expected[i].echo.clone();
            clear::<S>(low, left, 0..low.len() - hop, work);
            filter.look_back::<S>(&expected[i], left);
            for (left, &now) in left.re.iter_mut().zip(&now.re) {
                *left = now - *left;
            }
            for (left, &now) in left.im.iter_mut().zip(&now.im) {
                *left = now - *left;
            }
        }

        // Take the better prediction in every zone, as far as it is trusted.
        let quick = self.compare(&now, &left);
        let mut echo = Complex::ZERO;
        let mut trust = [0.0; ZONES];
        for zone in 0..ZONES {
            let (from, to) = self.zone(zone);
            let i = quick[zone] as usize;
            echo.re[from..to].copy_from_slice(&expected[i].echo.re[from..to]);
            echo.im[from..to].copy_from_slice(&expected[i].echo.im[from..to]);
            trust[zone] = self.trust(zone, &now, &left[i], from, to);
        }
        // At 8 kHz there are fewer zones.
        let zones = EDGES[..ZONES].iter().filter(|&&edge| edge < self.bins);
        let mean = trust.iter().sum::<f32>() / zones.count() as f32;
        let share = if self.there {
            1.0
        } else {
            ((mean - GONE) / (SURE - GONE)).max(0.0).min(1.0)
        };
        scale(&mut echo, &trust);
        self.samples_of::<S>(&echo, work);
        for (out, &echo) in out.iter_mut().zip(&work.time[self.before.len()..]) {
            *out -= share * echo;
        }
        windowed_power::<S>(&echo, &mut hints.echo);
        windowed_power::<S>(&self.spectra.unpacked(self.start + 1), &mut hints.played);
        for k in self.bins..BINS {
            hints.echo[k] = hints.echo[self.bins - 1];
            hints.played[k] = hints.played[self.bins - 1];
        }
        self.look_for_echo(mean, now.power(1, self.bins), hints);

        // Learn from what was left.
        for (i, filter) in [&mut self.slow, &mut self.quick].into_iter().enumerate() {
            filter.learn::<S>(&self.spectra, self.start, &expected[i], &left[i]);
        }
        for zone in 0..ZONES {
            if let Some(nonsense) = self.convinced[zone].take() {
                let (from, to) = self.zone(zone);
                self.slow.adopt(&self.quick, from, to, nonsense);
            }
        }
        // One part of each filter is cut to its length per block.
        let (low, hop) = self.plan.low();
        for filter in [&mut self.slow, &mut self.quick] {
            let factor = filter.next_to_cut();
            clear::<S>(low, factor, hop..low.len(), work);
            factor.re[0] = 0.0;
        }
        true
    }

    /// Take in a block of the loudspeaker signal. An empty one is silence.
    #[inline(always)]
    unsafe fn listen<S: Transform>(&mut self, played: &[f32], work: &mut Workspace<'_>) {
        if played.is_empty() && self.silent == SLOTS {
            return;
        }
        append(&mut self.before, played, work.time);
        S::forward(self.plan.transform(), work);
        let bins = self.bins;
        let mut power = 0.0;
        for k in 1..bins {
            power += work.re[k] * work.re[k] + work.im[k] * work.im[k];
        }
        let silent = power < SILENCE * bins as f32;
        if silent && self.silent == SLOTS {
            return;
        }
        if silent {
            const NOTHING: &[f32] = &[0.0; BINS];
            self.spectra.push(&[], &[]);
            self.search.listen(NOTHING, NOTHING);
            self.silent += 1;
            return;
        }
        self.silent = 0;
        // A constant offset is no sound.
        work.re[0] = 0.0;
        self.spectra.push(&work.re[..bins], &work.im[..bins]);
        self.search.listen(work.re, work.im);
    }

    /// The spectrum of a block that is alone: nothing comes before it.
    #[inline(always)]
    unsafe fn spectrum_of_block<S: Transform>(
        &mut self,
        block: &[f32],
        out: &mut Complex,
        work: &mut Workspace<'_>,
    ) {
        if self.before_heard.is_empty() {
            let beyond = self.before.len();
            append(&mut [], block, &mut work.time[beyond..]);
            work.time[..beyond].fill(0.0);
        } else {
            append(&mut self.before_heard, block, work.time);
        }
        S::forward(self.plan.transform(), work);
        out.re[..self.bins].copy_from_slice(&work.re[..self.bins]);
        out.im[..self.bins].copy_from_slice(&work.im[..self.bins]);
        if !self.before_heard.is_empty() {
            // Cut it out in the same way as the predictions: the edges look
            // slightly different where there is nothing above 8 kHz.
            let (low, hop) = self.plan.low();
            clear::<S>(low, out, 0..low.len() - hop, work);
        }
    }

    /// The samples behind a spectrum, of which only the last block is right.
    #[inline(always)]
    unsafe fn samples_of<S: Transform>(&self, spectrum: &Complex, work: &mut Workspace<'_>) {
        let bins = self.bins;
        work.re[bins..].fill(0.0);
        work.im[bins..].fill(0.0);
        let scale = self.plan.hop() as f32;
        for k in 0..bins {
            work.re[k] = spectrum.re[k] * scale;
            work.im[k] = spectrum.im[k] * scale;
        }
        S::inverse(self.plan.transform(), work);
    }

    /// The bins of a zone, none if it lies above half the sample rate.
    fn zone(&self, zone: usize) -> (usize, usize) {
        let [from, to] = [EDGES[zone], EDGES[zone + 1]].map(|edge| edge.min(self.bins));
        (from, to)
    }

    /// Whether the quick filter predicts better than the slow one, for every
    /// zone, by what they leave of `now`. Where that is beyond doubt the slow
    /// one takes over what the quick one knows.
    fn compare(&mut self, now: &Complex, left: &[Complex; 2]) -> [bool; ZONES] {
        let mut quick = [false; ZONES];
        for zone in 0..ZONES {
            let (from, to) = self.zone(zone);
            let width = (to - from) as f32;
            let slow_left = left[0].power(from, to) + TINY;
            let quick_left = left[1].power(from, to) + TINY;
            let gain = (slow_left / quick_left).ln().max(-0.5).min(0.5) * width;
            let mut evidence = (EVIDENCE_KEEP * self.evidence[zone] + gain).max(-CONVINCED);
            // Who makes a zone louder that the other one gets right is
            // talking nonsense, whatever the evidence from before. That
            // happens to a filter that knows only a few tones when another
            // one is played.
            let heard = now.power(from, to) + TINY;
            if slow_left > heard && quick_left < RIGHT * heard {
                evidence = evidence.max(TINY);
            } else if quick_left > heard && slow_left < RIGHT * heard {
                evidence = evidence.min(0.0);
            }
            self.evidence[zone] = evidence;
            quick[zone] = evidence > 0.0;
            if evidence > CONVINCED {
                // Not at once: what the slow filter expected of this block
                // does not go with other factors.
                self.convinced[zone] = Some(slow_left > 2.0 * heard);
                self.evidence[zone] = 0.0;
            }
        }
        quick
    }

    /// How much of the prediction for a zone is to be believed: the factor
    /// that would have made the last ones match best what came. `left` is what
    /// the prediction leaves of `now`.
    fn trust(&mut self, zone: usize, now: &Complex, left: &Complex, from: usize, to: usize) -> f32 {
        let (mut matched, mut predicted) = (0.0, 0.0);
        for k in from..to {
            let (re, im) = (now.re[k] - left.re[k], now.im[k] - left.im[k]);
            matched += now.re[k] * re + now.im[k] * im;
            predicted += re * re + im * im;
        }
        // Somebody who talks louder than the echo says little about it.
        let weight = 1.0 / (left.power(from, to) + predicted + TINY);
        self.matched[zone] = TRUST_KEEP * self.matched[zone] + weight * matched;
        self.predicted[zone] = TRUST_KEEP * self.predicted[zone] + weight * predicted;
        let factor = self.matched[zone] / (self.predicted[zone] + DOUBT);
        // An echo can be louder than all that is heard, if somebody's voice
        // happens to be the opposite of it, but not twice as strong. A filter
        // that makes it so has met with a sound that it did not know yet.
        let possible = 2.0 * (now.power(from, to) + TINY) / (predicted + TINY);
        (factor / TRUSTED)
            .max(0.0)
            .min(1.0)
            .min(possible * possible)
    }

    /// Settle whether there is an echo at all, with the mean `trust` in what
    /// was predicted for a block, the power that was `heard` in it, and what
    /// is known about the echo.
    fn look_for_echo(&mut self, trust: f32, heard: f32, hints: &Hints) {
        let [echo, played] = [&hints.echo, &hints.played].map(|x| x[..self.bins].iter().sum());
        self.loudest_played = (FORGET * self.loudest_played).max(played);
        self.loudest_heard = (FORGET * self.loudest_heard).max(heard);
        if played < PLAYS.max(USUAL * self.loudest_played) {
            return;
        }
        self.loudest_echo = (PASSES * self.loudest_echo).max(echo);
        let faint = self.loudest_echo < FAINT.min(BESIDE * self.loudest_heard);
        let trust = if faint { 0.0 } else { trust };
        let rate = if trust > self.found {
            FOUND_UP
        } else {
            FOUND_DOWN
        };
        self.found += rate * (trust - self.found);
        self.there = self.found > if self.there { GONE } else { THERE };
    }
}

/// Put a block behind what came before it, and keep the end of both for the
/// next one. An empty block is silence.
#[inline(always)]
fn append(before: &mut [f32], block: &[f32], time: &mut [f32]) {
    let keep = before.len();
    let (early, late) = time.split_at_mut(keep);
    early.copy_from_slice(before);
    late.fill(0.0);
    let scale = 1.0 / late.len() as f32;
    for (t, &x) in late.iter_mut().zip(block) {
        *t = sane(x) * scale;
    }
    before.copy_from_slice(&time[time.len() - keep..]);
}

/// Silence a stretch of the signal behind a spectrum.
#[inline(always)]
unsafe fn clear<S: Transform>(
    transform: &RealFft,
    spectrum: &mut Complex,
    stretch: Range<usize>,
    work: &mut Workspace<'_>,
) {
    let bins = transform.bins().min(STRIDE);
    work.re[..bins].copy_from_slice(&spectrum.re[..bins]);
    work.im[..bins].copy_from_slice(&spectrum.im[..bins]);
    work.re[bins..].fill(0.0);
    work.im[bins..].fill(0.0);
    S::inverse(transform, work);
    work.time[stretch].fill(0.0);
    S::forward(transform, work);
    let bins = transform.bins().min(BINS);
    spectrum.re[..bins].copy_from_slice(&work.re[..bins]);
    spectrum.im[..bins].copy_from_slice(&work.im[..bins]);
}

/// Scale a prediction by the trust in it, which goes in a straight line from
/// the middle of one zone to that of the next.
fn scale(echo: &mut Complex, trust: &[f32; ZONES]) {
    let (mut from, mut before) = (0, trust[0]);
    for zone in 0..=ZONES {
        let (to, now) = if zone < ZONES {
            ((EDGES[zone] + EDGES[zone + 1]) / 2, trust[zone])
        } else {
            (BINS, trust[ZONES - 1])
        };
        let slope = (now - before) / (to - from) as f32;
        for k in from..to {
            let factor = before + slope * (k - from) as f32;
            echo.re[k] *= factor;
            echo.im[k] *= factor;
        }
        (from, before) = (to, now);
    }
}

/// The power of a spectrum as if its block had been faded in and out (Hann
/// window), which keeps a loud frequency from drowning those further away.
#[inline(always)]
unsafe fn windowed_power<S: Lanes>(spectrum: &Complex, out: &mut Bins) {
    // Fading multiplies in time, so in frequency it mixes neighbours.
    let mut mixed = [[0.0f32; STRIDE + 32]; 2];
    for (part, mixed) in [&spectrum.re, &spectrum.im].into_iter().zip(&mut mixed) {
        mixed[16..][..STRIDE].copy_from_slice(part);
    }
    let quarter = S::splat(0.25);
    let half = S::splat(0.5);
    for k in (0..STRIDE).step_by(S::N) {
        let mut power = S::splat(0.0);
        for mixed in &mixed {
            let at = mixed.as_ptr().add(16 + k);
            let sides = S::load(at.sub(1)).add(S::load(at.add(1)));
            let value = S::load(at).mul(half).sub(sides.mul(quarter));
            power = value.mul_add(value, power);
        }
        power.store(out.as_mut_ptr().add(k));
    }
}

/// The transform, compiled once for each instruction set.
trait Transform: Lanes {
    /// From `time` to `re` and `im`.
    unsafe fn forward(transform: &RealFft, work: &mut Workspace<'_>);
    /// From `re` and `im` to `time`.
    unsafe fn inverse(transform: &RealFft, work: &mut Workspace<'_>);
}

macro_rules! transform {
    ($lanes:ty $(, $features:literal)?) => {
        impl Transform for $lanes {
            #[inline(never)]
            $(#[target_feature(enable = $features)])?
            unsafe fn forward(transform: &RealFft, work: &mut Workspace<'_>) {
                let (len, bins) = (transform.len(), transform.bins());
                let (re, im) = (&mut work.re[..bins], &mut work.im[..bins]);
                transform.forward(&work.time[..len], re, im, work.transform);
            }

            #[inline(never)]
            $(#[target_feature(enable = $features)])?
            unsafe fn inverse(transform: &RealFft, work: &mut Workspace<'_>) {
                let (len, bins) = (transform.len(), transform.bins());
                let (re, im) = (&work.re[..bins], &work.im[..bins]);
                transform.inverse(re, im, &mut work.time[..len], work.transform);
            }
        }
    };
}

transform!(V4);
#[cfg(target_arch = "x86_64")]
transform!(crate::lanes::V8, "avx2,fma");
#[cfg(target_arch = "x86_64")]
transform!(crate::lanes::V16, "avx512f,avx2,fma");

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::{rms, white_noise, Rng};

    /// What is left of the echo of `played`, block by block.
    fn cancel(canceller: &mut EchoCanceller, played: &[f32], heard: &[f32]) -> Vec<f32> {
        let plan = canceller.plan.clone();
        let (mut re, mut im) = (vec![0.0; plan.bins()], vec![0.0; plan.bins()]);
        let mut scratch = vec![0.0; plan.scratch_len()];
        let mut hints = Hints::NONE;
        let mut left = Vec::new();
        for (played, heard) in played.chunks(plan.hop()).zip(heard.chunks(plan.hop())) {
            let mut out = vec![0.0; heard.len()];
            let mut process = |task| canceller.process(task, &mut re, &mut im, &mut scratch);
            process(Task::Listen(played));
            process(Task::Cancel {
                heard,
                out: &mut out,
                hints: &mut hints,
            });
            left.push(rms(&out));
        }
        left
    }

    #[test]
    fn a_filter_that_has_run_away_comes_back() {
        let second = 16_000;
        let mut rng = Rng::new(3);
        let played = white_noise(&mut rng, 4 * second, 0.1);
        let noise = white_noise(&mut rng, 4 * second, 1e-5);
        let echo = |i: usize| if i < 400 { 0.0 } else { 0.3 * played[i - 400] };
        let heard: Vec<f32> = (0..4 * second).map(|i| echo(i) + noise[i]).collect();
        for slow in [true, false] {
            for (parts, bins, value) in [
                (3..4, 7..8, f32::NAN),
                (0..1, 0..BINS, f32::INFINITY),
                (5..6, 40..41, 1e25),
                (2..3, 60..61, -1e4),
                // Not large enough to stand out in a part.
                (0..8, 24..33, 30.0),
                (8..16, 24..33, 30.0),
            ] {
                let mut canceller = EchoCanceller::new(Plan::get(16_000).unwrap(), Kernel::Base);
                let before = cancel(&mut canceller, &played[..2 * second], &heard[..2 * second]);
                assert!(rms(&before[150..]) < 0.1 * rms(&heard));
                let filter = if slow {
                    &mut canceller.slow
                } else {
                    &mut canceller.quick
                };
                filter.poison(parts.clone(), bins.clone(), value);
                let after = cancel(&mut canceller, &played[2 * second..], &heard[2 * second..]);
                let case = format!("slow {slow}, parts {parts:?}, bins {bins:?}, {value}");
                assert!(after.iter().all(|x| x.is_finite()), "{case}");
                let rest = rms(&after[150..]) / rms(&heard);
                assert!(rest < 0.1, "{case}: {rest} of the echo is left");
                for filter in [&canceller.slow, &canceller.quick] {
                    assert!(filter.largest() < 3.0, "{case}: {}", filter.largest());
                }
            }
        }
    }
}
