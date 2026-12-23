//! On Linux the sound server makes the microphone from two of its modules: an output that nobody
//! hears, and a microphone that delivers what is played there. Both are gone when Quell ends.

use super::VirtualMicrophone;
use crate::pulse::{self, text, Connection, Line, SINK};
use crate::sound::{Begin, Lost, Sound, Stream, Supply};
use crate::state::{Code, Devices, Microphone, MicrophoneState, Problem};
use pulseaudio::protocol::{self, Command};
use std::ffi::CString;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The name of the microphone.
const SOURCE: &str = "quell_microphone";

/// The modules in the order in which they are made, with the argument that tells them from others.
const MODULES: [(&str, &str); 2] = [
    ("module-null-sink", "sink_name=quell_sink "),
    ("module-remap-source", "source_name=quell_microphone "),
];

pub struct Modules {
    sound: Arc<dyn Sound>,
    line: Line,
    /// Whoever changes anything at the server holds the lock.
    wish: Mutex<Wish>,
}

#[derive(Default)]
struct Wish {
    /// Whether the person wants the microphone.
    wanted: bool,
    /// Whether the one that is there is known to be made as it should be. A crash may have left
    /// one that another version has made.
    known: bool,
    /// Whether nothing is muted that lies between Quell and the microphone.
    open: bool,
}

