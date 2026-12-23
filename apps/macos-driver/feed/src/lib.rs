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
//! // dropped. [`is_in_use`](quell_feed::is_in_use) tells whether any of them does.
//! # drop(feed);
//! # Ok(())
//! # }
//! ```
//!
//! On other systems the crate compiles as well. There, the microphone is always missing.

#![warn(missing_docs, missing_debug_implementations)]

use std::path::{Path, PathBuf};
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

/// How the model of that device begins. The version of the driver follows.
#[cfg(any(target_os = "macos", test))]
const FEED_MODEL: &str = "QuellMicrophoneFeed ";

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
    /// It is installed, but Core Audio has left it out when the Mac was started, and will do so
    /// again. What remains is to [`remove`] it, or to try once more with [`install`].
    Refused,
    /// Apps can choose it, and [`Feed::open`] works.
    Ready,
}

/// How things stand with the microphone at this moment.
pub fn state() -> State {
    let Some(installed) = installed_version() else {
        return State::Missing;
    };
    state_of(&installed, system::loaded_driver(), system::was_left_out)
}

fn state_of(installed: &str, loaded: Option<Driver>, was_left_out: fn() -> bool) -> State {
    match loaded {
        Some(Driver { version }) if version.as_deref() == Some(installed) => State::Ready,
        None if was_left_out() => State::Refused,
        _ => State::NeedsRestart,
    }
}

/// A driver that Core Audio has loaded.
struct Driver {
    /// Only a driver that is older than this way of telling it has none.
    version: Option<String>,
}

/// Whether there is a driver in the place where ours belongs, be it a whole one or not.
pub fn is_installed() -> bool {
    cfg!(target_os = "macos") && place().exists()
}

/// The version of the driver in its place. If it differs from the [`version`] of the one that
/// comes with the app, it is time for an update, which is done with [`install`].
pub fn installed_version() -> Option<String> {
    if cfg!(target_os = "macos") {
        version(&place())
    } else {
        None
    }
}

fn place() -> PathBuf {
    Path::new(FOLDER).join(BUNDLE)
}

/// Whether some app records from the microphone at this moment.
///
/// As long as a [`Feed`] is open, the Mac does not go to sleep by itself, and as long as the app
/// records from a real microphone, it shows that to the person. So neither should be open for
/// longer than somebody listens. The question costs little, and may be asked a few times a second.
pub fn is_in_use() -> bool {
    system::is_in_use()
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
    if is_installed() || system::loaded_driver().is_some() {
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
        let version = quell_microphone::FEED_MODEL.strip_prefix(FEED_MODEL);
        assert!(version.is_some_and(|version| version.starts_with(|c: char| c.is_ascii_digit())));
    }

    #[test]
    fn only_the_installed_driver_makes_the_microphone_ready() {
        let loaded = |version: Option<&str>| {
            Some(Driver {
                version: version.map(str::to_owned),
            })
        };
        let state = |loaded| state_of("0.2.0", loaded, || true);
        assert_eq!(state(loaded(Some("0.2.0"))), State::Ready);
        // After an update, as long as the old driver still runs.
        assert_eq!(state(loaded(Some("0.1.0"))), State::NeedsRestart);
        assert_eq!(state(loaded(None)), State::NeedsRestart);
        assert_eq!(state(None), State::Refused);
        assert_eq!(state_of("0.2.0", None, || false), State::NeedsRestart);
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
