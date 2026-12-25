//! The neural suppressor: a small recurrent network that tells speech from
//! everything else.
//!
//! Where the statistical suppressor can only remove noise that is steadier
//! than speech, the network has learned what speech sounds like, so it also
//! removes typing, barking and music, and softens the murmur of a crowd. It
//! works on the same frames. Per frame it
//!
//! 1. reads the spectrum up to 8 kHz, divided by its usual level, and turns
//!    each of 32 bands into [`DIM`] numbers;
//! 2. runs [`BLOCKS`] times through a pair of layers: one mixes the bands
//!    with each other, one gives every band a memory of what came before;
//! 3. turns the numbers of each band into a short complex filter for every
//!    frequency in it, over the frame itself and its two neighbours.
//!
//! Where an echo has been taken out of the microphone before
//! ([`crate::echo`]), the first step also reads how loud the echo was and
//! how loud the signal is that it stems from, and the network removes what
//! is left of it.
//!
//! The third step needs the frame after the one it filters, which adds 10 ms
//! to the delay. What lies above 8 kHz is lowered in a few wide bands, see
//! [`above`].
//!
//! All of it is a handful of matrix products over a few hundred kilobytes of
//! weights, which every stream shares. A stream itself owns about 20 KiB.
//! `training/` in the repository holds the code that trained the weights.

mod above;
mod kernels;
mod weights;

use crate::echo::{Hints, Through};
use crate::fastmath::sigmoid;
use crate::lanes::{sigmoids, Lanes};
use above::Above;
use kernels::{apply, multiply, Onto, View};
pub(crate) use weights::Weights;

/// Frequencies the network filters: 50 Hz to 8 kHz. Bin 0 counts for the
/// level, and the lowest band reads it, but it does not come out.
pub(crate) const BINS: usize = 160;
/// How many of them each band covers, from low to high.
const WIDTHS: [usize; BANDS] = [
    2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 6, 6, 6, 8, 8, 8, 10, 10, 10,
    12, 13,
];
const BANDS: usize = 32;
const DIM: usize = 32;
const BLOCKS: usize = 8;
const HIDDEN: usize = 32;
/// Channels that share a pair of mixing matrices.
const GROUP: usize = 16;
const GROUPS: usize = DIM / GROUP;
/// Neighbouring bands that share the matrix of their memories, and how many
/// such zones there are.
const ZONE: usize = 8;
const ZONES: usize = BANDS / ZONE;
/// Frames each output filter covers: one after, the frame itself, one before.
const TAPS: usize = 3;
/// Frames of input the network is ahead of its output.
pub(crate) const AHEAD: usize = 1;

/// Power below this, of full scale, counts as silence.
const SILENCE: f32 = 1e-9;
/// Spectra come scaled by `1 / hop`; the network knows them scaled by
/// `1 / sqrt(160)` at 160 samples per hop.
const INPUT_SCALE: f32 = 160.0;
/// The level is a mean over about two seconds, of all frames but those that
/// are on average quieter than this, white noise at -62 dBFS: an idle line
/// or a quiet room says nothing about how loud somebody is who talks next.
const LEVEL_RATE: f32 = 0.005;
const QUIET: f32 = 0.16;
/// How loud the voice is by itself is a mean over about five seconds, of all
/// frames in which somebody speaks, however quiet they are. It says nothing
/// before it has seen so many of them: at the beginning of a stream the network
/// takes some of an empty room for a voice as well.
const VOICE_RATE: f32 = 0.002;
const VOICE_KNOWN: u32 = 100;
/// If the level is more than this many times that, it goes so much of the way
/// back to it per frame. Speech alone does not get it there: at the usual
/// loudness the two are about the same, and a voice so soft that only its
/// loudest frames count keeps the level below this, even in noise as loud as
/// itself.
const LEVEL_OVER_VOICE: f32 = 1.8;
const LEVEL_RETURN: f32 = 0.05;

/// The complex filters come as separate runs of real and imaginary parts,
/// one of each per tap.
const PLANES: usize = 2 * TAPS;
/// The bins 0 to 8 kHz, in whole registers.
const SPAN: usize = (BINS + 1).next_multiple_of(16);
/// The same with room for copies that reach past the end.
const STRIDE: usize = SPAN + 16;

