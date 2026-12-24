//! On Windows the microphone is one end of a virtual cable, which the person installs: what is
//! played into one end comes out of the other, and apps see that as a microphone.

use super::VirtualMicrophone;
use crate::everywhere::{default, Defaults};
use crate::scout::settle;
use crate::sound::{Begin, Lost, Sound, Stream, Supply};
use crate::state::{Code, Device, Devices, Kind, Microphone, MicrophoneState, Problem};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// A cable of the kind that people have.
struct Make {
    /// Name of its driver, the end of the names of its devices, in brackets. Windows puts a number
    /// in front of it if it was installed twice, and nobody can change it.
    driver: &'static str,
    /// What its ends are called otherwise. People can change that, and Windows may translate it.
    play: &'static str,
    record: &'static str,
}

/// The best one first. Mixers like Voicemeeter are not among them: they pass sound on only when
/// somebody has set them up to do so.
const MAKES: [Make; 9] = [
    make("VB-Audio Virtual Cable", "CABLE Input", "CABLE Output"),
    make("Unitra Virtual Audio Cable", "Speakers", "Microphone Array"),
    make(
        "VB-Audio Hi-Fi Cable",
        "Hi-Fi Cable Input",
        "Hi-Fi Cable Output",
    ),
    make("VB-Audio Cable A", "CABLE-A Input", "CABLE-A Output"),
    make("VB-Audio Cable B", "CABLE-B Input", "CABLE-B Output"),
    make("VB-Audio Cable C", "CABLE-C Input", "CABLE-C Output"),
    make("VB-Audio Cable D", "CABLE-D Input", "CABLE-D Output"),
    make("Virtual Audio Cable", "Line 1", "Line 1"),
    // Comes with Steam, which needs it only while a game is played from afar.
    make("Steam Streaming Microphone", "Speakers", "Microphone"),
];

const fn make(driver: &'static str, play: &'static str, record: &'static str) -> Make {
    Make {
        driver,
        play,
        record,
    }
}

impl Make {
    /// Whether a device is one end of this cable.
    fn owns(&self, device: &Device) -> bool {
        device
            .name
            .strip_suffix(')')
            .is_some_and(|name| name.ends_with(self.driver))
    }

    /// The end that is usually called `name`: the one with this name, or the only one there is.
    fn end<'a>(&self, devices: &'a [Device], name: &str) -> Option<&'a Device> {
        let ours = || devices.iter().filter(|device| self.owns(device));
        // A second end, for 16 channels, does not lead to the microphone in the same way.
        let mut others = ours().filter(|device| !device.name.contains("16"));
        let only = others.next().filter(|_| others.next().is_none());
        ours().find(|device| device.name.starts_with(name)).or(only)
    }
}

/// The cable that this computer has.
pub struct Cable {
    sound: Arc<dyn Sound>,
    ends: Mutex<Option<Ends>>,
    /// The output that was the default before the cable.
    usual: Mutex<Option<String>>,
    /// Whether the cable has been the default output since the app began, and was put aside.
    put_right: AtomicBool,
}

/// The ids of the end to play into, and of the one that others record from.
#[derive(Clone)]
struct Ends {
    play: String,
    record: String,
}

impl Cable {
    pub fn new(sound: Arc<dyn Sound>) -> Self {
        Self {
            sound,
            ends: Mutex::new(None),
            usual: Mutex::new(None),
            put_right: AtomicBool::new(false),
        }
    }

    fn ends(&self) -> MutexGuard<'_, Option<Ends>> {
        self.ends.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Make another one of the `outputs` the default wherever one of the `cables` is it: the setup
    /// of a cable does that, and then nobody hears the computer any more. It is done only once.
    /// Whoever chooses the cable again after that knows why. Returns whether anything was changed.
    fn put_right(&self, cables: &[String], outputs: &[Device]) -> bool {
        let mut outputs = outputs.to_vec();
        let mut usual = self.usual.lock().unwrap_or_else(PoisonError::into_inner);
        // Nobody hears what is played to another cable either.
        outputs.retain(|device| {
            let is_usual = device.default || Some(&device.id) == usual.as_ref();
            is_usual || device.kind != Kind::Virtual
        });
        settle(&mut outputs, &mut usual);
        let Some(output) = default(&outputs) else {
            return false;
        };
        if self.put_right.load(Relaxed) {
            return false;
        }
        let Ok(now) = self.sound.default_outputs() else {
            return false;
        };
        let instead = |now: Option<String>| {
            now.filter(|now| cables.contains(now))
                .map(|_| output.clone())
        };
        let defaults = Defaults {
            general: instead(now.general),
            calls: instead(now.calls),
        };
        if defaults == Defaults::default() {
            return false;
        }
        self.put_right.store(true, Relaxed);
        self.sound.set_defaults(&defaults).is_ok()
    }
}

