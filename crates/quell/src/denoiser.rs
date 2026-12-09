//! The frame-level noise suppressor.

use crate::fastmath::db_to_amplitude;
use crate::pcm;
use crate::spectral::{self, sum, StatSuppressor};
use crate::stft::{self, Plan, Stft};
use crate::Error;
use std::sync::OnceLock;

/// Frames whose mean bin power is below this are digital silence: they are
/// passed through and do not disturb the noise estimate.
const SILENCE_POWER: f32 = 1e-14;

/// Static gains applied to the two lowest bins (0 and 50 Hz) when the high-pass
/// option is on: cuts rumble without touching the fundamental of a low
/// voice. A constant offset comes out 16 dB lower, not gone: the window
/// spreads it over more bins than these two.
const HIGH_PASS: [f32; 2] = [0.0, 0.5];

/// The buffers a frame is worked on in are cut from one block of scratch
/// memory on multiples of this many floats, so that each starts on a cache
/// line.
const ALIGN: usize = 16;

const fn aligned(len: usize) -> usize {
    len.next_multiple_of(ALIGN)
}

/// Floats of scratch memory that one frame of `hop` samples is worked on in
/// when its transform has `size` points: the spectrum, its power, the gains,
/// a frame of samples, and what the transform and the suppressor borrow.
const fn scratch_len(hop: usize, size: usize) -> usize {
    let bins = size / 2 + 1;
    4 * aligned(bins)
        + aligned(hop)
        + aligned(stft::scratch_len(size))
        + aligned(spectral::scratch_len(bins))
}

/// Up to 48 kHz the scratch memory is taken from the stack, where every
/// stream on a thread shares it and it stays in the cache: 9 KiB up to
/// 16 kHz, 18 KiB up to 32 kHz and 27 KiB up to 48 kHz. Streams at higher
/// rates carry their own.
const STACK_SMALL: usize = scratch_len(160, 320);
const STACK_MEDIUM: usize = scratch_len(320, 640);
const STACK_LARGE: usize = scratch_len(480, 960);

/// Scratch memory on the stack.
#[repr(align(64))]
struct OnStack<const LEN: usize>([f32; LEN]);

/// Settings for a [`Denoiser`].
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Sample rate in Hz. 8, 16, 24, 32, 44.1 and 48 kHz are the common
    /// choices; any multiple of 100 Hz from 8 kHz to 192 kHz works.
    pub sample_rate: u32,
    /// The most that noise is attenuated, in dB. Lower values leave more of
    /// the background in place and sound more natural; higher values are more
    /// aggressive.
    pub attenuation_limit_db: f32,
    /// Cut rumble below roughly 50 Hz, and most of a constant offset.
    pub high_pass: bool,
}

impl Config {
    /// Default attenuation limit in dB.
    pub const DEFAULT_ATTENUATION_LIMIT_DB: f32 = 24.0;

    /// Default settings for `sample_rate`.
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            attenuation_limit_db: Self::DEFAULT_ATTENUATION_LIMIT_DB,
            high_pass: true,
        }
    }

    /// Set the attenuation limit in dB.
    pub fn attenuation_limit_db(mut self, db: f32) -> Self {
        self.attenuation_limit_db = db;
        self
    }

    /// Enable or disable the high-pass filter.
    pub fn high_pass(mut self, on: bool) -> Self {
        self.high_pass = on;
        self
    }

    fn validate(&self) -> Result<(), Error> {
        if !(0.0..=100.0).contains(&self.attenuation_limit_db) {
            return Err(Error::InvalidConfig(
                "attenuation_limit_db must be between 0 and 100",
            ));
        }
        Ok(())
    }
}

/// What the suppressor learned about one frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameInfo {
    /// Probability, from 0 to 1, that the frame contains speech.
    pub speech_probability: f32,
}

/// Which compiled variant of the per-frame code runs on this CPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kernel {
    Portable,
    #[cfg(target_arch = "x86_64")]
    Avx2,
}