/// What a stream carries from frame to frame.
#[derive(Debug)]
pub(crate) struct NeuralSuppressor {
    weights: &'static Weights,
    kernel: Kernel,
    /// `BLOCKS x BANDS x DIM` memories.
    memory: Box<[f32]>,
    /// Real and imaginary parts of the last two frames up to 8 kHz.
    past: Box<[[f32; SPAN]; 4]>,
    /// Which half of `past` holds the older frame.
    oldest: usize,
    /// The part of the spectrum above 8 kHz, if there is one.
    above: Option<Above>,
    /// The part of the input that is always let through.
    floor_gain: f32,
    /// How many frames of silence came in a row, up to `TAPS`.
    quiet: usize,
    /// Running mean of the compressed magnitudes, and how many frames it
    /// has seen.
    level: f32,
    frames: u32,
    /// The same of the frames in which somebody speaks.
    voice_level: f32,
    voice_frames: u32,
    /// The same for the signal that an echo stems from.
    played_level: f32,
    played_frames: u32,
}

/// Which compiled variant of the network runs on this processor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kernel {
    /// Four lanes: SSE2, NEON, or plain floats.
    Base,
    #[cfg(target_arch = "x86_64")]
    Avx2,
    #[cfg(target_arch = "x86_64")]
    Avx512,
}

/// Memory that a frame is worked on in. It lives on the stack, where all
/// streams of a thread share it.
#[repr(C, align(64))]
struct Scratch {
    /// The numbers of all bands as they pass through the network, and the
    /// same scaled to unit size.
    x: [f32; BANDS * DIM],
    scaled: [f32; BANDS * DIM],
    hidden: [f32; HIDDEN * GROUP],
    /// What the memories of all bands are told.
    told: [f32; BANDS * 3 * DIM],
    now: [f32; 2 * SPAN],
    features: [f32; 3 * STRIDE],
    filter: [f32; PLANES * STRIDE],
    out: [f32; 2 * SPAN],
}

impl NeuralSuppressor {
    /// `bins` counts the bins of a frame, whatever its sample rate. With
    /// `echo` it is the network that knows what to do with hints about one.
    pub(crate) fn new(bins: usize, floor_gain: f32, kernel: Kernel, echo: bool) -> Self {
        Self {
            weights: Weights::built_in(echo),
            kernel,
            memory: vec![0.0; BLOCKS * BANDS * DIM].into_boxed_slice(),
            past: Box::new([[0.0; SPAN]; 4]),
            oldest: 0,
            above: Above::new(bins),
            floor_gain,
            quiet: TAPS,
            level: 0.0,
            frames: 0,
            voice_level: 0.0,
            voice_frames: 0,
            played_level: 0.0,
            played_frames: 0,
        }
    }

    pub(crate) fn set_kernel(&mut self, kernel: Kernel) {
        self.kernel = kernel;
    }

    /// Go over to the network that knows of echoes, or back. What the one
    /// remembers means nothing to the other.
    pub(crate) fn set_echo(&mut self, echo: bool) {
        self.weights = Weights::built_in(echo);
        self.memory.fill(0.0);
        if let Some(above) = &mut self.above {
            above.forget();
        }
    }

    pub(crate) fn set_floor_gain(&mut self, floor_gain: f32) {
        self.floor_gain = floor_gain;
    }

    /// Forget everything about the stream.
    pub(crate) fn reset(&mut self) {
        self.forget_audio();
        if let Some(above) = &mut self.above {
            above.reset();
        }
        self.memory.fill(0.0);
        self.level = 0.0;
        self.frames = 0;
        self.voice_level = 0.0;
        self.voice_frames = 0;
        self.played_level = 0.0;
        self.played_frames = 0;
    }

    /// Forget the frames that are still to come out, but not what the
    /// network has learned about the stream.
    pub(crate) fn forget_audio(&mut self) {
        self.past.fill([0.0; SPAN]);
        if let Some(above) = &mut self.above {
            above.forget_audio();
        }
        self.quiet = TAPS;
    }

    /// Take the spectrum of a frame and replace it with the speech in the
    /// frame before it. Returns the probability that somebody is speaking.
    ///
    /// The network has no filter for bin 0, so of that only the part is left
    /// that is always let through; `through` says how much of it may be let
    /// through in the frame that comes out. While the input is silent the
    /// network rests. `hints` are there if there may be an echo in the frame
    /// that goes in.
    pub(crate) fn process(
        &mut self,
        re: &mut [f32],
        im: &mut [f32],
        silent: bool,
        hints: Option<&Hints>,
        through: &Through,
    ) -> f32 {
        self.quiet = if silent {
            (self.quiet + 1).min(TAPS)
        } else {
            0
        };
        match self.kernel {
            Kernel::Base => self.process_base(re, im, hints, through),
            #[cfg(target_arch = "x86_64")]
            // SAFETY: this variant is only chosen on processors with AVX2
            // and FMA.
            Kernel::Avx2 => unsafe { self.process_avx2(re, im, hints, through) },
            #[cfg(target_arch = "x86_64")]
            // SAFETY: this variant is only chosen on processors with AVX-512.
            Kernel::Avx512 => unsafe { self.process_avx512(re, im, hints, through) },
        }
    }

