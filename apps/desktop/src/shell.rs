//! What holds the window, the icon and the engine together.

use crate::store::{self, Kept, Names, Settings, Theme, Writer};
use crate::{tray, window};
use quell_audio::{Engine, Event, File, FileState, State};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::mem;
use std::sync::{Mutex, MutexGuard, PoisonError};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_autostart::ManagerExt;

const FILE: &str = "settings.json";
/// What the default microphone was before the one of Quell. The engine writes it.
const USUAL: &str = "usual-microphone.json";

pub struct Shell {
    app: AppHandle,
    /// Gone when the app ends.
    engine: Mutex<Option<Engine>>,
    /// Whoever tells the window something holds the lock until that is on its way. So the window
    /// hears everything in the order in which it has happened.
    inside: Mutex<Inside>,
}

struct Inside {
    settings: Settings,
    names: Names,
    /// What the engine has told last.
    state: State,
    /// What the file says, or is about to.
    kept: Kept,
    writer: Writer,
}

/// The state as the window knows it: that of the engine, and what the shell adds.
#[derive(Clone, Serialize)]
struct Whole<'a> {
    version: &'static str,
    settings: &'a Settings,
    names: &'a Names,
    #[serde(flatten)]
    state: &'a State,
    pictures: Vec<Picture<'a>>,
}

/// What the trial or a file looks like. The window is told only when that has changed.
#[derive(Clone, Debug, PartialEq, Serialize)]
struct Picture<'a> {
    /// Of a file, or else of the trial.
    id: Option<u32>,
    before: &'a [f32],
    after: &'a [f32],
}

impl Shell {
    pub fn start(app: &AppHandle) -> tauri::Result<()> {
        let folder = app.path().app_config_dir()?;
        let path = folder.join(FILE);
        let kept = store::read(&path);
        let choices = kept.choices.clone();
        // Only what really is the case is shown.
        let mut settings = kept.settings.clone();
        settings.autostart = app.autolaunch().is_enabled().unwrap_or(false);
        let on = settings.start_on && settings.first_run_done;

        let told = app.clone();
        let engine = Engine::new(choices, folder.join(USUAL), move |event| {
            if let Some(shell) = told.try_state::<Self>() {
                shell.hear(event);
            }
        });
        if on {
            engine.set_live(true);
        }
        app.manage(Self {
            app: app.clone(),
            inside: Mutex::new(Inside {
                settings,
                names: kept.names.clone(),
                state: engine.state(),
                kept,
                writer: Writer::new(path),
            }),
            engine: Mutex::new(Some(engine)),
        });
        // The engine may have told something before there was anybody to hear it. Whatever it tells
        // from now on has to wait for the lock.
        let shell = app.state::<Self>();
        let mut inside = shell.inside();
        if let Some(state) = shell.engine(Engine::state) {
            inside.follow(state);
        }
        Ok(())
    }

    /// Put right what an app that was ended by force has left behind.
    pub fn tidy(app: &AppHandle) -> tauri::Result<()> {
        Engine::tidy(app.path().app_config_dir()?.join(USUAL));
        Ok(())
    }

    /// Have the engine do something, unless the app is about to end. No order waits for anything.
    pub fn engine<T>(&self, order: impl FnOnce(&Engine) -> T) -> Option<T> {
        let engine = self.engine.lock().unwrap_or_else(PoisonError::into_inner);
        engine.as_ref().map(order)
    }

    fn inside(&self) -> MutexGuard<'_, Inside> {
        // Nothing in here can be left half done.
        self.inside.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Something has happened in the engine.
    fn hear(&self, event: Event) {
        let name = event.name();
        match event {
            Event::State(state) => {
                tray::follow(&self.app, &state);
                let mut inside = self.inside();
                let before = inside.follow(state);
                self.tell(&inside, Some(&before));
            }
            // The window may be about to close.
            other => drop(self.app.emit_to(window::LABEL, name, other)),
        }
    }

    /// Tell the window everything. It asks for that when it has just been opened.
    pub fn greet(&self) {
        self.tell(&self.inside(), None);
    }

    /// Tell the window how things are, without the pictures that it has seen `before`.
    fn tell(&self, inside: &Inside, before: Option<&State>) {
        let whole = Whole {
            version: env!("CARGO_PKG_VERSION"),
            settings: &inside.settings,
            names: &inside.names,
            state: &inside.state,
            pictures: pictures(&inside.state, before),
        };
        let _ = self.app.emit_to(window::LABEL, "state", whole);
    }

    /// What the engine has told last.
    pub fn state(&self) -> State {
        self.inside().state.clone()
    }

    pub fn settings(&self) -> Settings {
        self.inside().settings.clone()
    }

