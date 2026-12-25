//! What the window shows, in the words that the window and the engine have agreed on.

use serde::{Deserialize, Serialize};

/// Everything there is to know, apart from the version and the settings of the app, which belong
/// to the shell.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct State {
    /// `windows`, `macos` or `linux`.
    pub platform: &'static str,
    pub live: Live,
    pub devices: Devices,
    pub microphone: Microphone,
    pub trial: Trial,
    pub files: Vec<File>,
    /// The file that is being played.
    pub playing: Option<Playing>,
}

impl State {
    /// The state of an engine that has just been made.
    pub fn new(choices: &Choices) -> Self {
        Self {
            platform: std::env::consts::OS,
            live: Live {
                on: false,
                status: Status::Off,
                error: None,
                input: choices.input.clone(),
                output: choices.output.clone(),
                every_app: choices.every_app,
                every_app_active: false,
                limit_db: choices.limit_db.clamp(LIMITS[0], LIMITS[1]),
                echo: choices.echo,
                echo_active: false,
                voice: choices.voice,
                only_mine: choices.only_mine,
                model: choices.model,
                listening: false,
            },
            devices: Devices::default(),
            microphone: Microphone::default(),
            trial: Trial::default(),
            files: Vec::new(),
            playing: None,
        }
    }

    /// What the shell keeps for the next start.
    pub fn choices(&self) -> Choices {
        Choices {
            input: self.live.input.clone(),
            output: self.live.output.clone(),
            every_app: self.live.every_app,
            limit_db: self.live.limit_db,
            echo: self.live.echo,
            voice: self.live.voice,
            only_mine: self.live.only_mine,
            model: self.live.model,
        }
    }
}

/// The least and the most that `limit_db` can be. The most stands for all of the noise.
pub const LIMITS: [f32; 2] = [6.0, 60.0];

/// What the person has chosen, kept by the shell from one start to the next.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choices {
    /// The microphone, or `None` for the one that the system uses, or has used before the one of
    /// Quell became the default.
    pub input: Option<String>,
    /// Where the clean sound goes, or `None` for the Quell microphone.
    pub output: Option<String>,
    /// Make the Quell microphone the default of the system, so that every app uses it.
    pub every_app: bool,
    pub limit_db: f32,
    pub echo: bool,
    pub voice: bool,
    /// Only the voice at the microphone, and nobody who is much softer.
    pub only_mine: bool,
    pub model: Model,
}

