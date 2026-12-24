//! # Quell
//!
//! A real-time engine that takes noise and echo out of a microphone.
//!
//! * **Two models** – a neural one that removes most kinds of noise, though
//!   not other voices, and a statistical one that removes steady noise for a
//!   fraction of the work; see [`Model`].
//! * **Echo cancellation** – what a loudspeaker plays into the microphone is
//!   taken out, wherever the engine is told what that is; see
//!   [`Denoiser::play`].
//! * **Voice enhancement** – a voice sounds natural and evenly loud, whatever
//!   microphone it comes through; see [`Config::voice_enhancement`].
//! * **Low latency** – 10 ms frames, 20 ms of delay, or 10 ms with the
//!   statistical model.
//! * **Cheap** – a frame takes microseconds on one core, with no heap
//!   allocation, locking or system calls on the audio path.
//! * **Self-contained** – pure Rust with no dependencies; SIMD variants are
//!   selected at run time, so one binary runs well on any CPU.
//! * **Any telephony or conferencing rate** – 8, 16, 24, 32, 44.1 and 48 kHz.
//!
//! The simplest entry point is [`Denoiser`], which processes exact 10 ms
//! frames. [`StreamDenoiser`] accepts chunks of any size, and
//! [`MultiChannelDenoiser`] handles interleaved multi-channel audio.
//!
//! ```
//! use quell::{Alignment, Config, StreamDenoiser};
//!
//! let mut stream = StreamDenoiser::new(Config::new(48_000), Alignment::Aligned).unwrap();
//! let noisy = vec![0.0f32; 48_000];
//! let mut clean = Vec::new();
//! stream.process(&noisy, &mut clean);
//! stream.finish(&mut clean);
//! assert_eq!(clean.len(), noisy.len());
//! ```

#![warn(missing_debug_implementations)]
// Index loops over equal-length slices are used deliberately on the hot
// path: they are what the auto-vectoriser handles best.
#![allow(clippy::needless_range_loop)]
// `x.max(a).min(b)` is used instead of `clamp` where a NaN must collapse to a
// bound rather than propagate into filter state.
#![allow(clippy::manual_clamp)]

mod denoiser;
mod echo;
pub mod fastmath;
pub mod fft;
mod lanes;
mod neural;
pub mod pcm;
mod simd;
mod spectral;
pub mod stft;
mod stream;
pub mod synth;
#[doc(hidden)]
pub mod training;
mod voice;
pub mod wav;

pub use denoiser::{simd_backend, Config, Denoiser, FrameInfo, Model};
pub use stft::is_supported_sample_rate;
pub use stream::{Alignment, MultiChannelDenoiser, StreamDenoiser};
pub use voice::LearnedVoice;

/// Crate version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Compiles and runs the Rust examples of the documentation with the doc tests.
#[cfg(doctest)]
#[doc = include_str!("../../../docs/library.md")]
#[doc = include_str!("../README.md")]
struct DocumentationExamples;

/// Errors reported when building a suppressor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The sample rate cannot be processed.
    UnsupportedSampleRate(u32),
    /// A setting is out of range.
    InvalidConfig(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::UnsupportedSampleRate(rate) => write!(
                f,
                "unsupported sample rate {rate} Hz (supported: 8000, 16000, 24000, 32000, 44100, \
                 48000 and other multiples of 100 Hz from 8 kHz to 192 kHz)"
            ),
            Error::InvalidConfig(what) => write!(f, "invalid configuration: {what}"),
        }
    }
}

impl std::error::Error for Error {}
