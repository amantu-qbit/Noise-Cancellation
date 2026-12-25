//! PulseAudio, and PipeWire, which speaks the same language.

use super::{busy, denied, gone, mute};
use super::{Begin, Capture, Format, Lost, Own, Sound, Source, Stream, Supply};
use crate::clock;
use crate::everywhere::{Chosen, Defaults};
use crate::pulse::{self, text, Connection, End, Layout, Line, SINK};
use crate::state::{Code, Device, Devices, Kind, Problem};
use pulseaudio::protocol::port_info::{PortAvailable, PortInfo, PortType};
use pulseaudio::protocol::{self, Command, Prop, ProtocolError, PulseError};
use std::ffi::CStr;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;

mod choice;

/// The sound server of the person who uses the computer.
#[derive(Default)]
pub struct Server {
    line: Line,
    /// Whether an app was recording from the Quell microphone when that was last asked, which
    /// happens a few times per second.
    recorded: Arc<AtomicBool>,
}

impl Sound for Server {
    fn scan(&self) -> Result<Devices, Problem> {
        self.line.ask(scan).map_err(|_| mute())
    }

    fn default_inputs(&self) -> Result<Defaults, Problem> {
        // An old line may get an old answer, which would look as if somebody else had chosen.
        self.line.renew();
        let info = |server: &mut Connection| server.ask(Command::GetServerInfo);
        let info: protocol::ServerInfo = self.line.ask(info).map_err(|_| mute())?;
        let name = info.default_source_name;
        let name = name.map(|name| name.to_string_lossy().into_owned());
        Ok(Defaults {
            general: name.clone(),
            calls: name,
        })
    }

    fn set_defaults(&self, defaults: &Defaults) -> Result<(), Problem> {
        let Some(input) = &defaults.general else {
            return Ok(());
        };
        let change = |server: &mut Connection| server.tell(Command::SetDefaultSource(text(input)));
        self.line.ask(change).map_err(told)
    }

    fn chosen_input(&self, current: &Defaults) -> Chosen {
        let Some(current) = &current.general else {
            return Chosen::Unknown;
        };
        let is_pipewire = |server: &mut Connection| {
            let info = server.ask(Command::GetServerInfo)?;
            Ok(pulse::is_pipewire(&info))
        };
        let Ok(is_pipewire) = self.line.ask(is_pipewire) else {
            return Chosen::Unknown;
        };
        let written = choice::written(is_pipewire, |name| std::env::var(name).ok());
        let is_there = |id: &str| {
            let there = self.line.ask(|server| choice::is_there(server, id));
            there.unwrap_or(true)
        };
        if let Some(chosen) = choice::chosen(written.as_deref(), current, is_there) {
            return chosen;
        }
        if choice::is_ours(current) || (is_pipewire && written.is_none()) {
            return Chosen::Nobody;
        }
        if is_pipewire {
            return Chosen::Input(current.clone());
        }
        // PulseAudio writes it down only after five seconds. If another one is the default without
        // any choice, there was one.
        let _ = self.choose_input(None);
        match self.default_inputs() {
            Ok(Defaults { general, .. }) if general.as_ref() == Some(current) => Chosen::Nobody,
            _ => Chosen::Input(current.clone()),
        }
    }

    fn choose_input(&self, input: Option<&str>) -> Result<bool, Problem> {
        let choose = |server: &mut Connection| choice::choose(server, input);
        self.line.ask(choose).map(|_| true).map_err(told)
    }

    fn best_input(&self, now: Option<&str>) -> Option<String> {
        let best = |server: &mut Connection| choice::best(server, now);
        self.line.ask(best).ok().flatten()
    }

    fn is_recorded(&self, input: &str) -> bool {
        let recorded = self.line.ask(|server| is_recorded(server, input));
        let recorded = recorded.unwrap_or(true);
        self.recorded.store(recorded, Relaxed);
        recorded
    }

