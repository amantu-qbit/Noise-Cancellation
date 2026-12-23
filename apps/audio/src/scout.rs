//! Looks around for devices, every two seconds and whenever somebody asks.

use crate::controller::Mail;
use crate::microphone::VirtualMicrophone;
use crate::sound::Sound;
use crate::state::{Device, Devices, Kind, Microphone, Problem};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

/// Seconds between two looks. A look takes a few milliseconds and disturbs nobody.
const PERIOD: Duration = Duration::from_secs(2);

/// Something to do afterwards.
pub type Then = Box<dyn FnOnce() + Send>;

/// What there is.
pub type View = Result<(Devices, Microphone), Problem>;

/// The thread that looks. It ends, sooner or later, when this is dropped.
pub struct Scout(Sender<Option<Then>>);

impl Scout {
    pub fn start(
        sound: Arc<dyn Sound>,
        microphone: Arc<dyn VirtualMicrophone>,
        mail: Mail,
    ) -> Self {
        let (requests, inbox) = channel::<Option<Then>>();
        let look = move || {
            let mut last = None;
            let mut then: Option<Then> = None;
            loop {
                let view = sound.scan().map(|mut devices| {
                    let microphone = microphone.check(&mut devices);
                    (devices, microphone)
                });
                // Nobody is woken for what he knows.
                let news = (last.as_ref() != Some(&view)).then(|| view.clone());
                last = Some(view);
                if news.is_some() || then.is_some() {
                    mail.send(move |controller| controller.see(news, then));
                }
                then = match inbox.recv_timeout(PERIOD) {
                    Ok(then) => then,
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                };
            }
        };
        let thread = thread::Builder::new().name("quell scout".into());
        thread
            .spawn(look)
            .expect("the system has room for a thread");
        Self(requests)
    }

    /// Look now, and do `then` when the state says what there is.
    pub fn look(&self, then: Option<Then>) {
        let _ = self.0.send(then);
    }
}

/// See to it that one of the devices stands for the default. If the system's own is not among
/// them, because it is ours or can only be listened to, the one that was `usual` before is taken,
/// and otherwise the one that a person would most likely choose.
pub fn settle(devices: &mut [Device], usual: &mut Option<String>) {
    let sensible = |device: &&mut Device| match device.kind {
        Kind::Headset => 0,
        Kind::Usb => 1,
        Kind::Builtin => 2,
        // Its microphone makes everything it plays sound like a telephone.
        Kind::Bluetooth => 3,
        Kind::Other => 4,
        Kind::Virtual => 5,
    };
    if let Some(device) = devices.iter().find(|device| device.default) {
        *usual = Some(device.id.clone());
    } else if let Some(device) = devices
        .iter_mut()
        .find(|device| Some(&device.id) == usual.as_ref())
    {
        device.default = true;
    } else if let Some(device) = devices.iter_mut().min_by_key(sensible) {
        device.default = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id: &str, kind: Kind, default: bool) -> Device {
        Device {
            id: id.into(),
            name: id.into(),
            default,
            kind,
        }
    }

    fn default(devices: &[Device]) -> Vec<&str> {
        devices
            .iter()
            .filter(|device| device.default)
            .map(|device| device.id.as_str())
            .collect()
    }

    #[test]
    fn the_default_is_the_systems_or_the_usual_or_the_most_sensible() {
        use Kind::*;
        let mut usual = None;
        let there = || {
            [
                device("a", Virtual, false),
                device("b", Builtin, false),
                device("c", Usb, false),
            ]
        };
        let mut devices = there();
        settle(&mut devices, &mut usual);
        assert_eq!(default(&devices), ["c"], "nothing is known, so by kind");
        let mut devices = there();
        devices[1].default = true;
        settle(&mut devices, &mut usual);
        assert_eq!(default(&devices), ["b"], "the system has its own");
        let mut devices = there();
        settle(&mut devices, &mut usual);
        assert_eq!(default(&devices), ["b"], "as it was before");
        let mut devices = [device("a", Virtual, false), device("d", Bluetooth, false)];
        settle(&mut devices, &mut usual);
        assert_eq!(default(&devices), ["d"], "the usual one is gone");
        settle(&mut [], &mut usual);
    }
}