pub(crate) fn kernel() -> Kernel {
    static KERNEL: OnceLock<Kernel> = OnceLock::new();
    *KERNEL.get_or_init(|| {
        let forced_off = std::env::var_os("QUELL_SIMD")
            .is_some_and(|v| v == "off" || v == "portable" || v == "0");
        if forced_off {
            return Kernel::Portable;
        }
        #[cfg(target_arch = "x86_64")]
        if std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma")
        {
            return Kernel::Avx2;
        }
        Kernel::Portable
    })
}

/// Name of the instruction set the engine selected at run time.
pub fn simd_backend() -> &'static str {
    match kernel() {
        #[cfg(target_arch = "x86_64")]
        Kernel::Avx2 => "avx2+fma",
        Kernel::Portable => {
            if cfg!(target_arch = "aarch64") {
                "neon"
            } else if cfg!(target_arch = "x86_64") {
                "sse2"
            } else {
                "portable"
            }
        }
    }
}

/// Real-time noise suppressor for one mono stream.
///
/// Audio is processed in frames of exactly 10 ms ([`Denoiser::frame_size`]
/// samples). Output is delayed by one frame. After construction the
/// processing calls never allocate, lock or make system calls, so a
/// `Denoiser` can be driven from a real-time audio thread.
///
/// ```
/// use quell::{Config, Denoiser};
///
/// let mut denoiser = Denoiser::new(Config::new(16_000)).unwrap();
/// let input = vec![0.0f32; denoiser.frame_size()];
/// let mut output = vec![0.0f32; denoiser.frame_size()];
/// let info = denoiser.process_frame(&input, &mut output);
/// assert!(info.speech_probability < 0.5);
/// ```
#[derive(Debug)]
pub struct Denoiser {
    config: Config,
    stft: Stft,
    stat: StatSuppressor,
    /// Scratch memory of a stream whose frames are too large for the stack;
    /// empty otherwise.
    scratch: Box<[f32]>,
    kernel: Kernel,
    /// Set while [`prime`](Self::prime) has the analysis state in use.
    priming: bool,
}

impl Denoiser {
    /// Create a suppressor.
    pub fn new(config: Config) -> Result<Self, Error> {
        config.validate()?;
        let plan = Plan::get(config.sample_rate)?;
        let bins = plan.bins();
        let need = scratch_len(plan.hop(), plan.transform_size());
        let floor = db_to_amplitude(-config.attenuation_limit_db);
        Ok(Self {
            stft: Stft::new(plan),
            stat: StatSuppressor::new(bins, floor),
            scratch: if need > STACK_LARGE {
                vec![0.0; need].into_boxed_slice()
            } else {
                Box::default()
            },
            kernel: kernel(),
            priming: false,
            config,
        })
    }

    /// The settings this suppressor was built with.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Sample rate in Hz.
    pub fn sample_rate(&self) -> u32 {
        self.config.sample_rate
    }

    /// Samples per frame (10 ms of audio).
    #[inline]
    pub fn frame_size(&self) -> usize {
        self.stft.plan().hop()
    }

    /// Delay between input and output, in samples (10 ms).
    #[inline]
    pub fn latency_samples(&self) -> usize {
        self.stft.plan().hop()
    }

    /// Change the attenuation limit while running.
    pub fn set_attenuation_limit_db(&mut self, db: f32) -> Result<(), Error> {
        let mut config = self.config.clone();
        config.attenuation_limit_db = db;
        config.validate()?;
        self.stat.set_floor_gain(db_to_amplitude(-db));
        self.config = config;
        Ok(())
    }

    /// Turn the cut of rumble below 50 Hz on or off while running.
    pub fn set_high_pass(&mut self, on: bool) {
        self.config.high_pass = on;
    }

    /// Run the portable code path even when a faster one is available.
    /// For tests and benchmarks.
    #[doc(hidden)]
    pub fn force_portable(&mut self) {
        self.kernel = Kernel::Portable;
    }

    /// Forget everything about the stream: buffered audio and noise profile.
    pub fn reset(&mut self) {
        self.stft.reset();
        self.stat.reset();
        self.priming = false;
    }

