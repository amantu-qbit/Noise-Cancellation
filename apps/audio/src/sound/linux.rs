//! PulseAudio, and PipeWire, which speaks the same language.

use super::{busy, denied, gone, mute};
use super::{Begin, Capture, Format, Lost, Sound, Source, Stream, Supply};
use crate::clock;
use crate::pulse::{self, text, Connection, End, Layout};
use crate::state::{Code, Device, Devices, Kind, Problem};
use pulseaudio::protocol::port_info::{PortAvailable, PortInfo};
use pulseaudio::protocol::{self, Command, Prop, ProtocolError, PulseError};
use std::ffi::CStr;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// The sound server of the person who uses the computer.
#[derive(Default)]
pub struct Server {
    /// The line for questions, which is kept from one to the next.
    line: Mutex<Option<Connection>>,
}

impl Server {
    /// Have `ask` put questions to the server.
    fn ask<T>(&self, ask: impl Fn(&mut Connection) -> pulse::Result<T>) -> pulse::Result<T> {
        let mut line = self.line.lock().unwrap_or_else(PoisonError::into_inner);
        match line.as_mut().map(&ask) {
            // An answer, even if it is that there is no such thing.
            Some(answer @ (Ok(_) | Err(ProtocolError::ServerError(_)))) => return answer,
            // The server may have been started anew.
            _ => *line = None,
        }
        ask(line.insert(Connection::open()?))
    }
}

impl Sound for Server {
    fn scan(&self) -> Result<Devices, Problem> {
        self.ask(scan).map_err(|_| mute())
    }

    fn is_recorded(&self, input: &str) -> bool {
        self.ask(|server| is_recorded(server, input))
            .unwrap_or(true)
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
        let mut supply = begin(rate);
        let mut frames = vec![[0.0; 2]; rate as usize];
        let fill = move |samples: &mut [f32]| {
            let count = samples.len() / if mono { 1 } else { 2 };
            let frames = &mut frames[..count];
            supply.fill(clock::now(), frames);
            if mono {
                for (sample, [left, right]) in samples.iter_mut().zip(frames) {
                    *sample = 0.5 * (*left + *right);
                }
            } else {
                samples.copy_from_slice(frames.as_flattened());
            }
        };
        let ended = move |end| lost(why(end));
        let stream = server
            .play(&sink.name, c"Clean sound", layout, fill, ended)
            .map_err(told)?;
        Ok(Box::new(stream))
    }
}

/// The time between two blocks. PipeWire works in blocks of a power of two and would add another
/// one to anything in between.
fn period(server: &mut Connection) -> Duration {
    let info = server.ask::<protocol::ServerInfo>(Command::GetServerInfo);
    let name = info
        .ok()
        .and_then(|info| info.server_name)
        .unwrap_or_default();
    match name.to_string_lossy().contains("PipeWire") {
        true => Duration::from_secs(512) / 48_000,
        false => Duration::from_millis(10),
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
            kind: kind(&sink.name, &sink.props),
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

    fn properties(all: &[(Prop, &CStr)]) -> protocol::Props {
        let mut properties = protocol::Props::new();
        for (property, value) in all {
            properties.set(*property, *value);
        }
        properties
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
