//! The Quell microphone for macOS: an audio server plug-in.
//!
//! Core Audio loads the plug-in into a process of its own and gets two devices from it:
//!
//! * **Quell Microphone**, which people choose in their call app, and
//! * a hidden output, the **feed**, into which Quell plays the cleaned sound.
//!
//! What is played into the feed at one sample time is recorded from the microphone [`DELAY`]
//! frames later. Both devices share one [clock](clock::Clock) and one ring of samples, so nothing
//! has to be converted, and nothing can drift apart.
//!
//! * [`abi`] is Apple's side of it: constants, structures and the table of functions.
//! * `driver` holds the functions that Core Audio calls through that table.
//! * `objects` says what the plug-in, the devices and their streams answer when asked about
//!   themselves.
//! * [`system`] is the little that is needed from macOS. On other systems a stand-in takes its
//!   place, so that all the rest is tested there.

#![warn(missing_debug_implementations)]

pub mod abi;
pub mod clock;
mod driver;
mod objects;
mod ring;
#[cfg_attr(target_os = "macos", path = "system/mac.rs")]
#[cfg_attr(not(target_os = "macos"), path = "system/stand_in.rs")]
pub mod system;

pub use driver::quell_microphone_create;

/// By this Core Audio and apps find the microphone. Apps remember it as the chosen microphone.
pub const MICROPHONE_UID: &str = "QuellMicrophone";

/// By this Quell finds the hidden device that it plays into. It also stands for what may be played:
/// one channel of floats at [`SAMPLE_RATE`]. A device that takes something else needs another UID,
/// or versions of the app and the driver that do not belong together would misunderstand each other.
pub const FEED_UID: &str = "QuellMicrophoneFeed";

/// What the feed gives as its model, with the version of the driver at the end. Core Audio keeps the
/// firmware version of a device to itself, but tells its model to everybody.
pub const FEED_MODEL: &str = concat!("QuellMicrophoneFeed ", env!("CARGO_PKG_VERSION"));

/// What people look for in the list of microphones.
pub const MICROPHONE_NAME: &str = "Quell Microphone";

/// The identifier of the bundle, as in `Info.plist`.
pub const BUNDLE_ID: &str = "io.github.amantu-qbit.quell.microphone";

/// Samples per second, and the only rate there is.
///
/// It is what call apps work with. Any other rate would have to be set for both devices at once,
/// while Quell is playing. Apps that want another one get it from Core Audio's converters, as they
/// do for headsets, which have but one rate as well.
pub const SAMPLE_RATE: u32 = 48_000;

/// Frames from the feed to the microphone, 5.3 milliseconds.
///
/// Core Audio hands over what is played before it is due, and what is recorded after it was. So no
/// delay would do as long as every thread is woken in time. This is the time by which Quell may be
/// late without a gap in the sound.
pub const DELAY: u32 = 256;