    /// Change one of the settings. A name or a value that does not exist is an error of the
    /// window.
    pub fn set(&self, name: &str, value: Value) -> Result<(), String> {
        let wrong = || format!("{name} cannot be {value}");
        let flag = || value.as_bool().ok_or_else(wrong);
        if name == "autostart" {
            let login = self.app.autolaunch();
            let done = if flag()? {
                login.enable()
            } else {
                login.disable()
            };
            done.map_err(|error| format!("The system refused: {error}."))?;
        }
        let mut dress = None;
        let mut inside = self.inside();
        let settings = &mut inside.settings;
        match name {
            "autostart" => settings.autostart = flag()?,
            "keep_in_tray" => settings.keep_in_tray = flag()?,
            "start_on" => settings.start_on = flag()?,
            "first_run_done" => settings.first_run_done = flag()?,
            "theme" => {
                let theme = Theme::deserialize(&value).map_err(|_| wrong())?;
                settings.theme = theme;
                dress = Some(theme);
            }
            _ => return Err(format!("There is no setting {name}.")),
        }
        inside.keep();
        // Nothing of what the engine has told is new.
        self.tell(&inside, Some(&inside.state));
        // Windows tells the app at once, before this returns, that the theme has changed, and then
        // the app looks at its settings.
        drop(inside);
        if let Some(theme) = dress {
            window::dress(&self.app, theme);
        }
        Ok(())
    }

    /// End the app. If clean recordings would be lost, the window asks first.
    pub fn quit(&self) {
        if has_unsaved(&self.state()) {
            window::show(&self.app);
            let _ = self.app.emit_to(window::LABEL, "quit", ());
        } else {
            self.app.exit(0);
        }
    }

    /// The app ends. When this returns, nothing of it is left in the sound system.
    pub fn close(&self) {
        let mut engine = self.engine.lock().unwrap_or_else(PoisonError::into_inner);
        let engine = engine.take();
        drop(engine);
        self.inside().writer.close();
    }
}

impl Inside {
    /// Take over what the engine has told, and return what it had told before.
    fn follow(&mut self, state: State) -> State {
        self.names.follow(&self.state.live, &state);
        let before = mem::replace(&mut self.state, state);
        self.keep();
        before
    }

    /// See to it that the file says what is the case.
    fn keep(&mut self) {
        let now = Kept {
            settings: self.settings.clone(),
            choices: self.state.choices(),
            names: self.names.clone(),
        };
        if now != self.kept {
            self.kept = now.clone();
            self.writer.keep(now);
        }
    }
}

fn has_unsaved(state: &State) -> bool {
    let lost = |file: &File| file.state == FileState::Done && !file.saved;
    state.files.iter().any(lost)
}

/// The pictures of `state` that are not the same `before`.
fn pictures<'a>(state: &'a State, before: Option<&State>) -> Vec<Picture<'a>> {
    fn all(state: &State) -> impl Iterator<Item = Picture<'_>> {
        let trial = Picture {
            id: None,
            before: &state.trial.before,
            after: &state.trial.after,
        };
        let files = state.files.iter().map(|file| Picture {
            id: Some(file.id),
            before: &file.before,
            after: &file.after,
        });
        std::iter::once(trial).chain(files)
    }
    let seen: Vec<Picture> = before.map_or_else(Vec::new, |before| all(before).collect());
    // Files keep their order, and there are seldom many.
    all(state)
        .filter(|picture| !seen.contains(picture))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use quell_audio::Choices;

    fn file(id: u32, after: &[f32]) -> File {
        File {
            id,
            name: format!("{id}.wav"),
            duration: None,
            state: FileState::Working,
            progress: 0.5,
            error: None,
            removed_db: None,
            saved: false,
            before: vec![0.5, 0.5],
            after: after.to_vec(),
        }
    }

    #[test]
    fn a_picture_is_told_when_it_is_new_and_when_somebody_asks() {
        let old = State {
            files: vec![file(1, &[0.1]), file(2, &[])],
            ..State::new(&Choices::default())
        };
        fn ids(state: &State, before: Option<&State>) -> Vec<Option<u32>> {
            let pictures = pictures(state, before);
            pictures.iter().map(|picture| picture.id).collect()
        }
        assert_eq!(ids(&old, None), [None, Some(1), Some(2)]);
        assert_eq!(ids(&old, Some(&old)), []);
        let mut new = old.clone();
        new.files[0].after.push(0.2);
        new.files.push(file(3, &[]));
        assert_eq!(ids(&new, Some(&old)), [Some(1), Some(3)]);
        new.trial.before = vec![0.25];
        assert_eq!(pictures(&new, Some(&old))[0].before, [0.25]);
        new.files.remove(1);
        assert_eq!(ids(&old, Some(&new)), [None, Some(1), Some(2)]);
    }

    #[test]
    fn only_clean_recordings_can_be_lost() {
        let mut state = State {
            files: vec![file(1, &[])],
            ..State::new(&Choices::default())
        };
        assert!(!has_unsaved(&state));
        state.files[0].state = FileState::Done;
        assert!(has_unsaved(&state));
        state.files[0].saved = true;
        assert!(!has_unsaved(&state));
    }

    #[test]
    fn the_window_gets_one_plain_object() {
        let state = State::new(&Choices::default());
        let whole = Whole {
            version: "1.2.3",
            settings: &Settings::default(),
            names: &Names::default(),
            state: &state,
            pictures: pictures(&state, None),
        };
        let value = serde_json::to_value(whole).unwrap();
        let mut keys: Vec<&String> = value.as_object().unwrap().keys().collect();
        keys.sort();
        let expected = [
            "devices",
            "files",
            "live",
            "microphone",
            "names",
            "pictures",
            "platform",
            "playing",
            "settings",
            "trial",
            "version",
        ];
        assert_eq!(keys, expected);
        assert_eq!(value["pictures"][0]["id"], Value::Null);
        assert_eq!(
            value["trial"]["before"],
            Value::Null,
            "is among the pictures"
        );
    }
}
