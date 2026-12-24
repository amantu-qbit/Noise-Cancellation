//! The engine room of the Quell desktop app: devices, noise removal while somebody speaks, the
//! microphone that other apps pick, trials, and files.
//!
//! The shell of the app makes an [`Engine`], passes on what the person does, and hands what comes
//! back to the window. No method waits for anything: the [`State`] tells what has become of it.
//!
//! ```no_run
//! use quell_audio::{Choices, Engine, Event};
//!
//! // Here the engine notes which microphone the system used before, in case it ends by force.
//! let usual = "usual-microphone.json".into();
//! let engine = Engine::new(Choices::default(), usual, |event| {
//!     if let Event::State(state) = event {
//!         println!("{:?}", state.live.status);
//!     }
//! });
//! engine.set_live(true);
//! ```
//!
//! # The way of the sound
//!
//! ```text
//! microphone ---> ring ---> work ---> pipe ---> Quell microphone ---> other apps
//! loudspeakers -> ring -----^  \----> pipe ---> loudspeakers, for whoever wants to listen
//! ```
//!
//! What the system calls when it has or needs sound does nothing but copy. The work is done by one
//! thread with raised priority, in frames of 10 ms at the rate of the microphone: the channels are
//! mixed, what the loudspeakers play is brought to the time of the microphone, the engine takes
//! the noise out, the meter looks on. No two devices have the same idea of a second, so a pipe
//! converts the rate with a ratio that follows the clocks, too slowly to be heard, and holds as
//! much sound as the unsteadiness of the devices demands, and no more. Nothing on this way
//! allocates memory or waits for a lock.
//!
//! A device may disappear, change its rate, or stop to deliver after a night's sleep. Whatever
//! ends or stands still is opened again, for as long as the person wants it.
//!
//! # What is left to the shell
//!
//! - Keep [`State::choices`] from one start to the next.
//! - Drop the engine whenever the app ends: that gives the default microphone back to the person.
//!   If the app may have been ended by force, [`Engine::tidy`] does so afterwards.
//! - Run only once at a time: there is one Quell microphone, and the app that ends takes it away.
//! - Tell with [`Engine::set_watched`] when the window is hidden, which saves the meter.
//! - Build without `panic = "abort"`: a damaged file that a decoder panics over fails like any
//!   other, but would end the app in the middle of a call with it.
//! - An error may be there whatever `live.status` is: a trial or a file that could not be played,
//!   or nothing to listen with. The next action takes it away. While `live.on` is true, the status
//!   is about the call alone.
//! - A file that is done may have an error as well, which tells what of it is missing or silent.
//! - Windows: the microphone is a virtual cable of somebody else. Show where to get it instead of
//!   calling [`Engine::microphone_install`], and call [`Engine::microphone_check`] afterwards.
//! - macOS: `NSMicrophoneUsageDescription` in `Info.plist`, without which the system ends the app,
//!   `NSAudioCaptureUsageDescription`, without which the loudspeakers cannot be recorded, and the
//!   entitlement `com.apple.security.device.audio-input`. The oldest version is macOS 14.2, since
//!   older ones lack a function that cpal is linked with. The driver of the microphone is expected
//!   at `Contents/Resources/Quell Microphone.driver`.

mod clean;
mod clock;
mod controller;
mod engine;
mod everywhere;
mod files;
mod live;
mod meter;
mod microphone;
mod mix;
mod number;
mod pipe;
mod player;
mod priority;
#[cfg(target_os = "linux")]
mod pulse;
mod reference;
mod resample;
mod ring;
mod scout;
mod slot;
mod sound;
mod state;
mod timeline;
mod trial;
mod work;

pub use controller::Figures;
pub use engine::Engine;
pub use state::*;