    /// Learn the noise floor from `audio` without producing any output.
    ///
    /// A new stream is assumed to open with background noise alone, which
    /// costs the first syllable if somebody is already speaking. Where the
    /// opening seconds are at hand before they must be played, as with a
    /// file, pass them here first and then process them as usual: the
    /// suppressor then starts with a settled noise profile. Audio captured
    /// earlier from the same source serves as well. A few seconds are
    /// enough.
    ///
    /// The audio may be passed in consecutive pieces over several calls;
    /// only whole frames of each piece are used. Call this before the first
    /// frame or right after [`reset`](Self::reset): priming in the middle of
    /// a stream interrupts it.
    pub fn prime(&mut self, audio: &[f32]) {
        let hop = self.frame_size();
        if !self.priming {
            self.stft.reset();
            self.priming = true;
        }
        for frame in audio.chunks_exact(hop) {
            self.dispatch(Io::Observe(frame));
        }
    }

    /// Forget the audio seen while priming, but not what was learned from
    /// it, before the first frame is processed.
    #[inline(always)]
    fn end_priming(&mut self) {
        if self.priming {
            self.stft.reset();
            self.priming = false;
        }
    }

    /// Process one frame. Both slices must hold exactly
    /// [`frame_size`](Self::frame_size) samples in the range -1 to 1.
    ///
    /// # Panics
    /// If either slice has the wrong length.
    #[inline]
    pub fn process_frame(&mut self, input: &[f32], output: &mut [f32]) -> FrameInfo {
        let hop = self.frame_size();
        assert_eq!(input.len(), hop, "input must be exactly one frame");
        assert_eq!(output.len(), hop, "output must be exactly one frame");
        self.end_priming();
        self.dispatch(Io::Separate(input, output))
    }

    /// Process one frame in place.
    ///
    /// # Panics
    /// If the slice is not exactly one frame long.
    #[inline]
    pub fn process_frame_in_place(&mut self, frame: &mut [f32]) -> FrameInfo {
        assert_eq!(frame.len(), self.frame_size(), "must be exactly one frame");
        self.end_priming();
        self.dispatch(Io::InPlace(frame))
    }

    /// Process one frame of 16-bit PCM.
    ///
    /// # Panics
    /// If either slice has the wrong length.
    #[inline]
    pub fn process_frame_i16(&mut self, input: &[i16], output: &mut [i16]) -> FrameInfo {
        let hop = self.frame_size();
        assert_eq!(input.len(), hop, "input must be exactly one frame");
        assert_eq!(output.len(), hop, "output must be exactly one frame");
        self.end_priming();
        self.dispatch(Io::Pcm16(input, output))
    }

    /// Process one frame of 16-bit PCM in place.
    ///
    /// # Panics
    /// If the slice is not exactly one frame long.
    #[inline]
    pub fn process_frame_i16_in_place(&mut self, frame: &mut [i16]) -> FrameInfo {
        assert_eq!(frame.len(), self.frame_size(), "must be exactly one frame");
        self.end_priming();
        self.dispatch(Io::Pcm16InPlace(frame))
    }

    /// Run one frame with scratch memory of the size its sample rate calls
    /// for.
    #[inline]
    fn dispatch(&mut self, io: Io<'_>) -> FrameInfo {
        let plan = self.stft.plan();
        let need = scratch_len(plan.hop(), plan.transform_size());
        if need <= STACK_SMALL {
            self.on_stack::<STACK_SMALL>(io)
        } else if need <= STACK_MEDIUM {
            self.on_stack::<STACK_MEDIUM>(io)
        } else if need <= STACK_LARGE {
            self.on_stack::<STACK_LARGE>(io)
        } else {
            let mut scratch = std::mem::take(&mut self.scratch);
            let info = self.frame(io, &mut scratch);
            self.scratch = scratch;
            info
        }
    }

    /// Not inlined, so that a call takes no more stack than its own size
    /// needs.
    #[inline(never)]
    fn on_stack<const LEN: usize>(&mut self, io: Io<'_>) -> FrameInfo {
        let mut scratch = OnStack([0.0f32; LEN]);
        self.frame(io, &mut scratch.0)
    }