impl VirtualMicrophone for Cable {
    fn check(&self, devices: &mut Devices) -> Microphone {
        let found = MAKES.iter().find_map(|make| {
            let play = make.end(&devices.outputs, make.play)?.id.clone();
            let record = make.end(&devices.inputs, make.record)?;
            let (record, name) = (record.id.clone(), record.name.clone());
            Some((make, name, Ends { play, record }))
        });
        let mut ends = self.ends();
        let Some((make, name, found)) = found else {
            *ends = None;
            return Microphone::default();
        };
        let owned = devices.outputs.iter().filter(|device| make.owns(device));
        // Windows does this now and then when a cable is installed.
        let mut plays_system = owned.clone().any(|device| device.default);
        let owned: Vec<String> = owned.map(|device| device.id.clone()).collect();
        *ends = Some(found);
        // Else the clean sound could go round in a circle.
        devices.inputs.retain(|device| !make.owns(device));
        devices.outputs.retain(|device| !make.owns(device));
        drop(ends);
        plays_system &= !self.put_right(&owned, &devices.outputs);
        Microphone {
            state: MicrophoneState::Ready,
            name,
            plays_system,
            ..Default::default()
        }
    }

    fn input(&self) -> Option<String> {
        self.ends().as_ref().map(|ends| ends.record.clone())
    }

    fn is_used(&self) -> bool {
        let ends = self.ends().clone();
        ends.is_some_and(|ends| self.sound.is_recorded(&ends.record))
    }

    fn play(&self, begin: Begin<u32, Box<dyn Supply>>, lost: Lost) -> Result<Stream, Problem> {
        let ends = self.ends().clone();
        match ends {
            Some(ends) => self.sound.play(&ends.play, begin, lost),
            None => Err(by_hand()),
        }
    }

    fn install(&self) -> Result<(), Problem> {
        Err(by_hand())
    }

    fn remove(&self) -> Result<(), Problem> {
        Err(by_hand())
    }
}

