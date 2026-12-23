//! The app's side of the Quell microphone on a Mac: installs its driver, plays into it, and takes
//! it away again.
//!
//! ```no_run
//! use quell_feed::{Feed, State};
//! use std::path::Path;
//!
//! # fn next_samples(_: &mut [f32]) {}
//! # fn main() -> Result<(), quell_feed::Error> {
//! let bundle = Path::new("/Applications/Quell.app/Contents/Resources/Quell Microphone.driver");
//! if quell_feed::state() == State::Missing {
//!     quell_feed::install(bundle)?;
//! }
//! let feed = Feed::open(|samples| next_samples(samples))?;
//! // Other apps now record from the microphone what `next_samples` makes, until the feed is
//! // dropped.
//! # drop(feed);
//! # Ok(())
//! # }
//! ```
//!
//! On other systems the crate compiles as well. There, the microphone is always missing.

#![warn(missing_docs, missing_debug_implementations)]

use std::path::Path;
use std::{fmt, fs, io};

#[cfg(target_os = "macos")]
mod core_audio;
// What does not need a Mac is tested on other systems as well.
#[cfg(any(target_os = "macos", all(test, unix)))]
mod change;
#[cfg(any(target_os = "macos", test))]
mod player;
#[cfg_attr(target_os = "macos", path = "system/mac.rs")]
#[cfg_attr(not(target_os = "macos"), path = "system/stand_in.rs")]
mod system;

/// The UID of the microphone that other apps choose. The app itself must never record from it, or
/// it would hear nothing but itself.
pub const MICROPHONE_UID: &str = "QuellMicrophone";

/// The UID of the hidden device that the app plays into.
pub const FEED_UID: &str = "QuellMicrophoneFeed";

/// Samples per second of the sound that [`Feed::open`] asks for.
pub const SAMPLE_RATE: u32 = 48_000;

/// Where Core Audio looks for drivers.
const FOLDER: &str = "/Library/Audio/Plug-Ins/HAL";

/// The name of the driver in [`FOLDER`].
const BUNDLE: &str = "Quell Microphone.driver";

/// Fills blocks of sound.
type Render = Box<dyn FnMut(&mut [f32]) + Send>;

/// How things stand with the microphone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// It is not installed.
    Missing,
    /// It is installed, but Core Audio has not loaded it yet, or still has another version. This
    /// is so for some seconds after a change. If it stays so, only a restart of the Mac helps.
    NeedsRestart,
    /// Apps can choose it, and [`Feed::open`] works.
    Ready,
}

/// How things stand with the microphone at this moment.
pub fn state() -> State {
    let Some(installed) = installed_version() else {
        return State::Missing;
    };
    // A driver whose version Core Audio does not tell is taken for the right one.
    let is_right = |version: Option<String>| version.is_none_or(|version| version == installed);
    if system::loaded_driver().is_some_and(|driver| is_right(driver.version)) {
        State::Ready
    } else {
        State::NeedsRestart
    }
}

/// Whether the driver of the microphone is in its place.
pub fn is_installed() -> bool {
    installed_version().is_some()
}

/// The version of the driver in its place. If it differs from the [`version`] of the one that
/// comes with the app, it is time for an update, which is done with [`install`].
pub fn installed_version() -> Option<String> {
    if cfg!(target_os = "macos") {
        version(&Path::new(FOLDER).join(BUNDLE))
    } else {
        None
    }
}

/// The version of the driver in `bundle`, `None` if there is no driver.
pub fn version(bundle: &Path) -> Option<String> {
    // The file was made by `bundle.sh`, which spares us a parser for property lists.
    let list = fs::read_to_string(bundle.join("Contents/Info.plist")).ok()?;
    let (_, rest) = list.split_once("<key>CFBundleShortVersionString</key>")?;
    let (_, rest) = rest.split_once("<string>")?;
    let (version, _) = rest.split_once("</string>")?;
    Some(version.to_owned())
}

/// Installs the driver in `bundle`, or replaces the one that is installed.
///
/// macOS asks for the password of an administrator, once. Core Audio is started again, which
/// interrupts all sound on the Mac for about a second and ends every [`Feed`], so better drop it
/// before. The call returns when the microphone is there. This can take half a minute, and as long
/// as the person needs for the password, so it belongs on a thread of its own.
///
/// # Errors
/// [`Error::Canceled`] if nobody typed a password, and [`Error::NeedsRestart`] if the driver is in
/// its place but does not appear.
pub fn install(bundle: &Path) -> Result<(), Error> {
    if version(bundle).is_none() {
        let message = format!("{} is no driver", bundle.display());
        return Err(Error::Files(io::Error::new(
            io::ErrorKind::NotFound,
            message,
        )));
    }
    system::install(bundle)
}