    #[inline(always)]
    fn frame(&mut self, io: Io<'_>, scratch: &mut [f32]) -> FrameInfo {
        match self.kernel {
            Kernel::Portable => self.frame_portable(io, scratch),
            #[cfg(target_arch = "x86_64")]
            // SAFETY: this variant is only selected after the CPU reported
            // AVX2 and FMA support.
            Kernel::Avx2 => unsafe { self.frame_avx2(io, scratch) },
        }
    }

    #[inline(never)]
    fn frame_portable(&mut self, io: Io<'_>, scratch: &mut [f32]) -> FrameInfo {
        self.run(io, scratch)
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn frame_avx2(&mut self, io: Io<'_>, scratch: &mut [f32]) -> FrameInfo {
        self.run(io, scratch)
    }

    /// The whole per-frame pipeline. It is force-inlined into each variant
    /// above so that the compiler vectorises it for that instruction set,
    /// and written so that each stage appears in it once.
    #[inline(always)]
    fn run(&mut self, io: Io<'_>, scratch: &mut [f32]) -> FrameInfo {
        let plan = self.stft.plan();
        let (hop, bins) = (plan.hop(), plan.bins());
        let transform_len = aligned(plan.scratch_len());
        let (re, scratch) = scratch.split_at_mut(aligned(bins));
        let (im, scratch) = scratch.split_at_mut(aligned(bins));
        let (power, scratch) = scratch.split_at_mut(aligned(bins));
        let (gain, scratch) = scratch.split_at_mut(aligned(bins));
        let (pcm, scratch) = scratch.split_at_mut(aligned(hop));
        let (transform, suppressor) = scratch.split_at_mut(transform_len);
        let (re, im) = (&mut re[..bins], &mut im[..bins]);
        let (power, gain) = (&mut power[..bins], &mut gain[..bins]);
        let pcm = &mut pcm[..hop];

        let input: &[f32] = match &io {
            Io::Separate(input, _) | Io::Observe(input) => input,
            Io::InPlace(frame) => frame,
            Io::Pcm16(input, _) => {
                pcm::i16_to_f32(input, pcm);
                pcm
            }
            Io::Pcm16InPlace(frame) => {
                pcm::i16_to_f32(frame, pcm);
                pcm
            }
        };
        self.stft.analyze(input, re, im, transform);
        for k in 0..bins {
            power[k] = re[k] * re[k] + im[k] * im[k];
        }

        // Digital silence is passed through and teaches nothing.
        let silent = sum(power) <= SILENCE_POWER * bins as f32;
        if !silent {
            self.stat.observe(power);
        }
        let (output, pcm_output): (&mut [f32], Option<&mut [i16]>) = match io {
            Io::Separate(_, output) => (output, None),
            Io::InPlace(frame) => (frame, None),
            Io::Pcm16(_, output) | Io::Pcm16InPlace(output) => (pcm, Some(output)),
            Io::Observe(_) => return FrameInfo::default(),
        };

        let speech_probability = if silent {
            gain.fill(1.0);
            0.0
        } else {
            self.stat.gains(power, gain, suppressor)
        };
        if self.config.high_pass {
            for (g, &h) in gain.iter_mut().zip(HIGH_PASS.iter()) {
                *g *= h;
            }
        }
        for k in 0..bins {
            re[k] *= gain[k];
            im[k] *= gain[k];
        }

        self.stft.synthesize(re, im, output, transform);
        if let Some(pcm_output) = pcm_output {
            pcm::f32_to_i16(output, pcm_output);
        }
        FrameInfo { speech_probability }
    }
}

enum Io<'a> {
    Separate(&'a [f32], &'a mut [f32]),
    InPlace(&'a mut [f32]),
    Pcm16(&'a [i16], &'a mut [i16]),
    Pcm16InPlace(&'a mut [i16]),
    /// Analysis only, to learn the noise floor.
    Observe(&'a [f32]),
}