fn by_hand() -> Problem {
    let message = "The virtual cable has to be installed or removed by its own installer.";
    Problem::new(Code::NoOutput, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::fake::Computer;
    use crate::state::Kind;

    /// What is left of the devices with these names, the name of the microphone, and the device to
    /// play to.
    fn check(outputs: &[&str], inputs: &[&str]) -> (Vec<String>, Option<String>, Option<String>) {
        let device = |name: &&str| Device {
            id: format!("id of {name}"),
            name: name.to_string(),
            default: false,
            kind: Kind::Other,
        };
        let mut devices = Devices {
            inputs: inputs.iter().map(device).collect(),
            outputs: outputs.iter().map(device).collect(),
        };
        let cable = Cable::new(Arc::new(Computer::default()));
        let microphone = cable.check(&mut devices);
        let left = devices
            .outputs
            .into_iter()
            .chain(devices.inputs)
            .map(|device| device.name);
        let name = (microphone.state == MicrophoneState::Ready).then_some(microphone.name);
        let ends = cable.ends().clone();
        let record = ends.as_ref().map(|ends| ends.record.clone());
        assert_eq!(record, name.as_ref().map(|name| format!("id of {name}")));
        (left.collect(), name, ends.map(|ends| ends.play))
    }

    const SPEAKERS: &str = "Speakers (Realtek(R) Audio)";
    const HEADSET: &str = "Microphone (USB Audio Device)";

    #[test]
    fn the_usual_cable_is_found_and_hidden() {
        let (left, name, end) = check(
            &[
                SPEAKERS,
                "CABLE In 16 Ch (VB-Audio Virtual Cable)",
                "CABLE Input (VB-Audio Virtual Cable)",
            ],
            &[HEADSET, "CABLE Output (VB-Audio Virtual Cable)"],
        );
        assert_eq!(left, [SPEAKERS, HEADSET]);
        assert_eq!(name.unwrap(), "CABLE Output (VB-Audio Virtual Cable)");
        assert_eq!(end.unwrap(), "id of CABLE Input (VB-Audio Virtual Cable)");
    }

    #[test]
    fn a_cable_needs_both_ends() {
        let whole = ["CABLE Input (VB-Audio Virtual Cable)"];
        assert_eq!(check(&whole, &[HEADSET]).1, None);
        assert_eq!(
            check(&[SPEAKERS], &["CABLE Output (VB-Audio Virtual Cable)"]).1,
            None
        );
        let sixteen = ["CABLE In 16 Ch (VB-Audio Virtual Cable)"];
        assert_eq!(
            check(&sixteen, &["CABLE Output (VB-Audio Virtual Cable)"]).1,
            None
        );
        assert_eq!(check(&[], &[]), (Vec::new(), None, None));
    }

    #[test]
    fn a_cable_is_known_whatever_its_ends_are_called() {
        let (_, name, end) = check(
            &[SPEAKERS, "To the call (2- VB-Audio Virtual Cable)"],
            &["Quell (2- VB-Audio Virtual Cable)"],
        );
        assert_eq!(name.unwrap(), "Quell (2- VB-Audio Virtual Cable)");
        assert_eq!(
            end.unwrap(),
            "id of To the call (2- VB-Audio Virtual Cable)"
        );
        // Which end belongs to which?
        let lines = ["Eins (Virtual Audio Cable)", "Zwei (Virtual Audio Cable)"];
        assert_eq!(check(&lines, &lines).1, None);
        let lines = [
            "Line 2 (Virtual Audio Cable)",
            "Line 1 (Virtual Audio Cable)",
        ];
        let (left, name, end) = check(&lines, &lines);
        assert_eq!(name.unwrap(), "Line 1 (Virtual Audio Cable)");
        assert_eq!(end.unwrap(), "id of Line 1 (Virtual Audio Cable)");
        assert!(left.is_empty());
    }

    #[test]
    fn the_best_cable_is_taken_and_others_can_be_chosen() {
        let mixer = [
            "VoiceMeeter Input (VB-Audio VoiceMeeter VAIO)",
            "VoiceMeeter Output (VB-Audio VoiceMeeter VAIO)",
        ];
        assert_eq!(check(&mixer[..1], &mixer[1..]).1, None);
        let (left, name, _) = check(
            &[
                mixer[0],
                "CABLE-A Input (VB-Audio Cable A)",
                "CABLE Input (VB-Audio Virtual Cable)",
            ],
            &[
                "CABLE-A Output (VB-Audio Cable A)",
                mixer[1],
                "CABLE Output (VB-Audio Virtual Cable)",
            ],
        );
        assert_eq!(name.unwrap(), "CABLE Output (VB-Audio Virtual Cable)");
        assert_eq!(left.len(), 4);
    }

    #[test]
    fn a_cable_that_the_computer_plays_into_is_put_aside_once() {
        let computer = Computer::default();
        let device = |id: &str, name: &str, kind| Device {
            id: id.into(),
            name: name.into(),
            default: false,
            kind,
        };
        let cable = "CABLE Input (VB-Audio Virtual Cable)";
        let mixer = "VoiceMeeter Input (VB-Audio VoiceMeeter VAIO)";
        computer.room().devices = Devices {
            inputs: vec![device(
                "record",
                "CABLE Output (VB-Audio Virtual Cable)",
                Kind::Virtual,
            )],
            outputs: vec![
                device("cable", cable, Kind::Virtual),
                device("mixer", mixer, Kind::Virtual),
            ],
        };
        computer.room().set_default_output("cable");
        let microphone = Cable::new(Arc::new(computer.clone()));
        let plays_system = |microphone: &Cable| {
            let mut devices = computer.room().devices.clone();
            microphone.check(&mut devices).plays_system
        };
        let now = || {
            let [_, output] = computer.room().defaults();
            [output.general, output.calls].map(Option::unwrap)
        };
        assert!(plays_system(&microphone), "nobody would hear the mixer");
        let speakers = device("speakers", SPEAKERS, Kind::Builtin);
        computer.room().devices.outputs.push(speakers);
        assert!(!plays_system(&microphone));
        assert_eq!(now(), ["speakers", "speakers"]);
        // Somebody wants it like that.
        computer.room().set_default_output("cable");
        assert!(plays_system(&microphone));
        assert_eq!(now(), ["cable", "cable"]);

        // Where only calls are lost in the cable, nothing else is changed. What was the default
        // before is taken, be it a mixer.
        let microphone = Cable::new(Arc::new(computer.clone()));
        computer.room().set_default_output("mixer");
        assert!(!plays_system(&microphone));
        computer.room().for_calls[1] = Some("cable".into());
        assert!(!plays_system(&microphone));
        assert_eq!(now(), ["mixer", "mixer"]);
    }
}