    fn record(
        &self,
        source: &Source,
        begin: Begin<Format, Capture>,
        lost: Lost,
    ) -> Result<Stream, Problem> {
        let mut server = Connection::open().map_err(|_| mute())?;
        let (question, name) = match source {
            Source::Microphone(id) => (
                protocol::GetSourceInfo {
                    name: Some(text(id)),
                    index: None,
                },
                c"Microphone",
            ),
            Source::Speakers(id) => {
                let sink = protocol::GetSinkInfo {
                    name: Some(text(id)),
                    index: None,
                };
                let sink: protocol::SinkInfo =
                    server.ask(Command::GetSinkInfo(sink)).map_err(told)?;
                let index = sink.monitor_source_index;
                (
                    protocol::GetSourceInfo { name: None, index },
                    c"Echo reference",
                )
            }
        };
        let source: protocol::SourceInfo =
            server.ask(Command::GetSourceInfo(question)).map_err(told)?;
        let rate = source.sample_spec.sample_rate;
        let layout = Layout {
            rate,
            channels: source.channel_map,
            period: period(&mut server),
        };
        let channels = source.channel_map.num_channels() as usize;
        let mut capture = begin(Format { rate, channels });
        let take = move |bytes: &[u8]| {
            let samples = bytes.as_chunks().0.iter().copied();
            capture.take(clock::now(), samples.map(f32::from_le_bytes));
        };
        let ended = move |end| lost(why(end));
        let stream = server
            .record(&source.name, name, layout, take, ended)
            .map_err(told)?;
        Ok(Box::new(stream))
    }

    fn play(
        &self,
        output: &str,
        begin: Begin<u32, Box<dyn Supply>>,
        lost: Lost,
    ) -> Result<Stream, Problem> {
        let recorded = (output == SINK).then(|| self.recorded.clone());
        play(None, output, recorded, begin, lost)
    }

    fn play_own(
        &self,
        own: Own,
        output: &str,
        begin: Begin<u32, Box<dyn Supply>>,
        lost: Lost,
    ) -> Result<Stream, Problem> {
        play(Some(own), output, None, begin, lost)
    }
}

/// Play for a call, or something that the person alone hears. If it is known whether anybody hears
/// it, `recorded` says so.
fn play(
    own: Option<Own>,
    output: &str,
    recorded: Option<Arc<AtomicBool>>,
    begin: Begin<u32, Box<dyn Supply>>,
    lost: Lost,
) -> Result<Stream, Problem> {
    let mut server = Connection::open().map_err(|_| mute())?;
    let question = protocol::GetSinkInfo {
        name: Some(text(output)),
        index: None,
    };
    let sink: protocol::SinkInfo = server.ask(Command::GetSinkInfo(question)).map_err(told)?;
    let rate = sink.sample_spec.sample_rate;
    let mono = sink.channel_map.num_channels() == 1;
    let channels = if mono {
        protocol::ChannelMap::mono()
    } else {
        protocol::ChannelMap::stereo()
    };
    let layout = Layout {
        rate,
        channels,
        period: period(&mut server),
    };
    let fill = fill(begin(rate), rate, mono, recorded);
    let ended = move |end| lost(why(end));
    // What people see in the mixer.
    let name = match own {
        None => c"Clean sound for calls",
        Some(Own::Voice) => c"Clean sound",
        Some(Own::Recording) => c"Played recording",
    };
    // Who turns down what he hears himself wants it like that the next time as well.
    let full = own.is_none();
    let stream = server
        .play(&sink.name, name, full, layout, fill, ended)
        .map_err(told)?;
    Ok(Box::new(stream))
}

/// What fills the blocks of a stream from `supply`, and says whether anybody hears them.
fn fill(
    mut supply: Box<dyn Supply>,
    rate: u32,
    mono: bool,
    recorded: Option<Arc<AtomicBool>>,
) -> impl FnMut(&mut [f32], bool) -> bool {
    let mut frames = vec![[0.0; 2]; rate as usize];
    move |samples, broke| {
        let count = samples.len() / if mono { 1 } else { 2 };
        let frames = &mut frames[..count];
        if broke {
            supply.broke();
        }
        supply.fill(clock::now(), frames);
        if mono {
            for (sample, [left, right]) in samples.iter_mut().zip(frames) {
                *sample = 0.5 * (*left + *right);
            }
        } else {
            samples.copy_from_slice(frames.as_flattened());
        }
        let someone = recorded
            .as_ref()
            .is_none_or(|recorded| recorded.load(Relaxed));
        someone && samples.iter().any(|sample| *sample != 0.0)
    }
}

