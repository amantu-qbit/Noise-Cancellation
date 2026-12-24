//! Who has chosen the default input. The servers remember a choice by its name also while that
//! input is away, but tell nobody: a program learns only which one is the default now. So the file
//! is read in which they write it down.
//!
//! Without a choice the server takes the best input that is there, and a new headset at once. The
//! choice of a program counts as one of the person, and cannot be taken back. What does the same is
//! a choice of something that is never there.

use super::plugged;
use crate::everywhere::Chosen;
use crate::pulse::{self, text, Connection, SINK};
use pulseaudio::protocol::{self, Command, Prop};
use std::fs;
use std::path::{Path, PathBuf};

/// The name of an input that is never there.
const NOBODY: &str = "quell_nobody";
/// How all of ours begin.
const OURS: &str = "quell_";

/// The name of the chosen input that the server has written down. `variable` looks up a variable
/// of the environment.
pub fn written(is_pipewire: bool, variable: impl Fn(&str) -> Option<String>) -> Option<String> {
    let folder = |name, folder| variable(name).map(|base| Path::new(&base).join(folder));
    if is_pipewire {
        let places = [
            folder("XDG_STATE_HOME", "wireplumber/default-nodes"),
            folder("HOME", ".local/state/wireplumber/default-nodes"),
        ];
        let mut places = places.into_iter().flatten();
        let text = places.find_map(|path| fs::read_to_string(path).ok())?;
        let mut lines = text.lines();
        lines
            .find_map(|line| line.strip_prefix("default.configured.audio.source="))
            .map(Into::into)
    } else {
        let places = [
            folder("PULSE_STATE_PATH", ""),
            folder("XDG_CONFIG_HOME", "pulse"),
            folder("HOME", ".config/pulse"),
            folder("HOME", ".pulse"),
        ];
        let path = places.into_iter().flatten().find_map(|path| latest(&path));
        let name = fs::read_to_string(path?).ok()?;
        Some(name.trim_end().into()).filter(|name: &String| !name.is_empty())
    }
}

/// The file with the choice of an input. The id of the computer comes first in its name, since
/// several may share the folder.
fn latest(folder: &Path) -> Option<PathBuf> {
    let files = fs::read_dir(folder).ok()?.flatten().filter(|file| {
        let name = file.file_name();
        name.to_string_lossy().ends_with("-default-source")
    });
    let time = |file: &fs::DirEntry| file.metadata().and_then(|data| data.modified()).ok();
    files.max_by_key(time).map(|file| file.path())
}

/// Who has chosen the input if this name is `written` down and `current` is the default, or `None`
/// if it was written down before that.
pub fn chosen(
    written: Option<&str>,
    current: &str,
    is_there: impl Fn(&str) -> bool,
) -> Option<Chosen> {
    match written {
        Some(NOBODY) => Some(Chosen::Nobody),
        Some(name) if name == current => Some(Chosen::Input(name.into())),
        // Ours may be away, but by the time it comes back it is no choice any more.
        Some(name) if !is_ours(name) && !is_there(name) => Some(Chosen::Input(name.into())),
        _ => None,
    }
}

/// Whether it is one that Quell has made.
pub fn is_ours(name: &str) -> bool {
    name.starts_with(OURS)
}

/// Whether there is an input with this name.
pub fn is_there(server: &mut Connection, name: &str) -> pulse::Result<bool> {
    let sources: protocol::SourceInfoList = server.ask(Command::GetSourceInfoList)?;
    let mut names = sources.iter().map(|source| source.name.to_string_lossy());
    Ok(names.any(|source| source == name))
}

/// Make `input` the choice of the person, or that of nobody.
pub fn choose(server: &mut Connection, input: Option<&str>) -> pulse::Result<()> {
    let name = input.unwrap_or(NOBODY);
    let choice = Command::SetDefaultSource(text(name));
    if is_there(server, name)? {
        return server.tell(choice);
    }
    // The server does not take a name that it does not know at this moment, so there is one for a
    // few milliseconds.
    let arguments = format!("source_name={name} master={SINK}.monitor");
    let module = Command::LoadModule(protocol::LoadModuleParams {
        name: text("module-remap-source"),
        arguments: Some(text(&arguments)),
    });
    let protocol::LookupReply(module) = server.ask(module)?;
    let done = server.tell(choice);
    server.tell(Command::UnloadModule(module))?;
    done
}

/// The input that the server would take if nobody had chosen any: `now`, except if there is a
/// better one.
pub fn best(server: &mut Connection, now: Option<&str>) -> pulse::Result<Option<String>> {
    let info: protocol::ServerInfo = server.ask(Command::GetServerInfo)?;
    let is_pipewire = pulse::is_pipewire(&info);
    let sources: protocol::SourceInfoList = server.ask(Command::GetSourceInfoList)?;
    let mut best: Option<(i64, String)> = None;
    for source in &sources {
        let name = source.name.to_string_lossy();
        let is_monitor = source.monitor_of_sink_index.is_some();
        if is_monitor || is_ours(&name) || !plugged(&source.ports) {
            continue;
        }
        let rank = rank(is_pipewire, &source.props);
        let is_better = best.as_ref().is_none_or(|(highest, _)| {
            rank > *highest || (rank == *highest && Some(&*name) == now)
        });
        if is_better {
            best = Some((rank, name.into_owned()));
        }
    }
    Ok(best.map(|(_, name)| name))
}

