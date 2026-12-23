//! On Linux the sound server makes the microphone from two of its modules: an output that nobody
//! hears, and a microphone that delivers what is played there. Both are gone when Quell ends.

use super::VirtualMicrophone;
use crate::pulse::{self, text, Connection};
use crate::sound::{Begin, Lost, Sound, Stream, Supply};
use crate::state::{Code, Devices, Microphone, MicrophoneState, Problem};
use pulseaudio::protocol::{self, Command};
use std::ffi::CString;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The name of the output that nobody hears.
const SINK: &str = "quell_sink";
/// The name of the microphone.
const SOURCE: &str = "quell_microphone";

/// The modules in the order in which they are made, with the argument that tells them from others.
const MODULES: [(&str, &str); 2] = [
    ("module-null-sink", "sink_name=quell_sink "),
    ("module-remap-source", "source_name=quell_microphone "),
];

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

pub struct Modules {
    sound: Arc<dyn Sound>,
    /// Whoever changes anything at the server holds the lock.
    wish: Mutex<Wish>,
}

struct Wish {
    /// Whether the person wants the microphone.
    wanted: bool,
    /// Whether the one that is there is known to be made as it should be. A crash may have left
    /// one that another version has made.
    known: bool,
}

impl Modules {
    pub fn new(sound: Arc<dyn Sound>) -> Self {
        Self {
            sound,
            wish: Mutex::new(Wish {
                wanted: true,
                known: false,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Wish> {
        self.wish.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_wanted(&self, wanted: bool) -> pulse::Result<()> {
        let mut wish = self.lock();
        *wish = Wish {
            wanted,
            known: false,
        };
        match wanted {
            true => make(),
            false => clear(&mut Connection::open()?),
        }
    }
}

impl VirtualMicrophone for Modules {
    fn check(&self, devices: &mut Devices) -> Microphone {
        let count = devices.inputs.len() + devices.outputs.len();
        devices.inputs.retain(|device| device.id != SOURCE);
        devices.outputs.retain(|device| device.id != SINK);
        let complete = count - devices.inputs.len() - devices.outputs.len() == 2;
        let mut wish = self.lock();
        wish.known = wish.wanted && (wish.known && complete || make().is_ok());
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

/// Make the modules that are not there. Those that a crash has left behind are taken over, since
/// another app may be recording from them.
fn make() -> pulse::Result<()> {
    let mut server = Connection::open()?;
    let before: protocol::ServerInfo = server.ask(Command::GetServerInfo)?;
    let left = ours(&mut server)?;
    let whole = left.len() == 2
        && MODULES.iter().zip(ARGUMENTS).all(|((name, _), arguments)| {
            let module = left.iter().find(|module| module.name == text(name));
            module.is_some_and(|module| module.argument == Some(text(arguments)))
        });
    if whole {
        return Ok(());
    }
    clear(&mut server)?;
    for ((name, _), arguments) in MODULES.iter().zip(ARGUMENTS) {
        let (name, arguments) = (text(name), Some(text(arguments)));
        let module = Command::LoadModule(protocol::LoadModuleParams { name, arguments });
        let _: protocol::LookupReply = server.ask(module)?;
    }
    keep_defaults(&mut server, before)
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

/// Remove everything that Quell has ever made. Numbers of modules are not remembered: after a
/// restart of the server the same ones may belong to somebody else.
fn clear(server: &mut Connection) -> pulse::Result<()> {
    for module in ours(server)?.iter().rev() {
        // The second goes by itself on some servers when the first is gone.
        let _ = server.tell(Command::UnloadModule(module.index));
    }
    Ok(())
}

/// The modules that are ours, in the order in which they were made.
fn ours(server: &mut Connection) -> pulse::Result<Vec<protocol::ModuleInfo>> {
    let modules: protocol::ModuleInfoList = server.ask(Command::GetModuleInfoList)?;
    let ours = modules.into_iter().filter(|module| {
        let arguments = module
            .argument
            .as_deref()
            .unwrap_or_default()
            .to_string_lossy();
        let is = |(name, argument): &(&str, &str)| {
            module.name == text(name) && arguments.contains(argument)
        };
        MODULES.iter().any(is)
    });
    Ok(ours.collect())
}
