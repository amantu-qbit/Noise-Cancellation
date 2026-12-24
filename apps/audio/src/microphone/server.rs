//! On Linux the sound server makes the microphone from its modules: an output that only Quell
//! plays to, and a microphone that delivers what is played there. All are gone when Quell ends.
//!
//! When the computer has no other output, as when the only headphones are unplugged, the server
//! plays everything to one of ours. All of it would be heard in the call from the one that the
//! microphone listens to, so there is a second one, which nobody hears and the server prefers.
//!
//! PulseAudio prefers it also to a real output whose jacks say that nothing is plugged in. Some say
//! so although somebody listens there, so what goes to nobody is passed on to such an output.
//!
//! What is the default is not decided here. The server remembers what was chosen, also while that is
//! not there, and lets the Quell microphone be the default again by itself only if it was. It is
//! chosen by the person, or for him by `everywhere`, which takes that back before the modules go.

use super::VirtualMicrophone;
use crate::clock;
use crate::pulse::{self, text, Connection, Line, NAME, SINK};
use crate::scout::settle;
use crate::sound::{Begin, Lost, Sound, Stream, Supply};
use crate::state::{Code, Device, Devices, Microphone, MicrophoneState, Problem};
use pulseaudio::protocol::{self, Command, ProtocolError, PulseError};
use std::ffi::CString;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The name of the output that nobody hears.
const NOWHERE: &str = "quell_nowhere";
/// The name of the microphone.
const SOURCE: &str = "quell_microphone";

/// Seconds that the server gets to turn to a new output by itself. What it is told is the choice of
/// the person from then on.
const PATIENCE: f64 = 1.0;

/// How the argument begins of the module that passes on what goes to the output that nobody hears.
const PASSAGE: &str = "source=quell_nowhere.monitor ";

/// The modules in the order in which they are made, with the argument that tells them from others.
/// They go in the opposite order, so that the output that nobody hears is there the longest.
const MODULES: [(&str, &str); 3] = [
    ("module-null-sink", "sink_name=quell_nowhere "),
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
    /// The output that is the default, or was it before one of ours.
    usual: Option<String>,
    /// The output that was it before, if that is gone and Quell has set the usual one instead. The
    /// server takes that for the choice of the person, and would not turn back by itself.
    earlier: Option<String>,
    /// Since when one of ours has been it although there is another.
    taken: Option<f64>,
}

impl Wish {
    /// `default` is the default, and none of ours.
    fn follow(&mut self, default: String) {
        self.taken = None;
        if self.usual.as_ref() != Some(&default) {
            self.usual = Some(default);
            self.earlier = None;
        }
    }

    /// The output that should be the default instead of ours, if there are any `outputs`: `at_once`,
    /// or if none of them has become it for a while.
    fn successor(&mut self, mut outputs: Vec<Device>, at_once: bool, now: f64) -> Option<String> {
        let taken = !outputs.is_empty() && outputs.iter().all(|device| !device.default);
        self.taken = self.taken.or(Some(now)).filter(|_| taken);
        if !at_once && now - self.taken? < PATIENCE {
            return None;
        }
        self.taken.take()?;
        let first = self.earlier.take().or_else(|| self.usual.clone());
        if outputs
            .iter()
            .any(|device| Some(&device.id) == first.as_ref())
        {
            self.usual = first.clone();
        }
        settle(&mut outputs, &mut self.usual);
        self.usual = outputs
            .into_iter()
            .find(|device| device.default)
            .map(|device| device.id);
        self.earlier = first.filter(|first| Some(first) != self.usual.as_ref());
        self.usual.clone()
    }

    /// The output that was the default before Quell has set another, if it is there again.
    fn returned(&mut self, outputs: &[Device]) -> Option<String> {
        let place = |id: &Option<String>| {
            outputs
                .iter()
                .find(|device| Some(&device.id) == id.as_ref())
        };
        place(&self.earlier)?;
        place(&self.usual).filter(|device| device.default)?;
        self.usual = self.earlier.take();
        self.usual.clone()
    }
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

