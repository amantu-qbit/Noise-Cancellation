//! What is kept from one start to the next, in one small file.

use quell_audio::{Choices, Device, Live, State};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

/// While a slider is being dragged nothing is written.
const PATIENCE: Duration = Duration::from_millis(400);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    pub settings: Settings,
    pub choices: Choices,
    pub names: Names,
}

/// What the chosen devices are called, to be able to say which one is missing when it is not
/// connected.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Names {
    pub input: Option<String>,
    pub output: Option<String>,
}

impl Names {
    /// Take note of the names in `state`. Before, `old` was the case.
    pub fn follow(&mut self, old: &Live, state: &State) {
        let (live, devices) = (&state.live, &state.devices);
        note(&mut self.input, &old.input, &live.input, &devices.inputs);
        note(
            &mut self.output,
            &old.output,
            &live.output,
            &devices.outputs,
        );
    }
}

/// Keep the name of the device `id`, as long as it is the chosen one.
fn note(name: &mut Option<String>, old: &Option<String>, id: &Option<String>, all: &[Device]) {
    let device = all.iter().find(|device| Some(&device.id) == id.as_ref());
    if device.is_some() || id != old {
        *name = device.map(|device| device.name.clone());
    }
}

/// Settings of the app, as the window shows them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Start along with the computer.
    pub autostart: bool,
    /// Go on without a window when that is closed.
    pub keep_in_tray: bool,
    /// Begin to remove noise at the start of the app.
    pub start_on: bool,
    pub theme: Theme,
    pub first_run_done: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            autostart: false,
            keep_in_tray: true,
            start_on: true,
            theme: Theme::System,
            first_run_done: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    System,
    Light,
    Dark,
}

/// Read what was kept. Without a file, or with one that makes no sense, it is
/// as if the app were new.
pub fn read(path: &Path) -> Kept {
    let text = fs::read_to_string(path).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

fn write(path: &Path, kept: &Kept) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    // First beside the old file and then in its place, so that there is a
    // whole one at any time.
    let beside = path.with_extension("new");
    fs::write(&beside, serde_json::to_vec_pretty(kept)?)?;
    fs::rename(&beside, path)
}

/// Writes changes to the file, on a thread of its own.
#[derive(Debug)]
pub struct Writer {
    changes: Option<Sender<Kept>>,
    thread: Option<JoinHandle<()>>,
}

impl Writer {
    pub fn new(path: PathBuf) -> Self {
        let (changes, received) = channel::<Kept>();
        let thread = std::thread::spawn(move || {
            while let Ok(mut kept) = received.recv() {
                let over = loop {
                    match received.recv_timeout(PATIENCE) {
                        Ok(newer) => kept = newer,
                        Err(end) => break end == RecvTimeoutError::Disconnected,
                    }
                };
                if let Err(error) = write(&path, &kept) {
                    eprintln!("Cannot write {}: {error}", path.display());
                }
                if over {
                    return;
                }
            }
        });
        Self {
            changes: Some(changes),
            thread: Some(thread),
        }
    }

    pub fn keep(&self, kept: Kept) {
        if let Some(changes) = &self.changes {
            let _ = changes.send(kept);
        }
    }

    /// Write what has not been written yet, and end.
    pub fn close(&mut self) {
        self.changes = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quell_audio::Kind;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("quell-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        folder
    }

    #[test]
    fn what_was_kept_is_there_again() {
        let folder = folder("kept");
        let path = folder.join("deep/settings.json");
        assert_eq!(read(&path), Kept::default());
        let mut kept = Kept::default();
        let mut writer = Writer::new(path.clone());
        for limit in [10.0, 20.0, 30.0] {
            kept.choices.limit_db = limit;
            kept.settings.theme = Theme::Dark;
            writer.keep(kept.clone());
        }
        writer.close();
        assert_eq!(read(&path), kept);
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn the_name_of_a_chosen_device_outlives_its_plug() {
        let usb = Device {
            id: "usb".into(),
            name: "Desk microphone".into(),
            default: false,
            kind: Kind::Usb,
        };
        let state = |input: Option<&str>, inputs: &[&Device]| {
            let mut state = State::new(&Choices::default());
            state.live.input = input.map(str::to_owned);
            state.devices.inputs = inputs.iter().map(|&device| device.clone()).collect();
            state
        };
        let (none, with) = (state(None, &[&usb]), state(Some("usb"), &[&usb]));
        let without = state(Some("usb"), &[]);
        let mut names = Names::default();
        names.follow(&none.live, &none);
        assert_eq!(names.input, None);
        names.follow(&none.live, &with);
        assert_eq!(names.input.as_deref(), Some("Desk microphone"));
        names.follow(&with.live, &without);
        assert_eq!(names.input.as_deref(), Some("Desk microphone"));
        names.follow(&without.live, &state(Some("other"), &[]));
        assert_eq!(names.input, None, "nobody knows this one");
        names.follow(&without.live, &none);
        assert_eq!(names, Names::default());
    }

    #[test]
    fn a_broken_file_is_no_reason_not_to_start() {
        let folder = folder("broken");
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("settings.json");
        for text in ["", "{", "[1, 2]", r#"{"settings": {"theme": "purple"}}"#] {
            fs::write(&path, text).unwrap();
            assert_eq!(read(&path), Kept::default(), "{text}");
        }
        // Fields that are missing, or not known yet, do no harm.
        fs::write(
            &path,
            r#"{"settings": {"start_on": false, "x": 1}, "choices": {"echo": false}, "y": 2}"#,
        )
        .unwrap();
        let settings = Settings {
            start_on: false,
            ..Settings::default()
        };
        let choices = Choices {
            echo: false,
            ..Choices::default()
        };
        let kept = read(&path);
        assert_eq!((kept.settings, &kept.choices), (settings, &choices));
        assert!(
            choices.every_app && choices.voice,
            "also for those who had Quell before"
        );
        fs::remove_dir_all(&folder).unwrap();
    }
}