/// Takes the microphone off the Mac. All that is said about [`install`] is true of this, too.
///
/// # Errors
/// [`Error::Canceled`] if nobody typed a password, and [`Error::NeedsRestart`] if the driver is
/// gone from its place but its devices do not disappear.
pub fn remove() -> Result<(), Error> {
    if is_installed() {
        system::remove()
    } else {
        Ok(())
    }
}

/// Sound on its way into the microphone, until it is dropped.
#[derive(Debug)]
pub struct Feed(system::Feed);

impl Feed {
    /// Begins to play into the microphone. `render` is called for every block of sound and fills
    /// it with samples of one channel at [`SAMPLE_RATE`]. A block mostly has 480 of them.
    ///
    /// It is called on a thread that must not wait for anything, so `render` neither locks nor
    /// allocates. Once the feed is dropped, `render` is dropped as well and not called any more.
    ///
    /// # Errors
    /// [`Error::NotInstalled`] if Core Audio does not know the microphone.
    pub fn open(render: impl FnMut(&mut [f32]) + Send + 'static) -> Result<Self, Error> {
        system::Feed::open(Box::new(render)).map(Self)
    }

    /// Whether Core Audio still asks for sound. It stops doing so for good when it is started
    /// again, for example because another driver was installed. The feed is then to be opened anew.
    pub fn is_running(&self) -> bool {
        self.0.is_running()
    }
}

// The thread that opens a feed need not be the one that drops it.
const _: fn() = || {
    fn is_send<T: Send>() {}
    is_send::<Feed>();
};

/// What can go wrong.
#[derive(Debug)]
pub enum Error {
    /// The microphone is not installed, or Core Audio has not loaded its driver.
    NotInstalled,
    /// Nobody gave the permission of an administrator.
    Canceled,
    /// Everything is in place, but Core Audio takes notice only after a restart of the Mac.
    NeedsRestart,
    /// This is not a Mac.
    Unsupported,
    /// The driver that comes with the app could not be read or copied.
    Files(io::Error),
    /// macOS did not carry out the change, for this reason.
    Refused(String),
    /// A function of Core Audio failed.
    CoreAudio {
        /// Its name.
        function: &'static str,
        /// What it returned.
        status: i32,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::NotInstalled => f.write_str("the Quell microphone is not installed"),
            Self::Canceled => f.write_str("the permission of an administrator was not given"),
            Self::NeedsRestart => f.write_str("the Mac has to be restarted for the change"),
            Self::Unsupported => f.write_str("this microphone is for Macs only"),
            Self::Files(error) => write!(f, "the driver cannot be copied: {error}"),
            Self::Refused(reason) => write!(f, "macOS refused the change: {reason}"),
            Self::CoreAudio { function, status } => {
                write!(f, "{function} failed with {status}")?;
                // Most of these numbers are four letters, by which they are easier to look up.
                let letters = status.to_be_bytes();
                if letters.iter().all(|letter| (b' '..=b'~').contains(letter)) {
                    write!(f, " ('{}')", letters.escape_ascii())?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Files(error) => Some(error),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_and_the_driver_agree() {
        assert_eq!(MICROPHONE_UID, quell_microphone::MICROPHONE_UID);
        assert_eq!(FEED_UID, quell_microphone::FEED_UID);
        assert_eq!(SAMPLE_RATE, quell_microphone::SAMPLE_RATE);
    }

    #[test]
    fn errors_are_told_in_words() {
        let function = "AudioDeviceStart";
        let told = |status| Error::CoreAudio { function, status }.to_string();
        assert_eq!(
            told(0x21646576),
            "AudioDeviceStart failed with 560227702 ('!dev')"
        );
        assert_eq!(told(-50), "AudioDeviceStart failed with -50");
        let error = install(Path::new("/nowhere")).expect_err("no driver");
        assert_eq!(
            error.to_string(),
            "the driver cannot be copied: /nowhere is no driver"
        );
    }
}
