//! On a Mac the microphone is a driver, which is installed once with the password of an
//! administrator. Only the app sees the end that sound is played into.

use super::VirtualMicrophone;
use crate::clock;
use crate::sound::{Begin, Lost, Sound, Stream, Supply};
use crate::state::{Code, Devices, Microphone, MicrophoneState, Problem};
use quell_feed::{self as feed, Error, Feed, State};
use std::path::PathBuf;
use std::sync::Arc;

/// Where the driver is in the app, seen from the program.
const BUNDLE: &str = "../Resources/Quell Microphone.driver";

/// Frames that are made at a time at the most.
const BLOCK: usize = 512;

pub struct Driver;

impl Driver {
    /// The driver takes the sound by a way of its own.
    pub fn new(_: Arc<dyn Sound>) -> Self {
        Self
    }
}

impl VirtualMicrophone for Driver {
    fn check(&self, devices: &mut Devices) -> Microphone {
        let ours = [feed::MICROPHONE_UID, feed::FEED_UID];
        devices
            .inputs
            .retain(|device| !ours.contains(&device.id.as_str()));
        devices
            .outputs
            .retain(|device| !ours.contains(&device.id.as_str()));
        let state = match feed::state() {
            State::Missing => MicrophoneState::Missing,
            State::NeedsRestart => MicrophoneState::NeedsRestart,
            State::Refused => MicrophoneState::Refused,
            State::Ready => MicrophoneState::Ready,
        };
        let ours = feed::version(&bundle());
        Microphone {
            state,
            outdated: ours.is_some() && feed::is_installed() && ours != feed::installed_version(),
            ..Default::default()
        }
    }

    fn input(&self) -> Option<String> {
        Some(feed::MICROPHONE_UID.into())
    }

    fn is_used(&self) -> bool {
        feed::is_in_use()
    }

    /// `lost` is of no use here: when Core Audio is started again, the feed just stands still.
    fn play(&self, begin: Begin<u32, Box<dyn Supply>>, _: Lost) -> Result<Stream, Problem> {
        let mut supply = begin(feed::SAMPLE_RATE);
        let mut frames = [[0.0; 2]; BLOCK];
        let render = move |samples: &mut [f32]| {
            let now = clock::now();
            for samples in samples.chunks_mut(BLOCK) {
                let frames = &mut frames[..samples.len()];
                supply.fill(now, frames);
                for (sample, [left, right]) in samples.iter_mut().zip(frames) {
                    *sample = 0.5 * (*left + *right);
                }
            }
        };
        Ok(Box::new(Feed::open(render).map_err(told)?))
    }

    fn install(&self) -> Result<(), Problem> {
        settled(feed::install(&bundle()))
    }

    fn remove(&self) -> Result<(), Problem> {
        settled(feed::remove())
    }
}

fn bundle() -> PathBuf {
    let program = std::env::current_exe().unwrap_or_default();
    program
        .parent()
        .map(|folder| folder.join(BUNDLE))
        .unwrap_or_default()
}

/// That the Mac has to be restarted is no failure, and the state says so anyway.
fn settled(result: Result<(), Error>) -> Result<(), Problem> {
    match result {
        Err(Error::NeedsRestart) => Ok(()),
        result => result.map_err(told),
    }
}

fn told(error: Error) -> Problem {
    match error {
        Error::Canceled => Problem::new(
            Code::Permission,
            "The password of an administrator is needed once.",
        ),
        Error::NotInstalled => {
            Problem::new(Code::NoOutput, "The Quell microphone is not set up yet.")
        }
        // Nobody can do anything about these but tell others, who need to know more.
        error => Problem::new(
            Code::Other,
            format!("The Quell microphone does not work: {error}."),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::fake::Computer;
    use crate::state::{Device, Kind};

    #[test]
    fn its_devices_are_never_shown() {
        let device = |id: &str| Device {
            id: id.into(),
            name: "Quell Microphone".into(),
            default: false,
            kind: Kind::Virtual,
        };
        let mut devices = Devices {
            inputs: vec![
                device("BuiltInMicrophoneDevice"),
                device(feed::MICROPHONE_UID),
            ],
            outputs: vec![device(feed::FEED_UID), device("BuiltInSpeakerDevice")],
        };
        let driver = Driver::new(Arc::new(Computer::default()));
        // The stand-in is never there.
        assert_eq!(driver.check(&mut devices).state, MicrophoneState::Missing);
        assert_eq!([devices.inputs.len(), devices.outputs.len()], [1, 1]);
        assert_eq!(devices.inputs[0].id, "BuiltInMicrophoneDevice");
        assert_eq!(driver.install().unwrap_err().code, Code::Other);
        assert!(driver.remove().is_ok());
    }

    #[test]
    fn what_went_wrong_is_told_in_the_words_of_the_app() {
        assert!(settled(Err(Error::NeedsRestart)).is_ok());
        assert_eq!(
            settled(Err(Error::Canceled)).unwrap_err().code,
            Code::Permission
        );
        assert_eq!(told(Error::NotInstalled).code, Code::NoOutput);
    }
}
