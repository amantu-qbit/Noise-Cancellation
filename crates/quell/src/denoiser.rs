//! The frame-level noise suppressor.

use crate::fastmath::db_to_amplitude;
use crate::fft::Complex;
use crate::pcm;
use crate::spectral::{sum, StatSuppressor};
use crate::stft::{Plan, Stft};
use crate::Error;
use std::sync::OnceLock;

/// Frames whose mean bin power is below this are digital silence: they are
/// passed through and do not disturb the noise estimate.
const SILENCE_POWER: f32 = 1e-14;

/// Static gains applied to the lowest bins (0 and 50 Hz) when the high-pass
/// option is on: removes DC and rumble without touching the fundamental of a
/// low voice.
const HIGH_PASS: [f32; 2] = [0.0, 0.5];

/// Settings for a [`Denoiser`].
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Sample rate in Hz. 8, 16, 24, 32, 44.1 and 48 kHz are the common
    /// choices; any rate from 8 kHz to 192 kHz that is a multiple of 100 Hz
    /// with small prime factors works.
    pub sample_rate: u32,
    /// The most that noise is attenuated, in dB. Lower values leave more of
    /// the background in place and sound more natural; higher values are more
    /// aggressive.
    pub attenuation_limit_db: f32,
    /// Remove DC and rumble below roughly 50 Hz.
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
    spectrum: Box<[Complex]>,
    power: Box<[f32]>,
    gain: Box<[f32]>,
    stat: StatSuppressor,
    pcm: Box<[f32]>,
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
        let hop = plan.hop();
        let floor = db_to_amplitude(-config.attenuation_limit_db);
        Ok(Self {
            stft: Stft::new(plan),
            spectrum: vec![Complex::ZERO; bins].into_boxed_slice(),
            power: vec![0.0; bins].into_boxed_slice(),
            gain: vec![1.0; bins].into_boxed_slice(),
            stat: StatSuppressor::new(bins, floor),
            pcm: vec![0.0; hop].into_boxed_slice(),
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
        self.gain.fill(1.0);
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

    #[inline]
    fn dispatch(&mut self, io: Io<'_>) -> FrameInfo {
        match self.kernel {
            Kernel::Portable => self.run_portable(io),
            #[cfg(target_arch = "x86_64")]
            // SAFETY: this variant is only selected after the CPU reported
            // AVX2 and FMA support.
            Kernel::Avx2 => unsafe { self.run_avx2(io) },
        }
    }

    fn run_portable(&mut self, io: Io<'_>) -> FrameInfo {
        self.run(io)
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn run_avx2(&mut self, io: Io<'_>) -> FrameInfo {
        self.run(io)
    }

    /// The whole per-frame pipeline. It is force-inlined into each variant
    /// above so that the compiler vectorises it for that instruction set.
    #[inline(always)]
    fn run(&mut self, io: Io<'_>) -> FrameInfo {
        match io {
            Io::Separate(input, output) => {
                self.stft.analyze(input, &mut self.spectrum);
                let info = self.suppress();
                self.stft.synthesize(&self.spectrum, output);
                info
            }
            Io::InPlace(frame) => {
                self.stft.analyze(frame, &mut self.spectrum);
                let info = self.suppress();
                self.stft.synthesize(&self.spectrum, frame);
                info
            }
            Io::Pcm16(input, output) => {
                pcm::i16_to_f32(input, &mut self.pcm);
                self.stft.analyze(&self.pcm, &mut self.spectrum);
                let info = self.suppress();
                self.stft.synthesize(&self.spectrum, &mut self.pcm);
                pcm::f32_to_i16(&self.pcm, output);
                info
            }
            Io::Observe(input) => {
                self.stft.analyze(input, &mut self.spectrum);
                let bins = self.spectrum.len();
                let spectrum = &self.spectrum[..bins];
                let power = &mut self.power[..bins];
                for k in 0..bins {
                    power[k] = spectrum[k].norm_sqr();
                }
                if sum(power) > SILENCE_POWER * bins as f32 {
                    self.stat.observe(power);
                }
                FrameInfo {
                    speech_probability: 0.0,
                }
            }
        }
    }

    /// Estimate and apply the per-bin gains to `self.spectrum`.
    #[inline(always)]
    fn suppress(&mut self) -> FrameInfo {
        let bins = self.spectrum.len();
        let spectrum = &mut self.spectrum[..bins];
        let power = &mut self.power[..bins];
        let gain = &mut self.gain[..bins];

        for k in 0..bins {
            power[k] = spectrum[k].norm_sqr();
        }

        let speech_probability = if sum(power) <= SILENCE_POWER * bins as f32 {
            gain.fill(1.0);
            0.0
        } else {
            self.stat.update(power, gain)
        };

        if self.config.high_pass {
            for (g, &h) in gain.iter_mut().zip(HIGH_PASS.iter()) {
                *g *= h;
            }
        }

        for k in 0..bins {
            spectrum[k] = spectrum[k].scale(gain[k]);
        }

        FrameInfo { speech_probability }
    }
}

enum Io<'a> {
    Separate(&'a [f32], &'a mut [f32]),
    InPlace(&'a mut [f32]),
    Pcm16(&'a [i16], &'a mut [i16]),
    /// Analysis only, to learn the noise floor.
    Observe(&'a [f32]),
}