    /// See to it that ours are not the default if there is another output, and that nobody else
    /// plays to the one that the microphone listens to.
    fn give_way(&self, wish: &mut Wish) -> pulse::Result<()> {
        let default = self.line.ask(send_others_away)?;
        if !is_ours(&default) {
            wish.follow(default);
            return Ok(());
        }
        let Ok(Devices { mut outputs, .. }) = self.sound.scan() else {
            return Ok(());
        };
        outputs.retain(|device| !is_ours(&device.id));
        // The server does not turn away by itself from what somebody has picked by hand.
        let picked = default == SINK;
        let other = wish.successor(outputs, picked, clock::now());
        if picked || other.is_some() {
            self.line.renew();
            self.line.ask(|server| give_way(server, other.as_deref()))?;
        }
        Ok(())
    }
}

impl VirtualMicrophone for Modules {
    fn check(&self, devices: &mut Devices) -> Microphone {
        let count = devices.inputs.len() + devices.outputs.len();
        devices.inputs.retain(|device| device.id != SOURCE);
        devices.outputs.retain(|device| !is_ours(&device.id));
        let complete = count - devices.inputs.len() - devices.outputs.len() == MODULES.len();
        let mut wish = self.lock();
        if !(wish.known && complete) {
            wish.known = wish.wanted && self.line.ask(make).is_ok();
            wish.open = false;
        }
        if wish.known {
            if let Some(earlier) = wish.returned(&devices.outputs) {
                let _ = self.line.ask(|server| set_default(server, &earlier));
            }
            let alone = devices.outputs.is_empty();
            let _ = self.line.ask(|server| pass_on(server, alone));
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

    fn input(&self) -> Option<String> {
        Some(SOURCE.into())
    }

    fn is_used(&self) -> bool {
        let mut wish = self.lock();
        if wish.known {
            // What cannot be done now is done at the next look.
            wish.open = wish.open || self.line.ask(unmute).is_ok_and(|done| done);
            let _ = self.give_way(&mut wish);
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
/// All of our devices are the last that a server would make the default, and of our outputs the one
/// that the microphone listens to is. PulseAudio ranks them by the class, where modems come last,
/// and prefers what was there first; if it is set up to switch to whatever is new, it does not do
/// so for what is on an internal bus. WirePlumber ranks them by the priority, and counts -1 if
/// there is none.
///
/// Outputs that say they are virtual are not shown by all desktops. `norewinds` makes PulseAudio
/// ask for sound in short blocks from the beginning; PipeWire always does.
fn arguments() -> [CString; 3] {
    let properties = |name, icon, priority| {
        format!(
            "\"device.description='{name}' node.nick='{name}' device.icon_name={icon} \
             device.class=modem device.bus=isa device.string=quell node.virtual=true \
             priority.session={priority} priority.driver={priority}\""
        )
    };
    let nowhere = properties("No output (Quell)", "audio-volume-muted", -3);
    let sink = properties("Quell (internal)", "audio-input-microphone", -4);
    let source = properties("Quell Microphone", "audio-input-microphone", -2);
    [
        format!("sink_name=quell_nowhere rate=48000 sink_properties={nowhere}"),
        format!(
            "sink_name=quell_sink format=float32le rate=48000 channels=1 channel_map=mono \
             norewinds=1 sink_properties={sink}"
        ),
        format!(
            "source_name=quell_microphone master=quell_sink.monitor channels=1 channel_map=mono \
             remix=no source_properties={source}"
        ),
    ]
    .map(|arguments| text(&arguments))
}

/// Make the modules that are not there. Those that a crash has left behind are taken over, since
/// another app may be recording from them.
fn make(server: &mut Connection) -> pulse::Result<()> {
    let left = ours(server)?;
    let arguments = arguments().map(Some);
    let whole = left.len() == MODULES.len()
        && left
            .iter()
            .zip(&arguments)
            .all(|(module, arguments)| module.argument == *arguments);
    if !whole {
        clear(server)?;
        for ((name, _), arguments) in MODULES.iter().zip(arguments) {
            load(server, name, arguments)?;
        }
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

/// Whether the output with this id is one of ours.
fn is_ours(output: &str) -> bool {
    [NOWHERE, SINK].contains(&output)
}

/// Send whatever others play to the output that the microphone listens to away to the default, and
/// return which one that is. Somebody has picked ours for it by hand, perhaps long ago: the server
/// remembers that until the stream goes back to the default. If a program itself remembers it,
/// each of its streams begins at ours, and is heard in calls until the next look.
fn send_others_away(server: &mut Connection) -> pulse::Result<String> {
    let info: protocol::ServerInfo = server.ask(Command::GetServerInfo)?;
    let is_pipewire = pulse::is_pipewire(&info);
    let default = info.default_sink_name.unwrap_or_else(|| text(NOWHERE));
    let name = default.to_string_lossy().into_owned();
    if name == SINK {
        // Most of them follow the default by themselves.
        return Ok(name);
    }
    let streams: protocol::SinkInputInfoList = server.ask(Command::GetSinkInputInfoList)?;
    let others: Vec<_> = streams.iter().filter(|stream| !is_own(stream)).collect();
    if others.is_empty() {
        return Ok(name);
    }
    let sink = sink(server)?.index;
    for stream in others {
        if stream.sink_index != sink {
            continue;
        }
        let away = Command::MoveSinkInput(protocol::MoveStreamParams {
            index: Some(stream.index),
            device_index: None,
            device_name: Some(default.clone()),
        });
        let moved = server.tell(away);
        // An output that plays to all others has a stream for each of them, which cannot be moved.
        // PipeWire takes ours in without being told to, and goes on without it if that stream is
        // ended. PulseAudio does neither: the whole output would go. Such a stream belongs to a
        // module, or to nobody if the output is made in the settings of PipeWire.
        if let Err(ProtocolError::ServerError(PulseError::Invalid)) = moved {
            let is_part = stream.owner_module_index.is_some() || stream.client_index.is_none();
            if is_pipewire && is_part {
                let _ = server.tell(Command::KillSinkInput(stream.index));
            }
        }
    }
    Ok(name)
}

fn is_own(stream: &protocol::SinkInputInfo) -> bool {
    let app = stream.props.get(protocol::Prop::ApplicationName);
    app.is_some_and(|app| app.strip_suffix(b"\0").unwrap_or(app) == NAME.to_bytes())
}

/// Let `other` be the default if one of ours is. The server does so by itself, except if somebody
/// has picked ours by hand, or if it knows nothing to rank the other one by.
fn give_way(server: &mut Connection, other: Option<&str>) -> pulse::Result<()> {
    let info: protocol::ServerInfo = server.ask(Command::GetServerInfo)?;
    let is = |name| info.default_sink_name == Some(text(name));
    if is(SINK) {
        // PipeWire goes back to what was chosen last as soon as the other one is gone, so that has
        // to be the output that nobody hears.
        set_default(server, NOWHERE)?;
    }
    match other {
        Some(other) if is(SINK) || is(NOWHERE) => set_default(server, other),
        _ => Ok(()),
    }
}

fn set_default(server: &mut Connection, output: &str) -> pulse::Result<()> {
    server.tell(Command::SetDefaultSink(text(output)))
}

/// Pass what goes to nobody on to an output whose jacks say that nothing is plugged in, if ours
/// are `alone` apart from such ones. Without Quell the server would play there.
fn pass_on(server: &mut Connection, alone: bool) -> pulse::Result<()> {
    let mut arguments = None;
    if alone {
        let sinks: protocol::SinkInfoList = server.ask(Command::GetSinkInfoList)?;
        let others = sinks.iter().filter(|sink| {
            // PipeWire makes one up when there is none, which has no jacks.
            !sink.ports.is_empty() && !is_ours(&sink.name.to_string_lossy())
        });
        let best = others.max_by_key(|sink| sink.ports.iter().map(|port| port.priority).max());
        arguments = best.map(|sink| {
            let sink = sink.name.to_string_lossy();
            text(&format!(
                "{PASSAGE}sink={sink} source_dont_move=yes sink_dont_move=yes latency_msec=60"
            ))
        });
    }
    let mut there = false;
    for module in passages(server)? {
        if arguments.is_some() && module.argument == arguments {
            there = true;
        } else {
            let _ = server.tell(Command::UnloadModule(module.index));
        }
    }
    if arguments.is_some() && !there {
        load(server, "module-loopback", arguments)?;
    }
    Ok(())
}

/// The modules that pass on what goes to nobody.
fn passages(server: &mut Connection) -> pulse::Result<Vec<protocol::ModuleInfo>> {
    let mut modules: protocol::ModuleInfoList = server.ask(Command::GetModuleInfoList)?;
    modules.retain(|module| {
        let arguments = module.argument.as_deref().unwrap_or_default();
        arguments.to_bytes().starts_with(PASSAGE.as_bytes())
    });
    Ok(modules)
}

fn load(server: &mut Connection, name: &str, arguments: Option<CString>) -> pulse::Result<()> {
    let name = text(name);
    let module = Command::LoadModule(protocol::LoadModuleParams { name, arguments });
    let _: protocol::LookupReply = server.ask(module)?;
    Ok(())
}

/// Remove everything that Quell has ever made. Numbers of modules are not remembered: after a
/// restart of the server the same ones may belong to somebody else.
fn clear(server: &mut Connection) -> pulse::Result<()> {
    let passages = passages(server)?;
    for module in passages.iter().chain(ours(server)?.iter().rev()) {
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
    use crate::state::Kind;
    use protocol::port_info::{PortAvailable, PortDirection, PortInfo, PortType};
    use protocol::{ModuleInfo, SinkInfo, SinkInputInfo, SourceOutputInfo};
    use std::sync::mpsc::channel;

    /// The number of the output that the microphone listens to, and of what can be recorded there.
    const INNER: u32 = 7;
    const MONITOR: u32 = 8;

    /// A server that exists only here.
    struct Fake {
        name: &'static str,
        /// The output that is the default.
        default: &'static str,
        sinks: Vec<SinkInfo>,
        modules: Vec<ModuleInfo>,
        streams: Vec<SinkInputInfo>,
        recordings: Vec<SourceOutputInfo>,
        /// The stream that cannot be moved.
        fixed: Option<u32>,
    }

    impl Default for Fake {
        fn default() -> Self {
            Self {
                name: "pulseaudio",
                default: "headset",
                sinks: Vec::new(),
                modules: Vec::new(),
                streams: Vec::new(),
                recordings: Vec::new(),
                fixed: None,
            }
        }
    }

    impl Fake {
        /// What it is told to change by `ask`, which it lets happen.
        fn told<T>(self, ask: impl Fn(&mut Connection) -> pulse::Result<T>) -> Vec<Command> {
            let (told, changes) = channel();
            let mut server = pretend(move |command, question, line| {
                let version = protocol::MAX_VERSION;
                match &command {
                    Command::GetServerInfo => {
                        let info = protocol::ServerInfo {
                            server_name: Some(text(self.name)),
                            default_sink_name: Some(text(self.default)),
                            ..Default::default()
                        };
                        protocol::write_reply_message(line, question, &info, version)
                    }
                    Command::GetSinkInfo(_) => {
                        let sink = SinkInfo {
                            index: INNER,
                            name: text(SINK),
                            monitor_source_index: Some(MONITOR),
                            ..Default::default()
                        };
                        protocol::write_reply_message(line, question, &sink, version)
                    }
                    Command::GetSinkInfoList => {
                        protocol::write_reply_message(line, question, &self.sinks, version)
                    }
                    Command::GetModuleInfoList => {
                        protocol::write_reply_message(line, question, &self.modules, version)
                    }
                    Command::GetSinkInputInfoList => {
                        protocol::write_reply_message(line, question, &self.streams, version)
                    }
                    Command::GetSourceOutputInfoList => {
                        protocol::write_reply_message(line, question, &self.recordings, version)
                    }
                    Command::MoveSinkInput(there) if there.index == self.fixed => {
                        let refused = Command::Error(PulseError::Invalid);
                        protocol::write_command_message(line, question, &refused, version)
                    }
                    Command::LoadModule(_) => {
                        told.send(command).unwrap();
                        let module = protocol::LookupReply(0);
                        protocol::write_reply_message(line, question, &module, version)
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

    /// A stream of `app`, or of a module.
    fn stream(index: u32, app: Option<&str>, sink_index: u32) -> SinkInputInfo {
        let mut stream = SinkInputInfo {
            index,
            sink_index,
            owner_module_index: app.is_none().then_some(1),
            client_index: app.map(|_| 1),
            ..Default::default()
        };
        if let Some(app) = app {
            let name = protocol::Prop::ApplicationName;
            stream.props.set(name, text(app));
        }
        stream
    }

    fn default(name: &str) -> Command {
        Command::SetDefaultSink(text(name))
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
    fn only_quell_plays_to_the_microphone() {
        let server = Fake {
            streams: vec![
                stream(1, Some("Quell"), INNER),
                stream(2, Some("Music"), INNER),
                stream(3, Some("Music"), INNER + 1),
            ],
            ..Default::default()
        };
        let away = protocol::MoveStreamParams {
            index: Some(2),
            device_index: None,
            device_name: Some(text("headset")),
        };
        let told = server.told(send_others_away);
        assert_eq!(told, [Command::MoveSinkInput(away)]);
    }

    #[test]
    fn a_part_of_an_output_that_plays_to_all_others_is_ended_where_the_rest_goes_on() {
        let part = || stream(4, None, INNER);
        // PipeWire makes such an output by itself if its settings say so.
        let of_nobody = SinkInputInfo {
            owner_module_index: None,
            ..part()
        };
        let pipewire = "PulseAudio (on PipeWire 1.0.5)";
        for (name, part, expected) in [
            (pipewire, part(), &[4][..]),
            (pipewire, of_nobody, &[4]),
            (pipewire, stream(4, Some("Music"), INNER), &[]),
            ("pulseaudio", part(), &[]),
        ] {
            let case = format!("{name} {part:?}");
            let server = Fake {
                name,
                streams: vec![stream(1, Some("Quell"), INNER), part],
                fixed: Some(4),
                ..Default::default()
            };
            let expected: Vec<_> = expected
                .iter()
                .map(|&stream| Command::KillSinkInput(stream))
                .collect();
            let told = server.told(send_others_away);
            assert_eq!(told, expected, "{case}");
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
                ..Default::default()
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

    #[test]
    fn our_outputs_are_the_default_only_without_another() {
        let told = |now, other| {
            let server = Fake {
                default: now,
                ..Default::default()
            };
            server.told(|server| give_way(server, other))
        };
        let headset = Some("headset");
        // PipeWire goes back through all that was ever set, so ours must not be the last.
        assert_eq!(told(SINK, headset), [default(NOWHERE), default("headset")]);
        assert_eq!(told(SINK, None), [default(NOWHERE)]);
        assert_eq!(told(NOWHERE, headset), [default("headset")]);
        assert_eq!(told(NOWHERE, None), []);
        assert_eq!(told("speaker", headset), []);
    }

    fn output(id: &str, kind: Kind, default: bool) -> Device {
        Device {
            id: id.into(),
            name: id.into(),
            default,
            kind,
        }
    }

    #[test]
    fn the_output_that_was_the_default_becomes_it_again() {
        let both = |default| {
            vec![
                output("speaker", Kind::Builtin, default),
                output("headset", Kind::Headset, false),
            ]
        };
        let ours = || both(false);
        let mut wish = Wish::default();
        let mut successor = |outputs, now| wish.successor(outputs, false, now);
        assert_eq!(successor(ours(), 0.0), None, "the server is given time");
        assert_eq!(successor(ours(), 0.2), None, "also if somebody looks twice");
        // Nothing is known about them, so the kind decides.
        assert_eq!(successor(ours(), 2.0), Some("headset".into()));
        assert_eq!(successor(both(true), 4.0), None, "all is well");
        assert_eq!(successor(vec![], 10.0), None, "there is none but ours");
        assert_eq!(successor(ours(), 12.0), None, "time begins anew");
        wish.follow("speaker".into());
        let picked = wish.successor(ours(), true, 14.0);
        assert_eq!(picked, Some("speaker".into()), "ours were picked by hand");
        assert_eq!(wish.successor(vec![], true, 16.0), None);
    }

    #[test]
    fn what_quell_has_set_lasts_until_the_one_before_is_there_again() {
        let speaker = |default| output("speaker", Kind::Builtin, default);
        let screen = || output("screen", Kind::Other, false);
        let headset = || output("headset", Kind::Headset, false);
        let gone = || {
            let mut wish = Wish::default();
            wish.follow("headset".into());
            let other = wish.successor(vec![speaker(false), screen()], true, 0.0);
            assert_eq!(other, Some("speaker".into()));
            wish
        };
        let mut wish = gone();
        wish.follow("speaker".into());
        assert_eq!(wish.returned(&[speaker(true), screen()]), None);
        let all = [speaker(true), headset()];
        assert_eq!(wish.returned(&all), Some("headset".into()));
        assert_eq!(wish.returned(&all), None, "the person may choose again");

        // The other one goes as well.
        let mut wish = gone();
        let other = wish.successor(vec![screen()], true, 2.0);
        assert_eq!(other, Some("screen".into()));
        let other = wish.successor(vec![screen(), headset()], true, 4.0);
        assert_eq!(other, Some("headset".into()));
        assert_eq!(wish.earlier, None);

        // The person has chosen meanwhile.
        let mut wish = gone();
        wish.follow("screen".into());
        wish.follow("speaker".into());
        assert_eq!(wish.returned(&all), None);
    }

    #[test]
    fn what_goes_to_nobody_is_passed_on_to_an_output_with_a_bad_jack() {
        let sink = |name: &str, priorities: &[u32]| SinkInfo {
            name: text(name),
            ports: priorities
                .iter()
                .map(|&priority| PortInfo {
                    name: text("jack"),
                    port_type: PortType::Line,
                    description: None,
                    dir: PortDirection::Output,
                    priority,
                    available: PortAvailable::No,
                    availability_group: None,
                })
                .collect(),
            ..Default::default()
        };
        let told = |alone, left: Option<&str>| {
            let module = |argument| module(30, "module-loopback", argument);
            let server = Fake {
                sinks: vec![
                    sink("auto_null", &[]),
                    sink(NOWHERE, &[]),
                    sink("line", &[100, 9000]),
                    sink("screen", &[5900]),
                ],
                modules: left.map(module).into_iter().collect(),
                ..Default::default()
            };
            server.told(|server| pass_on(server, alone))
        };
        let begun = told(true, None);
        let [Command::LoadModule(module)] = &begun[..] else {
            panic!("{begun:?}")
        };
        assert_eq!(module.name, text("module-loopback"));
        let passage = module.arguments.as_ref().unwrap().to_string_lossy();
        assert!(passage.contains(" sink=line "), "{passage}");
        let gone = Command::UnloadModule(30);
        assert_eq!(told(true, Some(&passage)), [], "it is there");
        let other = passage.replace("line", "screen");
        assert_eq!(told(true, Some(&other)), [gone.clone(), begun[0].clone()]);
        assert_eq!(told(false, Some(&passage)), [gone]);
        assert_eq!(told(false, None), []);
        let others = "source=mic sink=line";
        assert_eq!(told(false, Some(others)), [], "somebody else has made it");
    }

    #[test]
    fn what_another_version_has_left_is_replaced_and_what_is_right_is_taken_over() {
        let others = module(3, "module-null-sink", "sink_name=speaker rate=48000");
        let old = Fake {
            modules: vec![
                module(
                    5,
                    "module-remap-source",
                    "source_name=quell_microphone remix=no",
                ),
                others.clone(),
                module(4, "module-null-sink", "sink_name=quell_sink channels=1"),
            ],
            ..Default::default()
        };
        // Nothing is said about the defaults, and so nothing about them can stand in the way.
        let mut expected = vec![Command::UnloadModule(5), Command::UnloadModule(4)];
        let load = |((name, _), arguments): (&(&str, &str), CString)| {
            let (name, arguments) = (text(name), Some(arguments));
            Command::LoadModule(protocol::LoadModuleParams { name, arguments })
        };
        expected.extend(MODULES.iter().zip(arguments()).map(load));
        assert_eq!(old.told(make), expected);

        let passage = module(10, "module-loopback", &format!("{PASSAGE}sink=line"));
        // PipeWire gives the numbers of modules that are gone to others.
        let ours = MODULES.iter().zip(arguments()).zip([9, 6, 8]);
        let ours = ours.map(|(((name, _), arguments), index)| {
            module(index, name, &arguments.to_string_lossy())
        });
        let mut modules: Vec<_> = ours.chain([others, passage]).collect();
        modules.sort_by_key(|module| module.index);
        let crashed = || Fake {
            modules: modules.clone(),
            ..Default::default()
        };
        assert_eq!(crashed().told(make), []);
        let expected = [10, 8, 6, 9].map(Command::UnloadModule);
        assert_eq!(crashed().told(clear), expected, "the microphone goes first");
    }
}