impl Default for Choices {
    fn default() -> Self {
        Self {
            input: None,
            output: None,
            every_app: true,
            limit_db: LIMITS[1],
            echo: true,
            voice: true,
            only_mine: false,
            model: Model::Neural,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Live {
    /// Whether the person wants the noise out. If not, the Quell microphone passes on what the
    /// real one hears: whoever switches Quell off in a call is still heard.
    pub on: bool,
    /// What is the case.
    pub status: Status,
    /// What stands in the way, or why nothing has come of what the person did last, whatever the
    /// status is. The next action takes the latter away.
    pub error: Option<Problem>,
    pub input: Option<String>,
    pub output: Option<String>,
    /// Whether the person wants the Quell microphone to be the default of the system. Off again if
    /// somebody insists on another one.
    pub every_app: bool,
    /// Whether it is the default right now.
    pub every_app_active: bool,
    pub limit_db: f32,
    pub echo: bool,
    /// Whether the echo of the loudspeakers is really being removed, which takes that Quell can
    /// record what they play.
    pub echo_active: bool,
    /// Whether the voice is to sound better than the microphone lets it.
    pub voice: bool,
    /// Whether others in the room are held back while the person pauses.
    pub only_mine: bool,
    pub model: Model,
    /// Ends with `on`, and when there is nothing to listen with, though not at once if there was.
    pub listening: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Off,
    /// On, but nobody needs the microphone now, and so it is closed.
    Waiting,
    Starting,
    Running,
    Error,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Model {
    #[default]
    Neural,
    Statistical,
}

impl From<Model> for quell::Model {
    fn from(model: Model) -> Self {
        match model {
            Model::Neural => Self::Neural,
            Model::Statistical => Self::Statistical,
        }
    }
}

/// Something that does not work, and one plain sentence about it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub code: Code,
    pub message: String,
}

impl Problem {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Problem {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    /// The system does not let the app use the microphone.
    Permission,
    /// The system is asking the person whether it should.
    Asking,
    NoMicrophone,
    /// The chosen microphone is not there any more.
    MicrophoneLost,
    NoOutput,
    /// Another app has the device for itself.
    Busy,
    Other,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Devices {
    pub inputs: Vec<Device>,
    pub outputs: Vec<Device>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Device {
    /// Stays the same when the device is plugged in again.
    pub id: String,
    pub name: String,
    /// Whether it is the one that the choice `null` stands for.
    pub default: bool,
    pub kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Builtin,
    Headset,
    Usb,
    Bluetooth,
    Virtual,
    Other,
}

/// The microphone that other apps pick.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Microphone {
    pub state: MicrophoneState,
    /// The name to look for in the other app.
    pub name: String,
    pub method: Method,
    /// Whether an app records from it right now.
    pub in_use: bool,
    /// Whether a newer one has come with the app, which [`Engine::microphone_install`] puts in
    /// its place.
    ///
    /// [`Engine::microphone_install`]: crate::Engine::microphone_install
    pub outdated: bool,
    /// Whether the app has brought along what [`Engine::microphone_install`] needs. If not, the
    /// person has to get the cable driver.
    ///
    /// [`Engine::microphone_install`]: crate::Engine::microphone_install
    pub included: bool,
    /// Whether the system plays its own sound into it by mistake: nobody at the computer hears
    /// that sound, and everybody in a call does.
    pub plays_system: bool,
}

impl Default for Microphone {
    fn default() -> Self {
        let method = match std::env::consts::OS {
            "windows" => Method::Cable,
            "macos" => Method::Driver,
            _ => Method::Builtin,
        };
        Self {
            state: MicrophoneState::Missing,
            name: "Quell Microphone".into(),
            method,
            in_use: false,
            outdated: false,
            included: method != Method::Cable,
            plays_system: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MicrophoneState {
    Ready,
    Missing,
    Installing,
    NeedsRestart,
    /// It is installed, but the system does not take it, not even after a restart.
    Refused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Method {
    /// Made on the fly, always there.
    Builtin,
    /// Installed once, with the password of the person.
    Driver,
    /// A free cable driver of somebody else, which the person installs.
    Cable,
}

/// Peaks that a recording or a file is drawn with.
pub const PEAKS: usize = 400;

/// A short recording to hear the difference.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Trial {
    pub state: TrialState,
    /// Length of the recording.
    pub seconds: f32,
    /// How far the recording or the playback has come, from 0 to 1.
    pub position: f32,
    pub side: Side,
    /// Peaks from 0 to 1, up to [`PEAKS`] when the recording is complete. They are a hundred times
    /// as long as all the rest, and change seldom, so they are not written along with it.
    #[serde(skip)]
    pub before: Vec<f32>,
    #[serde(skip)]
    pub after: Vec<f32>,
}

impl Default for Trial {
    fn default() -> Self {
        Self {
            state: TrialState::Idle,
            seconds: 6.0,
            position: 0.0,
            side: Side::After,
            before: Vec::new(),
            after: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TrialState {
    Idle,
    Recording,
    Ready,
    Playing,
}

/// Which of two versions is heard.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    /// As it was recorded.
    Before,
    /// Without the noise.
    After,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct File {
    pub id: u32,
    pub name: String,
    /// Length in seconds, as soon as it is known.
    pub duration: Option<f64>,
    pub state: FileState,
    /// From 0 to 1.
    pub progress: f32,
    /// Why it has failed. Of a file that is done, what is missing or silent.
    pub error: Option<String>,
    /// By how many dB the noise was lowered.
    pub removed_db: Option<f32>,
    /// Whether the clean version was saved. Otherwise it is gone when the app ends.
    pub saved: bool,
    /// Peaks from 0 to 1, up to [`PEAKS`]; both grow with the progress. Not written, as those of
    /// a [`Trial`].
    #[serde(skip)]
    pub before: Vec<f32>,
    #[serde(skip)]
    pub after: Vec<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FileState {
    Waiting,
    Working,
    Done,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Playing {
    pub id: u32,
    pub side: Side,
}

/// Something that the window should hear of.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
#[allow(clippy::large_enum_variant)] // Small enough for thirty of them in a second.
pub enum Event {
    State(State),
    /// About 30 times a second while the engine is on and hears something.
    Meter(Meter),
    /// While a file is played.
    Playback(Playback),
}

impl Event {
    /// The name that the window listens to. The event itself is written as what belongs to it.
    pub fn name(&self) -> &'static str {
        match self {
            Event::State(_) => "state",
            Event::Meter(_) => "meter",
            Event::Playback(_) => "playback",
        }
    }
}

/// Bands of the picture in [`Meter`].
pub const BANDS: usize = 48;

/// What is going on in the sound at this moment.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Meter {
    /// Levels in dB of full scale, from -90 to 0.
    pub input: f32,
    pub output: f32,
    /// By how many dB the noise is lowered.
    pub removed: f32,
    /// How certain it is that somebody speaks, from 0 to 1.
    pub speech: f32,
    /// Loudness of [`BANDS`] bands from low to high, from 0 to 1. Both show the same instant.
    pub before: Vec<f32>,
    pub after: Vec<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Playback {
    pub id: u32,
    /// From 0 to 1.
    pub position: f32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_state_is_written_as_agreed() {
        let mut state = State::new(&Choices::default());
        state.live.error = Some(Problem::new(Code::MicrophoneLost, "Gone."));
        state.devices.inputs.push(Device {
            id: "in-1".into(),
            name: "Desk".into(),
            default: true,
            kind: Kind::Usb,
        });
        state.microphone.state = MicrophoneState::NeedsRestart;
        state.files.push(File {
            id: 1,
            name: "a.wav".into(),
            duration: Some(1.5),
            state: FileState::Working,
            progress: 0.5,
            error: None,
            removed_db: None,
            saved: false,
            before: vec![0.25],
            after: vec![],
        });
        state.playing = Some(Playing {
            id: 1,
            side: Side::Before,
        });
        let method = serde_json::to_value(state.microphone.method).unwrap();
        let included = !cfg!(target_os = "windows");
        let expected = json!({
            "platform": std::env::consts::OS,
            "live": {
                "on": false, "status": "off",
                "error": { "code": "microphone_lost", "message": "Gone." },
                "input": null, "output": null, "every_app": true, "every_app_active": false,
                "limit_db": 60.0, "echo": true,
                "echo_active": false, "voice": true, "only_mine": false,
                "model": "neural", "listening": false,
            },
            "devices": {
                "inputs": [{ "id": "in-1", "name": "Desk", "default": true, "kind": "usb" }],
                "outputs": [],
            },
            "microphone": {
                "state": "needs_restart", "name": "Quell Microphone", "method": method,
                "in_use": false, "outdated": false, "included": included, "plays_system": false,
            },
            "trial": { "state": "idle", "seconds": 6.0, "position": 0.0, "side": "after" },
            "files": [{
                "id": 1, "name": "a.wav", "duration": 1.5, "state": "working", "progress": 0.5,
                "error": null, "removed_db": null, "saved": false,
            }],
            "playing": { "id": 1, "side": "before" },
        });
        assert_eq!(serde_json::to_value(&state).unwrap(), expected);
        let event = Event::State(state);
        assert_eq!(event.name(), "state");
        assert_eq!(
            serde_json::to_value(&event).unwrap(),
            expected,
            "without a wrapping"
        );
    }

    #[test]
    fn choices_survive_a_restart_and_a_missing_field() {
        let choices = Choices {
            input: Some("desk".into()),
            every_app: false,
            limit_db: 18.0,
            voice: false,
            only_mine: true,
            model: Model::Statistical,
            ..Default::default()
        };
        let written = serde_json::to_string(&State::new(&choices).choices()).unwrap();
        assert_eq!(serde_json::from_str::<Choices>(&written).unwrap(), choices);
        let old: Choices = serde_json::from_str(r#"{ "echo": false }"#).unwrap();
        assert_eq!(
            old,
            Choices {
                echo: false,
                ..Default::default()
            }
        );
    }

    #[test]
    fn a_limit_out_of_range_is_corrected() {
        for (wanted, limit) in [(0.0, 6.0), (30.0, 30.0), (99.0, 60.0)] {
            let choices = Choices {
                limit_db: wanted,
                ..Default::default()
            };
            assert_eq!(State::new(&choices).live.limit_db, limit);
        }
    }
}