/// How much the server likes a device. PulseAudio does not tell, so this is the sum that it does
/// itself. WirePlumber goes by a number that every device has if it is a real one.
fn rank(is_pipewire: bool, properties: &protocol::Props) -> i64 {
    let property = |property: Prop| {
        let value = properties.get(property).unwrap_or_default();
        let value = value.strip_suffix(b"\0").unwrap_or(value);
        String::from_utf8_lossy(value).into_owned()
    };
    if is_pipewire {
        let priority = properties.get_bytes(c"priority.session");
        let priority = priority.map(|value| value.strip_suffix(b"\0").unwrap_or(value));
        let priority = priority.and_then(|value| std::str::from_utf8(value).ok()?.parse().ok());
        return priority.unwrap_or(-1);
    }
    let class = match property(Prop::DeviceClass).as_str() {
        "sound" => 9000,
        "modem" => 0,
        _ => 1000,
    };
    let form = match property(Prop::DeviceFormFactor).as_str() {
        "headphone" => 900,
        "hifi" => 600,
        "speaker" => 500,
        "portable" => 450,
        _ => 0,
    };
    let bus = match property(Prop::DeviceBus).as_str() {
        "bluetooth" => 50,
        "usb" => 40,
        "pci" => 30,
        _ => 0,
    };
    let profile = match property(Prop::DeviceProfileName) {
        profile if profile.starts_with("analog-") => 9,
        profile if profile.starts_with("iec958-") => 8,
        _ => 0,
    };
    class + form + bus + profile
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    #[test]
    fn what_the_servers_have_written_down_is_understood() {
        let folder = std::env::temp_dir().join(format!("quell-test-choice-{}", std::process::id()));
        let variable = |name: &str| {
            let is_home = name == "HOME";
            is_home.then(|| folder.to_string_lossy().into_owned())
        };
        assert_eq!([true, false].map(|is| written(is, variable)), [None, None]);
        let write = |path: &str, text: &str| {
            let path = folder.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        write(".config/pulse/0123-default-sink", "speaker\n");
        write(".config/pulse/0123-default-source", "headset\n");
        write(
            ".local/state/wireplumber/default-nodes",
            "[default-nodes]\ndefault.configured.audio.sink=speaker\n\
             default.configured.audio.source=usb\ndefault.configured.audio.source.0=mic\n",
        );
        assert_eq!(written(false, variable).as_deref(), Some("headset"));
        assert_eq!(written(true, variable).as_deref(), Some("usb"));
        write(".config/pulse/0123-default-source", "\n");
        assert_eq!(written(false, variable), None);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_choice_is_told_from_what_the_server_has_taken_instead() {
        let ask = |written, current| chosen(written, current, |id| ["mic", "usb"].contains(&id));
        let input = |id: &str| Some(Chosen::Input(id.into()));
        assert_eq!(ask(Some("mic"), "mic"), input("mic"));
        assert_eq!(ask(Some("headset"), "mic"), input("headset"), "it is away");
        assert_eq!(ask(Some(NOBODY), "mic"), Some(Chosen::Nobody));
        // Somebody has just chosen another one, or nobody ever has any.
        for written in [Some("usb"), Some("quell_microphone"), None] {
            assert_eq!(ask(written, "mic"), None);
        }
    }

    #[test]
    fn devices_are_ranked_as_the_servers_do() {
        let rank = |is_pipewire, all: &[(Prop, &CStr)]| {
            let mut properties = protocol::Props::new();
            for (property, value) in all {
                properties.set(*property, *value);
            }
            super::rank(is_pipewire, &properties)
        };
        let sound = (Prop::DeviceClass, c"sound");
        let ranks = [
            rank(false, &[(Prop::DeviceClass, c"modem")]),
            rank(false, &[]),
            rank(false, &[sound]),
            rank(false, &[sound, (Prop::DeviceBus, c"pci")]),
            rank(false, &[sound, (Prop::DeviceBus, c"usb")]),
            rank(false, &[sound, (Prop::DeviceBus, c"bluetooth")]),
            rank(false, &[sound, (Prop::DeviceFormFactor, c"headphone")]),
        ];
        assert!(ranks.is_sorted_by(|one, next| one < next), "{ranks:?}");

        let mut properties = protocol::Props::new();
        assert_eq!(super::rank(true, &properties), -1);
        properties.set_bytes(c"priority.session", c"2009".to_bytes_with_nul());
        assert_eq!(super::rank(true, &properties), 2009);
    }
}