/// The time between two blocks. PipeWire works in blocks of a power of two and would add another
/// one to anything in between.
fn period(server: &mut Connection) -> Duration {
    match server.ask(Command::GetServerInfo) {
        Ok(info) if pulse::is_pipewire(&info) => Duration::from_secs(512) / 48_000,
        _ => Duration::from_millis(10),
    }
}

/// The state of the source is no help: with PipeWire the one of Quell runs whenever something is
/// played to it.
fn is_recorded(server: &mut Connection, input: &str) -> pulse::Result<bool> {
    let source = protocol::GetSourceInfo {
        name: Some(text(input)),
        index: None,
    };
    let source: protocol::SourceInfo = server.ask(Command::GetSourceInfo(source))?;
    let recordings: protocol::SourceOutputInfoList =
        server.ask(Command::GetSourceOutputInfoList)?;
    let is_ours = |recording: &protocol::SourceOutputInfo| {
        recording.source_index == source.index && !recording.corked
    };
    Ok(recordings.iter().any(is_ours))
}

fn scan(server: &mut Connection) -> pulse::Result<Devices> {
    let info: protocol::ServerInfo = server.ask(Command::GetServerInfo)?;
    let sources: protocol::SourceInfoList = server.ask(Command::GetSourceInfoList)?;
    let sinks: protocol::SinkInfoList = server.ask(Command::GetSinkInfoList)?;
    let inputs = sources
        .iter()
        // What an output plays is no microphone.
        .filter(|source| source.monitor_of_sink_index.is_none() && plugged(&source.ports))
        .map(|source| Device {
            default: Some(&source.name) == info.default_source_name.as_ref(),
            kind: kind(&source.name, &source.props),
            ..device(&source.name, source.description.as_deref())
        });
    let outputs = sinks
        .iter()
        // PipeWire makes one up when there is none.
        .filter(|sink| sink.name.as_c_str() != c"auto_null" && plugged(&sink.ports))
        .map(|sink| Device {
            default: Some(&sink.name) == info.default_sink_name.as_ref(),
            kind: match sink.ports.get(sink.active_port) {
                Some(port) if worn(port) => Kind::Headset,
                _ => kind(&sink.name, &sink.props),
            },
            ..device(&sink.name, sink.description.as_deref())
        });
    Ok(Devices {
        inputs: inputs.collect(),
        outputs: outputs.collect(),
    })
}

fn device(name: &CStr, description: Option<&CStr>) -> Device {
    Device {
        id: name.to_string_lossy().into_owned(),
        name: description.unwrap_or(name).to_string_lossy().into_owned(),
        default: false,
        kind: Kind::Other,
    }
}

/// Whether anything is plugged into one of the jacks, as far as they can tell.
fn plugged(ports: &[PortInfo]) -> bool {
    ports.is_empty() || ports.iter().any(|port| port.available != PortAvailable::No)
}

/// Whether what is plugged in there sits on the ears. The device is the same one without it.
fn worn(port: &PortInfo) -> bool {
    matches!(port.port_type, PortType::Headphones | PortType::Headset)
}

fn kind(name: &CStr, properties: &protocol::Props) -> Kind {
    let property = |property| {
        let value = properties.get(property).unwrap_or_default();
        String::from_utf8_lossy(value)
            .trim_end_matches('\0')
            .to_lowercase()
    };
    let name = name.to_string_lossy();
    // The names say it as well, and PipeWire does not always hand on the property.
    let bus = match property(Prop::DeviceBus) {
        bus if !bus.is_empty() => bus,
        _ if name.starts_with("bluez") => "bluetooth".into(),
        _ if name.contains(".usb-") => "usb".into(),
        _ if name.contains(".pci-") || name.contains(".platform-") => "pci".into(),
        bus => bus,
    };
    match (bus.as_str(), property(Prop::DeviceFormFactor).as_str()) {
        ("bluetooth", _) => Kind::Bluetooth,
        (_, "headset" | "headphone" | "hands-free") => Kind::Headset,
        ("usb", _) => Kind::Usb,
        ("pci", _) | (_, "internal") => Kind::Builtin,
        _ if name.starts_with("alsa") => Kind::Other,
        _ => Kind::Virtual,
    }
}