    #[inline(never)]
    fn process_base(
        &mut self,
        re: &mut [f32],
        im: &mut [f32],
        hints: Option<&Hints>,
        through: &Through,
    ) -> f32 {
        // SAFETY: four lanes work on every processor.
        unsafe { self.run::<crate::simd::V4>(re, im, hints, through) }
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn process_avx2(
        &mut self,
        re: &mut [f32],
        im: &mut [f32],
        hints: Option<&Hints>,
        through: &Through,
    ) -> f32 {
        self.run::<crate::lanes::V8>(re, im, hints, through)
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx512f,avx2,fma")]
    unsafe fn process_avx512(
        &mut self,
        re: &mut [f32],
        im: &mut [f32],
        hints: Option<&Hints>,
        through: &Through,
    ) -> f32 {
        self.run::<crate::lanes::V16>(re, im, hints, through)
    }

    /// # Safety
    /// The processor must have the instructions of `S`.
    #[inline(always)]
    unsafe fn run<S: Lanes>(
        &mut self,
        re: &mut [f32],
        im: &mut [f32],
        hints: Option<&Hints>,
        through: &Through,
    ) -> f32 {
        let mut scratch = Scratch {
            x: [0.0; BANDS * DIM],
            scaled: [0.0; BANDS * DIM],
            hidden: [0.0; HIDDEN * GROUP],
            told: [0.0; BANDS * 3 * DIM],
            now: [0.0; 2 * SPAN],
            features: [0.0; 3 * STRIDE],
            filter: [0.0; PLANES * STRIDE],
            out: [0.0; 2 * SPAN],
        };
        let Scratch {
            x,
            scaled,
            hidden,
            told,
            now,
            features,
            filter,
            out,
        } = &mut scratch;
        let present = re.len().min(BINS + 1);
        let (now_re, now_im) = now.split_at_mut(SPAN);
        now_re[..present].copy_from_slice(&re[..present]);
        now_im[..present].copy_from_slice(&im[..present]);

        // With silence in every frame that the output depends on, the filter
        // stays shut and the network rests.
        let mut voice = 0.0;
        let mut gains = [0.0; above::BANDS];
        let (high_re, high_im) = (&mut re[present..], &mut im[present..]);
        if self.quiet < TAPS {
            let loudness = self.read::<S>(now_re, now_im, features);
            // SAFETY: there are as many of them.
            let bias = std::slice::from_raw_parts(self.weights.encode_bias(), x.len());
            x.copy_from_slice(bias);
            encode::<S, 3>(self.weights.encode(), features, x);
            if let Some(hints) = hints {
                self.read_hints::<S>(hints, features);
                encode::<S, 2>(self.weights.hear(), features, x);
            }
            for block in 0..BLOCKS {
                unit::<S>(x, scaled);
                mix::<S>(self.weights, block, x, scaled, hidden);
                unit::<S>(x, scaled);
                let memory = &mut self.memory[block * BANDS * DIM..][..BANDS * DIM];
                remember::<S>(self.weights, block, x, scaled, told, memory);
            }
            unit::<S>(x, scaled);
            voice = decode::<S>(self.weights, scaled, filter);
            if let Some(above) = &mut self.above {
                let known = scaled.last_chunk().expect("there are more bands than that");
                gains = above.gains::<S>(self.weights, high_re, high_im, known, self.level);
            }
            // This is about the frame before, which a mean over seconds does
            // not mind.
            self.hold_level(loudness, voice > 0.5);
        }

        // Filter the frame before: tap 0 belongs to the frame just read.
        let (newer, older) = if self.oldest == 0 { (2, 0) } else { (0, 2) };
        let frames = [
            [&*now_re, &*now_im],
            [&self.past[newer][..], &self.past[newer + 1][..]],
            [&self.past[older][..], &self.past[older + 1][..]],
        ];
        let (out_re, out_im) = out.split_at_mut(SPAN);
        let mut k = 0;
        while k < SPAN {
            let (mut sum_re, mut sum_im) = (S::splat(0.0), S::splat(0.0));
            for (tap, [x_re, x_im]) in frames.iter().enumerate() {
                let c_re = S::load(filter.as_ptr().add(2 * tap * STRIDE + k));
                let c_im = S::load(filter.as_ptr().add((2 * tap + 1) * STRIDE + k));
                let x_re = S::load(x_re.as_ptr().add(k));
                let x_im = S::load(x_im.as_ptr().add(k));
                sum_re = c_re.mul_add(x_re, sum_re).sub(c_im.mul(x_im));
                sum_im = c_re.mul_add(x_im, sum_im).add(c_im.mul(x_re));
            }
            sum_re.store(out_re.as_mut_ptr().add(k));
            sum_im.store(out_im.as_mut_ptr().add(k));
            k += S::N;
        }
        let floor = self.floor_gain;
        if let Some(above) = &mut self.above {
            let floor = floor * through.above;
            above.filter(high_re, high_im, &gains.map(|g| g + floor * (1.0 - g)));
        }
        if floor > 0.0 {
            for k in 0..present {
                let floor = floor * through.bins[k];
                out_re[k] += floor * (self.past[newer][k] - out_re[k]);
                out_im[k] += floor * (self.past[newer + 1][k] - out_im[k]);
            }
        }
        re[..present].copy_from_slice(&out_re[..present]);
        im[..present].copy_from_slice(&out_im[..present]);
        if present == im.len() {
            // Half the sample rate: a filter may not turn it either.
            im[present - 1] = 0.0;
        }
        self.past[self.oldest].copy_from_slice(now_re);
        self.past[self.oldest + 1].copy_from_slice(now_im);
        self.oldest = 2 - self.oldest;
        voice
    }

    /// Compress the spectrum and divide it by its usual level. Returns the
    /// mean of the compressed magnitudes.
    #[inline(always)]
    unsafe fn read<S: Lanes>(
        &mut self,
        re: &[f32],
        im: &[f32],
        features: &mut [f32; 3 * STRIDE],
    ) -> f32 {
        let (root, rest) = features.split_at_mut(STRIDE);
        let (turned_re, turned_im) = rest.split_at_mut(STRIDE);
        let (scale, silence) = (S::splat(INPUT_SCALE), S::splat(SILENCE));
        for k in (0..SPAN).step_by(S::N) {
            let (r, i) = (S::load(re.as_ptr().add(k)), S::load(im.as_ptr().add(k)));
            let power = r.mul(r).add(i.mul(i)).mul_add(scale, silence);
            power.sqrt().sqrt().sqrt().store(root.as_mut_ptr().add(k));
        }
        let loudness = follow(&mut self.level, &mut self.frames, root);
        let level = S::splat(1.0 / self.level);
        let turn = S::splat(INPUT_SCALE.sqrt());
        for k in (0..SPAN).step_by(S::N) {
            let size = S::load(root.as_ptr().add(k));
            // The direction of the bin at a quarter of its loudness.
            let factor = turn.mul(level).div(size.mul(size).mul(size));
            size.mul(level).store(root.as_mut_ptr().add(k));
            S::load(re.as_ptr().add(k))
                .mul(factor)
                .store(turned_re.as_mut_ptr().add(k));
            S::load(im.as_ptr().add(k))
                .mul(factor)
                .store(turned_im.as_mut_ptr().add(k));
        }
        loudness
    }

    /// Bring the usual level back to a voice that it is far above, given the
    /// loudness of a frame and whether somebody speaks in it.
    ///
    /// A bump against the desk raises the level. A voice of the usual loudness
    /// gets it down again in a second or two. That of a very quiet microphone
    /// cannot, because its frames do not count, and most of it would be taken
    /// for background from then on. So the frames that do not count bring it back
    /// as well, whether the network hears a voice in them or, because of that
    /// level, does not. The training code does none of this: where it would make
    /// a difference, there is something louder than speech.
    #[inline(always)]
    fn hold_level(&mut self, loudness: f32, spoken: bool) {
        if spoken {
            let (level, frames) = (&mut self.voice_level, &mut self.voice_frames);
            average(level, frames, loudness, VOICE_RATE);
        } else if loudness > QUIET {
            return;
        }
        let most = LEVEL_OVER_VOICE * self.voice_level;
        if self.voice_frames >= VOICE_KNOWN && self.level > most {
            self.level += (most - self.level) * LEVEL_RETURN;
        }
    }

    /// Compress the hints as well, such that nothing is zero. The echo is
    /// measured against the usual level of the microphone, the signal it
    /// stems from against its own.
    #[inline(always)]
    unsafe fn read_hints<S: Lanes>(&mut self, hints: &Hints, features: &mut [f32; 3 * STRIDE]) {
        let (scale, silence) = (S::splat(INPUT_SCALE), S::splat(SILENCE));
        for (power, root) in [&hints.echo, &hints.played]
            .into_iter()
            .zip(features.as_chunks_mut::<STRIDE>().0)
        {
            for k in (0..SPAN).step_by(S::N) {
                let power = S::load(power.as_ptr().add(k)).mul_add(scale, silence);
                power.sqrt().sqrt().sqrt().store(root.as_mut_ptr().add(k));
            }
        }
        follow(
            &mut self.played_level,
            &mut self.played_frames,
            &features[STRIDE..],
        );
        let nothing = S::splat(SILENCE.sqrt().sqrt().sqrt());
        for (level, root) in [self.level, self.played_level.max(QUIET)]
            .into_iter()
            .zip(features.as_chunks_mut::<STRIDE>().0)
        {
            let factor = S::splat(1.0 / level);
            for k in (0..SPAN).step_by(S::N) {
                let at = root.as_mut_ptr().add(k);
                S::load(at).sub(nothing).mul(factor).store(at);
            }
        }
    }
}

/// Bring a usual level up to date with the magnitudes of a frame, and return
/// the mean of these.
#[inline(always)]
fn follow(level: &mut f32, frames: &mut u32, root: &[f32]) -> f32 {
    let mean = crate::spectral::sum(&root[..BINS + 1]) / (BINS + 1) as f32;
    if *frames == 0 || mean > QUIET {
        average(level, frames, mean, LEVEL_RATE);
    }
    mean
}

/// Add a frame to a running mean, which begins as the plain mean of the
/// frames so far.
#[inline(always)]
fn average(level: &mut f32, frames: &mut u32, mean: f32, rate: f32) {
    *frames = frames.saturating_add(1);
    *level += (mean - *level) * (1.0 / *frames as f32).max(rate);
}

/// Bins a band reads: its own and one more on each side, where there is one.
const fn reads(band: usize) -> (usize, usize) {
    let mut first = 1;
    let mut b = 0;
    while b < band {
        first += WIDTHS[b];
        b += 1;
    }
    let end = first + WIDTHS[band] + 1;
    (first - 1, if end > BINS + 1 { BINS + 1 } else { end })
}

const READS: [(usize, usize); BANDS] = {
    let mut all = [(0, 0); BANDS];
    let mut band = 0;
    while band < BANDS {
        all[band] = reads(band);
        band += 1;
    }
    all
};

/// Numbers the decoder computes for a band: whole registers.
const fn decoded(band: usize) -> usize {
    (PLANES * WIDTHS[band]).next_multiple_of(16)
}

type Numbers = [f32; BANDS * DIM];

/// Add to the numbers of each band what the first `PLANES` planes of the
/// features say about it.
#[inline(always)]
unsafe fn encode<S: Lanes, const PLANES: usize>(
    mut at: *const f32,
    features: &[f32; 3 * STRIDE],
    x: &mut Numbers,
) {
    for band in 0..BANDS {
        let (from, to) = READS[band];
        let count = to - from;
        // Copies of a fixed length are a single move; what they bring along
        // is overwritten or not read.
        let mut input = [0.0f32; 3 * 16];
        for part in 0..PLANES {
            let source: &[f32; 16] = &*features.as_ptr().add(part * STRIDE + from).cast();
            *input.as_mut_ptr().add(part * count).cast() = *source;
        }
        let input = &input[..PLANES * count];
        let sum = x.as_mut_ptr().add(band * DIM);
        apply::<S>(input, DIM, at, sum, sum);
        at = at.add(input.len() * DIM);
    }
}

/// Scale the numbers of each band to a mean square of one.
#[inline(always)]
unsafe fn unit<S: Lanes>(x: &Numbers, out: &mut Numbers) {
    for band in 0..BANDS {
        let from = x.as_ptr().add(band * DIM);
        let to = out.as_mut_ptr().add(band * DIM);
        let mut sum = S::splat(0.0);
        for c in (0..DIM).step_by(S::N) {
            let v = S::load(from.add(c));
            sum = v.mul_add(v, sum);
        }
        let scale = S::splat(1.0 / (sum.sum() / DIM as f32 + 1e-5).sqrt());
        for c in (0..DIM).step_by(S::N) {
            S::load(from.add(c)).mul(scale).store(to.add(c));
        }
    }
}

/// A matrix whose rows of `row` numbers follow one another.
#[inline(always)]
fn dense(at: *const f32, row: usize) -> View {
    View { at, row, column: 1 }
}

/// Let the bands talk to each other.
#[inline(always)]
unsafe fn mix<S: Lanes>(
    weights: &Weights,
    block: usize,
    x: &mut Numbers,
    scaled: &Numbers,
    hidden: &mut [f32; HIDDEN * GROUP],
) {
    for group in 0..GROUPS {
        multiply::<S>(
            (HIDDEN, BANDS, GROUP),
            dense(weights.down(block, group), BANDS),
            dense(scaled.as_ptr().add(group * GROUP), DIM),
            Onto::Rows(weights.mix_bias(block, group), GROUP),
            hidden.as_mut_ptr(),
            GROUP,
        );
        let (three, six, sixth) = (S::splat(3.0), S::splat(6.0), S::splat(1.0 / 6.0));
        for i in (0..HIDDEN * GROUP).step_by(S::N) {
            let at = hidden.as_mut_ptr().add(i);
            let v = S::load(at);
            let gate = v.add(three).max(S::splat(0.0)).min(six).mul(sixth);
            v.mul(gate).store(at);
        }
        let target = x.as_mut_ptr().add(group * GROUP);
        multiply::<S>(
            (BANDS, HIDDEN, GROUP),
            dense(weights.up(block, group), HIDDEN),
            dense(hidden.as_ptr(), GROUP),
            Onto::Rows(target, DIM),
            target,
            DIM,
        );
    }
}

/// Give every band a memory: how much of it to keep, and how much of it to
/// use, is decided number by number.
#[inline(always)]
unsafe fn remember<S: Lanes>(
    weights: &Weights,
    block: usize,
    x: &mut Numbers,
    scaled: &Numbers,
    told: &mut [f32; BANDS * 3 * DIM],
    memory: &mut [f32],
) {
    for zone in 0..ZONES {
        multiply::<S>(
            (ZONE, DIM, 3 * DIM),
            dense(scaled.as_ptr().add(zone * ZONE * DIM), DIM),
            dense(weights.memory(block, zone), 3 * DIM),
            Onto::Row(weights.memory_bias(block)),
            told.as_mut_ptr().add(zone * ZONE * 3 * DIM),
            3 * DIM,
        );
    }
    let (forget, reset) = (weights.forget(block), weights.reset(block));
    assert_eq!(memory.len(), BANDS * DIM);
    for band in 0..BANDS {
        let told = told.as_ptr().add(band * 3 * DIM);
        let memory = memory.as_mut_ptr().add(band * DIM);
        let x = x.as_mut_ptr().add(band * DIM);
        recall::<S>(told, forget, reset, memory, x);
    }
}

/// Bring `DIM` memories up to date and let them replace as much of `x` as
/// they are to be used. For each there are three numbers in `told`: its new
/// content, how much of the old one to keep, and how much of it to use.
#[inline(always)]
unsafe fn recall<S: Lanes>(
    told: *const f32,
    forget: *const f32,
    reset: *const f32,
    memory: *mut f32,
    x: *mut f32,
) {
    for c in (0..DIM).step_by(S::N) {
        let last = S::load(memory.add(c));
        let fresh = S::load(told.add(c));
        let keep = S::load(forget.add(c)).mul_add(last, S::load(told.add(DIM + c)));
        let using = S::load(reset.add(c)).mul_add(last, S::load(told.add(2 * DIM + c)));
        let (keep, using) = sigmoids(keep, using);
        let next = keep.mul_add(last.sub(fresh), fresh);
        next.store(memory.add(c));
        let old = S::load(x.add(c));
        using.mul_add(next.sub(old), old).store(x.add(c));
    }
}

/// Turn the numbers of each band into filters, and all of them into the
/// probability of speech.
#[inline(always)]
unsafe fn decode<S: Lanes>(
    weights: &Weights,
    scaled: &Numbers,
    filter: &mut [f32; PLANES * STRIDE],
) -> f32 {
    let voice = weights.voice();
    let mut sum = S::splat(0.0);
    for i in (0..BANDS * DIM).step_by(S::N) {
        sum = S::load(scaled.as_ptr().add(i)).mul_add(S::load(voice.add(i)), sum);
    }
    let (mut at, mut bias) = (weights.decode(), weights.decode_bias());
    let mut out = [0.0f32; PLANES * 16 + 16];
    let mut bin = 1;
    for band in 0..BANDS {
        let columns = decoded(band);
        let input = &scaled[band * DIM..][..DIM];
        apply::<S>(input, columns, at, bias, out.as_mut_ptr());
        let width = WIDTHS[band];
        for plane in 0..PLANES {
            let source: &[f32; 16] = &*out.as_ptr().add(plane * width).cast();
            *filter.as_mut_ptr().add(plane * STRIDE + bin).cast() = *source;
        }
        bin += width;
        at = at.add(DIM * columns);
        bias = bias.add(columns);
    }
    sigmoid(sum.sum() / BANDS as f32 + weights.voice_bias())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::echo::{EchoCanceller, Task};
    use crate::stft::{Plan, Stft};
    use crate::synth::{rms, white_noise, Rng};
    use crate::wav;

    /// The recordings that `tests/data/README.md` describes.
    const DATA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data");

    fn kernels() -> Vec<Kernel> {
        let all = vec![Kernel::Base];
        #[cfg(target_arch = "x86_64")]
        let all = {
            let mut all = all;
            if std::arch::is_x86_feature_detected!("avx2")
                && std::arch::is_x86_feature_detected!("fma")
            {
                all.push(Kernel::Avx2);
            }
            if std::arch::is_x86_feature_detected!("avx512f") {
                all.push(Kernel::Avx512);
            }
            all
        };
        all
    }

    /// The largest difference between two signals.
    fn worst(a: &[f32], b: &[f32]) -> f32 {
        assert_eq!(a.len(), b.len());
        a.iter()
            .zip(b)
            .fold(0.0, |m: f32, (a, b)| m.max((a - b).abs()))
    }

    /// The network may only rest once no frame that it still has to put out
    /// holds any sound: a word that is cut off keeps its end.
    #[test]
    fn resting_in_silence_changes_nothing_that_can_be_heard() {
        let (spec, input) = wav::read_file(format!("{DATA}/typing_noisy.wav")).unwrap();
        let plan = Plan::get(spec.sample_rate).unwrap();
        let hop = plan.hop();
        let sound = &input[hop * 50..hop * 100];
        for kernel in kernels() {
            let run = |rests: bool| {
                let mut stft = Stft::new(plan.clone());
                let mut net = NeuralSuppressor::new(plan.bins(), 0.0, kernel, false);
                let mut scratch = vec![0.0; plan.scratch_len()];
                let mut frames = Vec::new();
                for frame in 0..53 {
                    let (mut re, mut im) = (vec![0.0; plan.bins()], vec![0.0; plan.bins()]);
                    let silence = vec![0.0; hop];
                    let samples = sound.chunks_exact(hop).nth(frame).unwrap_or(&silence);
                    stft.analyze(samples, &mut re, &mut im, &mut scratch);
                    // The window reaches back into the last hop of sound.
                    net.process(&mut re, &mut im, rests && frame > 50, None, &Through::ALL);
                    frames.push((re, im));
                }
                frames
            };
            let (resting, working) = (run(true), run(false));
            assert!(resting == working, "{kernel:?}");
            let last = &working[51];
            assert!(last.0.iter().any(|&x| x != 0.0), "nothing was cut off");
        }
    }

    /// What `training/export.py` wrote down for a recording: the samples that
    /// PyTorch computes with the same weights, and the voice activity.
    fn expected(name: &str) -> (Vec<f32>, Vec<f32>) {
        let (_, samples) = wav::read_file(format!("{DATA}/{name}_expected.wav")).unwrap();
        let voice = std::fs::read(format!("{DATA}/{name}_expected.voice")).unwrap();
        let voice = voice.as_chunks().0.iter();
        (samples, voice.map(|&b| f32::from_le_bytes(b)).collect())
    }

    /// A stream through the engine: the samples and the voice activity. Where
    /// a loudspeaker plays, its echo is taken out first.
    fn compute(
        kernel: Kernel,
        rate: u32,
        heard: &[f32],
        played: Option<&[f32]>,
    ) -> (Vec<f32>, Vec<f32>) {
        let plan = Plan::get(rate).unwrap();
        let hop = plan.hop();
        let mut stft = Stft::new(plan.clone());
        let mut canceller = EchoCanceller::new(plan.clone(), kernel);
        let mut net = NeuralSuppressor::new(plan.bins(), 0.0, kernel, played.is_some());
        let (mut re, mut im) = (vec![0.0; plan.bins()], vec![0.0; plan.bins()]);
        let mut scratch = vec![0.0; plan.scratch_len()];
        let (mut left, mut out) = (vec![0.0; hop], vec![0.0; hop]);
        let (mut output, mut voice) = (Vec::new(), Vec::new());
        for (i, heard) in heard.chunks_exact(hop).enumerate() {
            let mut hints = None;
            left.copy_from_slice(heard);
            if let Some(played) = played {
                let task = Task::Listen(&played[i * hop..][..hop]);
                canceller.process(task, &mut re, &mut im, &mut scratch);
                let hints = hints.insert(Hints::NONE);
                let out = &mut left;
                let task = Task::Cancel { heard, out, hints };
                canceller.process(task, &mut re, &mut im, &mut scratch);
            }
            stft.analyze(&left, &mut re, &mut im, &mut scratch);
            let speech = net.process(&mut re, &mut im, false, hints.as_ref(), &Through::ALL);
            voice.push(speech);
            stft.synthesize(&re, &im, &mut out, &mut scratch);
            output.extend_from_slice(&out);
        }
        // The engine is two frames late: one for the overlap, one for the
        // frame that the network looks ahead.
        output.drain(..2 * hop);
        voice.remove(0);
        (output, voice)
    }

    /// With a very quiet microphone the frames of the voice do not count for
    /// the usual level, so they cannot make up for what a bump does to it.
    #[test]
    fn a_bump_does_not_turn_a_soft_voice_into_background() {
        let (spec, voice) = wav::read_file(format!("{DATA}/typing_clean.wav")).unwrap();
        let voice: Vec<f32> = voice.iter().map(|x| 0.03 * x).collect();
        let bump = white_noise(&mut Rng::new(1), 4800, 0.5);
        for played in [false, true] {
            for kernel in kernels() {
                // How loud the sentence is that comes after the event.
                let after = |event: &[f32]| {
                    let heard = [&voice, event, &voice, &voice].concat();
                    let silence = vec![0.0; heard.len()];
                    let played = played.then_some(silence.as_slice());
                    let (output, _) = compute(kernel, spec.sample_rate, &heard, played);
                    rms(&output[output.len() - voice.len()..])
                };
                let lost = 20.0 * (after(&[0.0; 4800]) / after(&bump)).log10();
                println!("echo {played}, {kernel:?}: {lost:.1} dB");
                assert!(lost < 2.0, "echo {played}, {kernel:?}: {lost:.1} dB softer");
            }
        }
    }

    #[test]
    fn every_kernel_computes_what_the_training_code_computes() {
        for name in ["typing", "wide"] {
            let (spec, input) = wav::read_file(format!("{DATA}/{name}_noisy.wav")).unwrap();
            let (want, want_voice) = expected(name);
            for kernel in kernels() {
                let (output, voice) = compute(kernel, spec.sample_rate, &input, None);
                // What the engine has not put out yet is not compared.
                let samples = worst(&output, &want[..output.len()]);
                let voices = worst(&voice, &want_voice);
                println!("{name}, {kernel:?}: samples {samples:.1e}, voice {voices:.1e}");
                assert!(samples < 1e-4, "{name}, {kernel:?}: {samples:e}");
                assert!(voices < 1e-4, "{name}, {kernel:?}: {voices:e}");
            }
        }
    }

    /// The same with a loudspeaker that says the sentence backwards, twice.
    /// The second time somebody talks as well. This checks that the network
    /// gets the hints about the echo as it has got to know them.
    #[test]
    fn every_kernel_computes_what_the_training_code_computes_of_an_echo() {
        let read = |name| wav::read_file(format!("{DATA}/{name}.wav")).unwrap().1;
        let wide = read("wide_noisy")[..19_200].to_vec();
        for (name, rate, noisy, clean) in [
            ("echo", 16_000, read("typing_noisy"), read("typing_clean")),
            ("wide_echo", 48_000, wide.clone(), wide),
        ] {
            let backwards = clean.iter().rev().copied();
            let played: Vec<f32> = backwards.clone().chain(backwards).collect();
            let mut heard = vec![0.0; played.len()];
            for (later, strength) in [(600, 0.5), (713, -0.25), (1130, 0.125), (1900, 0.0625)] {
                for (heard, &x) in heard[later..].iter_mut().zip(&played) {
                    *heard += strength * x;
                }
            }
            for (heard, &x) in heard[noisy.len()..].iter_mut().zip(&noisy) {
                *heard += x;
            }
            let (want, want_voice) = expected(name);
            for kernel in kernels() {
                let (output, voice) = compute(kernel, rate, &heard, Some(&played));
                let samples = worst(&output, &want[..output.len()]);
                let voices = worst(&voice, &want_voice);
                println!("{name}, {kernel:?}: samples {samples:.1e}, voice {voices:.1e}");
                // Learning from its own mistakes, the canceller makes more of
                // the last digit.
                assert!(samples < 1e-3, "{name}, {kernel:?}: {samples:e}");
                assert!(voices < 1e-2, "{name}, {kernel:?}: {voices:e}");
            }
        }
    }
}