impl Modules {
    pub fn new(sound: Arc<dyn Sound>) -> Self {
        Self {
            sound,
            line: Line::default(),
            wish: Mutex::new(Wish {
                wanted: true,
                ..Default::default()
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Wish> {
        self.wish.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_wanted(&self, wanted: bool) -> pulse::Result<()> {
        let mut wish = self.lock();
        wish.wanted = wanted;
        wish.known = false;
        self.line.ask(if wanted { make } else { clear })
    }
}

impl VirtualMicrophone for Modules {
    fn check(&self, devices: &mut Devices) -> Microphone {
        let count = devices.inputs.len() + devices.outputs.len();
        devices.inputs.retain(|device| device.id != SOURCE);
        devices.outputs.retain(|device| device.id != SINK);
        let complete = count - devices.inputs.len() - devices.outputs.len() == MODULES.len();
        let mut wish = self.lock();
        if !(wish.known && complete) {
            wish.known = wish.wanted && self.line.ask(make).is_ok();
            wish.open = false;
        }
        let state = if wish.known {
            MicrophoneState::Ready
        } else {
            MicrophoneState::Missing
        };
        Microphone {
            state,
            ..Default::default()
        }
    }

    fn is_used(&self) -> bool {
        let mut wish = self.lock();
        if wish.known {
            // What cannot be done yet is done at the next look.
            wish.open = wish.open || self.line.ask(unmute).is_ok_and(|done| done);
        }
        drop(wish);
        self.sound.is_recorded(SOURCE)
    }

    fn play(&self, begin: Begin<u32, Box<dyn Supply>>, lost: Lost) -> Result<Stream, Problem> {
        self.sound.play(SINK, begin, lost)
    }

    fn install(&self) -> Result<(), Problem> {
        self.set_wanted(true).map_err(|_| refused())
    }

    fn remove(&self) -> Result<(), Problem> {
        self.set_wanted(false).map_err(|_| refused())
    }

    fn close(&self) {
        let _ = self.set_wanted(false);
    }
}

fn refused() -> Problem {
    Problem::new(
        Code::NoOutput,
        "The sound server did not let Quell set up its microphone.",
    )
}

/// What the modules are told.
///
/// The lowest of all priorities keeps the server from making them the default when they appear.
/// Outputs that say they are virtual are not shown by all desktops. `norewinds` makes PulseAudio
/// ask for sound in short blocks from the beginning; PipeWire always does.
const ARGUMENTS: [&str; 2] = [
    "sink_name=quell_sink format=float32le rate=48000 channels=1 channel_map=mono norewinds=1 \
     sink_properties=\"device.description='Quell (internal)' node.nick='Quell (internal)' \
     device.icon_name=audio-input-microphone node.virtual=true priority.session=-1 \
     priority.driver=-1\"",
    "source_name=quell_microphone master=quell_sink.monitor channels=1 channel_map=mono remix=no \
     source_properties=\"device.description='Quell Microphone' node.nick='Quell Microphone' \
     device.icon_name=audio-input-microphone node.virtual=true priority.session=-1 \
     priority.driver=-1\"",
];

/// Make the modules that are not there. Those that a crash has left behind are taken over, since
/// another app may be recording from them.
fn make(server: &mut Connection) -> pulse::Result<()> {
    let before: protocol::ServerInfo = server.ask(Command::GetServerInfo)?;
    let left = ours(server)?;
    let arguments = ARGUMENTS.map(|arguments| Some(text(arguments)));
    let whole = left.len() == MODULES.len()
        && left
            .iter()
            .zip(&arguments)
            .all(|(module, arguments)| module.argument == *arguments);
    if !whole {
        clear(server)?;
        for ((name, _), arguments) in MODULES.iter().zip(arguments) {
            let name = text(name);
            let module = Command::LoadModule(protocol::LoadModuleParams { name, arguments });
            let _: protocol::LookupReply = server.ask(module)?;
        }
        keep_defaults(server, before)?;
    }
    Ok(())
}

/// Some servers are set up to make whatever is new the default.
fn keep_defaults(server: &mut Connection, before: protocol::ServerInfo) -> pulse::Result<()> {
    let after: protocol::ServerInfo = server.ask(Command::GetServerInfo)?;
    let taken = |now: Option<CString>, before: Option<CString>, ours: &str| {
        let before = before.filter(|before| {
            let name = before.to_string_lossy();
            name != ours && !name.ends_with(".monitor")
        });
        before.filter(|_| now == Some(text(ours)))
    };
    if let Some(sink) = taken(after.default_sink_name, before.default_sink_name, SINK) {
        server.tell(Command::SetDefaultSink(sink))?;
    }
    if let Some(source) = taken(
        after.default_source_name,
        before.default_source_name,
        SOURCE,
    ) {
        server.tell(Command::SetDefaultSource(source))?;
    }
    Ok(())
}

/// Unmute what lies between Quell and the microphone, and turn it up. All of it can be seen in the
/// mixer, and the server remembers what somebody has once done to it there. The microphone itself
/// stays as it is: who has muted that wants to be silent.
///
/// Returns false if it is too early. PipeWire remembers a moment after the modules are there, but
/// before the microphone is connected to the output.
fn unmute(server: &mut Connection) -> pulse::Result<bool> {
    let modules = ours(server)?;
    let sink = sink(server)?;
    let monitor = sink.monitor_source_index;
    let recordings: protocol::SourceOutputInfoList =
        server.ask(Command::GetSourceOutputInfoList)?;
    // Others may record there as well, such as a mixer that shows how loud everything is.
    let inner = recordings.iter().find(|recording| {
        let owner = recording.owner_module_index;
        let is_ours = modules.iter().any(|module| Some(module.index) == owner);
        is_ours && Some(recording.source_index) == monitor
    });
    let Some(&protocol::SourceOutputInfo { index, .. }) = inner else {
        return Ok(false);
    };
    let mute = |device_index| protocol::SetDeviceMuteParams {
        device_index,
        device_name: None,
        mute: false,
    };
    let volume = protocol::ChannelVolume::norm(1);
    let turn_up = |device_index| protocol::SetDeviceVolumeParams {
        device_index,
        device_name: None,
        volume,
    };
    for command in [
        Command::SetSinkMute(mute(Some(sink.index))),
        Command::SetSinkVolume(turn_up(Some(sink.index))),
        Command::SetSourceMute(mute(monitor)),
        Command::SetSourceVolume(turn_up(monitor)),
        Command::SetSourceOutputMute(protocol::SetStreamMuteParams { index, mute: false }),
        Command::SetSourceOutputVolume(protocol::SetStreamVolumeParams { index, volume }),
    ] {
        server.tell(command)?;
    }
    Ok(true)
}

/// The output that the microphone listens to.
fn sink(server: &mut Connection) -> pulse::Result<protocol::SinkInfo> {
    server.ask(Command::GetSinkInfo(protocol::GetSinkInfo {
        name: Some(text(SINK)),
        index: None,
    }))
}

/// Remove everything that Quell has ever made. Numbers of modules are not remembered: after a
/// restart of the server the same ones may belong to somebody else.
fn clear(server: &mut Connection) -> pulse::Result<()> {
    for module in ours(server)?.iter().rev() {
        // The microphone goes by itself on some servers when its output is gone.
        let _ = server.tell(Command::UnloadModule(module.index));
    }
    Ok(())
}

/// The modules that are ours, in the order in which they are made.
fn ours(server: &mut Connection) -> pulse::Result<Vec<protocol::ModuleInfo>> {
    let modules: protocol::ModuleInfoList = server.ask(Command::GetModuleInfoList)?;
    let place = |module: &protocol::ModuleInfo| {
        let arguments = module.argument.as_deref().unwrap_or_default();
        let arguments = arguments.to_string_lossy();
        MODULES
            .iter()
            .position(|(name, argument)| module.name == text(name) && arguments.contains(argument))
    };
    let mut ours: Vec<_> = modules
        .into_iter()
        .filter(|module| place(module).is_some())
        .collect();
    ours.sort_by_key(place);
    Ok(ours)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pulse::pretend;
    use protocol::{ModuleInfo, SinkInfo, SourceOutputInfo};
    use std::sync::mpsc::channel;

    /// The number of the output that the microphone listens to, and of what can be recorded there.
    const INNER: u32 = 7;
    const MONITOR: u32 = 8;

    /// A server that exists only here.
    #[derive(Default)]
    struct Fake {
        modules: Vec<ModuleInfo>,
        recordings: Vec<SourceOutputInfo>,
    }

    impl Fake {
        /// What it is told to change by `ask`, which it lets happen.
        fn told<T>(self, ask: impl Fn(&mut Connection) -> pulse::Result<T>) -> Vec<Command> {
            let (told, changes) = channel();
            let mut server = pretend(move |command, question, line| {
                let version = protocol::MAX_VERSION;
                match &command {
                    Command::GetSinkInfo(_) => {
                        let sink = SinkInfo {
                            index: INNER,
                            name: text(SINK),
                            monitor_source_index: Some(MONITOR),
                            ..Default::default()
                        };
                        protocol::write_reply_message(line, question, &sink, version)
                    }
                    Command::GetModuleInfoList => {
                        protocol::write_reply_message(line, question, &self.modules, version)
                    }
                    Command::GetSourceOutputInfoList => {
                        protocol::write_reply_message(line, question, &self.recordings, version)
                    }
                    _ => {
                        told.send(command).unwrap();
                        protocol::write_ack_message(line, question)
                    }
                }
                .unwrap();
            });
            assert!(ask(&mut server).is_ok());
            drop(server);
            changes.iter().collect()
        }
    }

    fn module(index: u32, name: &str, argument: &str) -> ModuleInfo {
        ModuleInfo {
            index,
            name: text(name),
            argument: Some(text(argument)),
            ..Default::default()
        }
    }

    #[test]
    fn the_way_to_the_microphone_is_opened_when_it_is_complete() {
        let remap = "source_name=quell_microphone remix=no";
        let changes = |sources: [u32; 2]| {
            // The other one is made by a mixer that shows how loud everything is.
            let recordings = [(3, 5), (4, 20)].into_iter().zip(sources);
            let recordings = recordings.map(|((index, owner), source_index)| SourceOutputInfo {
                index,
                owner_module_index: Some(owner),
                source_index,
                ..Default::default()
            });
            let server = Fake {
                modules: vec![module(20, "module-remap-source", remap)],
                recordings: recordings.collect(),
            };
            server.told(unmute)
        };
        assert_eq!(changes([MONITOR, INNER]), [], "it is not connected yet");
        let changes = changes([MONITOR, MONITOR]);
        let stream = protocol::SetStreamMuteParams {
            index: 4,
            mute: false,
        };
        assert!(changes.contains(&Command::SetSourceOutputMute(stream)));
        assert_eq!(changes.len(), 6, "{changes:?}");
        let of_the_mixer = |change: &Command| format!("{change:?}").contains("index: 3");
        assert!(!changes.iter().any(of_the_mixer), "{changes:?}");
    }
}