fn why(end: End) -> Problem {
    match end {
        End::Killed => gone(),
        End::Disconnected => Problem::new(Code::Other, "The sound server was stopped."),
    }
}

fn told(error: ProtocolError) -> Problem {
    match error {
        ProtocolError::ServerError(PulseError::AccessDenied) => denied(),
        ProtocolError::ServerError(PulseError::Busy) => busy(),
        ProtocolError::ServerError(PulseError::NoEntity) => gone(),
        ProtocolError::ServerError(error) => {
            Problem::new(Code::Other, format!("The sound server says: {error}."))
        }
        _ => mute(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    fn properties(all: &[(Prop, &CStr)]) -> protocol::Props {
        let mut properties = protocol::Props::new();
        for (property, value) in all {
            properties.set(*property, *value);
        }
        properties
    }

    #[test]
    fn a_stream_is_heard_if_it_has_sound_and_somebody_listens() {
        /// A step of the voice, and how many holes there were.
        struct Steady(f32, Arc<AtomicU32>);
        impl Supply for Steady {
            fn fill(&mut self, _: f64, frames: &mut [[f32; 2]]) {
                frames.fill([self.0; 2]);
            }
            fn broke(&mut self) {
                self.1.fetch_add(1, Relaxed);
            }
        }
        let recorded = |yes| Some(Arc::new(AtomicBool::new(yes)));
        for (sound, recorded, expected) in [
            (0.1, recorded(true), true),
            (0.1, recorded(false), false),
            // What the person hears himself, and outputs of which nobody knows who listens.
            (0.1, None, true),
            (0.0, recorded(true), false),
            (0.0, None, false),
        ] {
            for mono in [false, true] {
                let holes = Arc::default();
                let supply = Box::new(Steady(sound, Arc::clone(&holes)));
                let mut fill = fill(supply, 48_000, mono, recorded.clone());
                let mut samples = [1.0; 960];
                for broke in [false, true, false] {
                    assert_eq!(fill(&mut samples, broke), expected);
                }
                assert!(samples.iter().all(|sample| *sample == sound));
                assert_eq!(holes.load(Relaxed), 1);
            }
        }
    }

    #[test]
    fn headphones_in_a_socket_are_worn_and_loudspeakers_are_not() {
        for (port_type, expected) in [
            (PortType::Headphones, true),
            (PortType::Headset, true),
            (PortType::Speaker, false),
            (PortType::Line, false),
            (PortType::Unknown, false),
        ] {
            let port = PortInfo {
                name: c"port".into(),
                port_type,
                description: None,
                dir: protocol::port_info::PortDirection::Output,
                priority: 0,
                available: PortAvailable::Yes,
                availability_group: None,
            };
            assert_eq!(worn(&port), expected, "{port_type:?}");
        }
    }

    #[test]
    fn the_kind_of_a_device_is_known_from_what_the_server_says() {
        let usb = (Prop::DeviceBus, c"usb");
        let headset = (Prop::DeviceFormFactor, c"headset");
        let bluetooth = (Prop::DeviceBus, c"bluetooth");
        for (name, all, expected) in [
            (
                c"alsa_input.usb-Shure_MV7-00.mono-fallback",
                &[usb][..],
                Kind::Usb,
            ),
            (
                c"alsa_input.usb-Jabra-00.mono-fallback",
                &[usb, headset],
                Kind::Headset,
            ),
            (
                c"bluez_source.00_11.headset_head_unit",
                &[bluetooth, headset],
                Kind::Bluetooth,
            ),
            // PipeWire, without the property.
            (c"bluez_input.00_11.0", &[], Kind::Bluetooth),
            (
                c"alsa_input.pci-0000_00_1f.3.analog-stereo",
                &[],
                Kind::Builtin,
            ),
            (c"alsa_input.usb-Shure_MV7-00.mono-fallback", &[], Kind::Usb),
            (c"alsa_input.other", &[], Kind::Other),
            (
                c"easyeffects_source",
                &[(Prop::DeviceClass, c"filter")],
                Kind::Virtual,
            ),
        ] {
            assert_eq!(kind(name, &properties(all)), expected, "{name:?} {all:?}");
        }
    }
}
