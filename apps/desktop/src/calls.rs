//! What the window can ask for. Nearly everything is passed on to the engine, whose answer is the
//! next state. What takes its time or can fail is answered as well: with an error that is one
//! plain sentence for the person.

use crate::links::{self, Link};
use crate::shell::Shell;
use crate::{given, window, CHECK};
use quell_audio::{Engine, Model, Problem, Side};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tauri::async_runtime::channel;
use tauri::ipc::Invoke;
use tauri::{AppHandle, Manager, State, WebviewWindow};
use tauri_plugin_dialog::{DialogExt, FileDialogBuilder, FilePath};
use tauri_plugin_opener::OpenerExt;

type Quell<'a> = State<'a, Shell>;

/// Is told what has come of something.
type Done = Box<dyn FnOnce(Result<(), Problem>) + Send>;

/// Endings of the files that can be cleaned.
const SOUND: [&str; 18] = [
    "wav", "mp3", "m4a", "m4b", "aac", "flac", "ogg", "oga", "opus", "aif", "aiff", "caf", "mp4",
    "mov", "mkv", "webm", "mka", "mp2",
];

pub fn all() -> impl Fn(Invoke) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        greet,
        set_watched,
        set_live,
        choose_input,
        choose_output,
        set_every_app,
        set_limit,
        set_echo,
        set_voice,
        set_only_mine,
        set_model,
        set_listening,
        trial_record,
        trial_play,
        trial_side,
        trial_stop,
        trial_clear,
        microphone_install,
        microphone_remove,
        microphone_check,
        files_pick,
        files_add,
        files_save,
        file_remove,
        file_play,
        file_side,
        file_stop,
        file_save,
        file_reveal,
        set_setting,
        quit,
        open_link,
    ]
}

/// Wait for what somebody else will tell. If the app ends first, nobody does.
async fn told<T: Send + 'static>(ask: impl FnOnce(Box<dyn FnOnce(T) + Send>)) -> Option<T> {
    let (sender, mut answer) = channel(1);
    // There is room for one, and there is only one.
    ask(Box::new(move |told| drop(sender.try_send(told))));
    answer.recv().await
}

/// Have the engine do something, and pass on what becomes of it.
async fn tried(quell: &Shell, order: impl FnOnce(&Engine, Done)) -> Result<(), String> {
    let result = told(|tell| {
        quell.engine(|engine| order(engine, tell));
    });
    let result = result.await.unwrap_or(Ok(()));
    result.map_err(|problem| problem.message)
}

/// The window is there. It is told everything, and from then on whatever is new.
#[tauri::command]
fn greet(app: AppHandle, quell: Quell) {
    quell.greet();
    if given(CHECK) {
        std::thread::spawn(move || check(&app));
    }
}

/// See whether the app still answers after what people do with it, and end it.
fn check(app: &AppHandle) {
    let pause = || std::thread::sleep(Duration::from_secs(1));
    let answers = |after: &str| {
        pause();
        let (sender, answer) = std::sync::mpsc::channel();
        let _ = app.run_on_main_thread(move || sender.send(()).unwrap_or(()));
        if answer.recv_timeout(Duration::from_secs(10)).is_err() {
            eprintln!("The app does not answer any more after {after}.");
            std::process::exit(1);
        }
    };
    pause();
    answers("the start");
    println!("The window has appeared.");
    // As a click does it: a call from the page comes to the app in another way than one from here.
    let before = serde_json::json!(app.state::<Shell>().settings().theme);
    for theme in ["light".into(), "dark".into(), "light".into(), before] {
        if let Some(window) = window::get(app) {
            let call = format!(
                "window.__TAURI__.core.invoke('set_setting', {{ name: 'theme', value: {theme} }})"
            );
            let _ = window.eval(call);
        }
        answers("a change of the theme");
        let now = serde_json::json!(app.state::<Shell>().settings().theme);
        if now != theme {
            eprintln!("The theme is {now} and not {theme}.");
            std::process::exit(1);
        }
    }
    for _ in 0..2 {
        window::hide(app);
        answers("closing the window");
        window::show(app);
        answers("opening the window again");
    }
    println!("It answers whatever is done with it.");
    app.exit(0);
}

/// Whether the window can be seen.
#[tauri::command]
fn set_watched(on: bool, quell: Quell) {
    quell.engine(|engine| engine.set_watched(on));
}

#[tauri::command]
fn set_live(on: bool, quell: Quell) {
    quell.engine(|engine| engine.set_live(on));
}

#[tauri::command]
fn choose_input(id: Option<String>, quell: Quell) {
    quell.engine(|engine| engine.choose_input(id));
}

#[tauri::command]
fn choose_output(id: Option<String>, quell: Quell) {
    quell.engine(|engine| engine.choose_output(id));
}

#[tauri::command]
fn set_every_app(on: bool, quell: Quell) {
    quell.engine(|engine| engine.set_every_app(on));
}

#[tauri::command]
fn set_limit(db: f32, quell: Quell) {
    quell.engine(|engine| engine.set_limit(db));
}

#[tauri::command]
fn set_echo(on: bool, quell: Quell) {
    quell.engine(|engine| engine.set_echo(on));
}

#[tauri::command]
fn set_voice(on: bool, quell: Quell) {
    quell.engine(|engine| engine.set_voice(on));
}

#[tauri::command]
fn set_only_mine(on: bool, quell: Quell) {
    quell.engine(|engine| engine.set_only_mine(on));
}

#[tauri::command]
fn set_model(model: Model, quell: Quell) {
    quell.engine(|engine| engine.set_model(model));
}

#[tauri::command]
fn set_listening(on: bool, quell: Quell) {
    quell.engine(|engine| engine.set_listening(on));
}

#[tauri::command]
fn trial_record(quell: Quell) {
    quell.engine(|engine| engine.trial_record());
}

#[tauri::command]
fn trial_play(side: Side, position: f32, quell: Quell) {
    quell.engine(|engine| engine.trial_play(side, position));
}

#[tauri::command]
fn trial_side(side: Side, quell: Quell) {
    quell.engine(|engine| engine.trial_side(side));
}

#[tauri::command]
fn trial_stop(quell: Quell) {
    quell.engine(|engine| engine.trial_stop());
}

#[tauri::command]
fn trial_clear(quell: Quell) {
    quell.engine(|engine| engine.trial_clear());
}

#[tauri::command]
async fn microphone_install(quell: Quell<'_>) -> Result<(), String> {
    tried(&quell, |engine, done| engine.microphone_install(done)).await
}

#[tauri::command]
async fn microphone_remove(quell: Quell<'_>) -> Result<(), String> {
    tried(&quell, |engine, done| engine.microphone_remove(done)).await
}

#[tauri::command]
async fn microphone_check(quell: Quell<'_>) -> Result<(), String> {
    tried(&quell, |engine, done| {
        engine.microphone_check(|| done(Ok(())))
    })
    .await
}

fn dialog(window: &WebviewWindow, title: &str) -> FileDialogBuilder<tauri::Wry> {
    window.dialog().file().set_parent(window).set_title(title)
}

/// Where in the file system the person has pointed to, if to anything.
fn place(picked: Option<Option<FilePath>>) -> Option<PathBuf> {
    picked.flatten()?.into_path().ok()
}

#[tauri::command]
async fn files_pick(window: WebviewWindow, quell: Quell<'_>) -> Result<(), String> {
    let dialog = dialog(&window, "Recordings to clean").add_filter("Sound and video", &SOUND);
    let picked = told(|tell| dialog.pick_files(tell)).await.flatten();
    let picked = picked.into_iter().flatten();
    let paths: Vec<PathBuf> = picked.filter_map(|path| path.into_path().ok()).collect();
    if !paths.is_empty() {
        quell.engine(|engine| engine.files_add(paths));
    }
    Ok(())
}

#[tauri::command]
fn files_add(paths: Vec<PathBuf>, quell: Quell) {
    quell.engine(|engine| engine.files_add(paths));
}

#[tauri::command]
fn file_remove(id: u32, quell: Quell) {
    quell.engine(|engine| engine.file_remove(id));
}

#[tauri::command]
fn file_play(id: u32, side: Side, position: f32, quell: Quell) {
    quell.engine(|engine| engine.file_play(id, side, position));
}

#[tauri::command]
fn file_side(side: Side, quell: Quell) {
    quell.engine(|engine| engine.file_side(side));
}

#[tauri::command]
fn file_stop(quell: Quell) {
    quell.engine(|engine| engine.file_stop());
}

/// Ask where the clean version of a file should go, and tell whether it is there.
#[tauri::command]
async fn file_save(id: u32, window: WebviewWindow, quell: Quell<'_>) -> Result<bool, String> {
    let known = quell.engine(|engine| engine.file_path(id)).flatten();
    let Some(name) = known.as_deref().and_then(Path::file_name) else {
        return Err("There is no clean version of this file.".into());
    };
    let dialog = dialog(&window, "Save the clean recording")
        .set_file_name(name.to_string_lossy())
        .add_filter("WAV", &["wav"]);
    let Some(path) = place(told(|tell| dialog.save_file(tell)).await) else {
        return Ok(false);
    };
    tried(&quell, |engine, done| engine.file_save(id, path, done)).await?;
    Ok(true)
}

/// Ask for a folder, save all clean versions there that are not saved yet, and tell how many
/// these are.
#[tauri::command]
async fn files_save(window: WebviewWindow, quell: Quell<'_>) -> Result<usize, String> {
    let dialog = dialog(&window, "Folder for the clean recordings");
    let Some(folder) = place(told(|tell| dialog.pick_folder(tell)).await) else {
        return Ok(0);
    };
    let files = quell.engine(|engine| engine.state().files);
    let mut count = 0;
    for file in files.unwrap_or_default().iter().filter(|file| !file.saved) {
        // Those that are not clean yet have none.
        let known = quell.engine(|engine| engine.file_path(file.id)).flatten();
        let Some(name) = known.as_deref().and_then(Path::file_name) else {
            continue;
        };
        let path = free_place(&folder, Path::new(name));
        tried(&quell, |engine, done| engine.file_save(file.id, path, done)).await?;
        count += 1;
    }
    Ok(count)
}

/// A path in `folder` at which nothing is yet.
fn free_place(folder: &Path, name: &Path) -> PathBuf {
    let (stem, ending) = (name.file_stem(), name.extension());
    let numbered = (2..).map(|number| {
        let mut name = stem.unwrap_or_default().to_owned();
        name.push(format!(" {number}"));
        let path = folder.join(name);
        ending.map_or_else(|| path.clone(), |ending| path.with_added_extension(ending))
    });
    let mut places = std::iter::once(folder.join(name)).chain(numbered);
    places
        .find(|path| !path.exists())
        .expect("no folder has room for so many files")
}

/// Show the clean version of a file where it was saved.
#[tauri::command]
fn file_reveal(id: u32, app: AppHandle, quell: Quell) -> Result<(), String> {
    let path = quell.engine(|engine| engine.file_path(id)).flatten();
    let gone = || "The file is not there any more.".to_owned();
    let path = path.filter(|path| path.exists()).ok_or_else(gone)?;
    let opener = app.opener();
    let folder = path.parent().unwrap_or(&path).to_string_lossy();
    // Not every desktop of Linux can point at a file, but it may open the folder.
    let shown = opener.reveal_item_in_dir(&path);
    let shown = shown.or_else(|_| opener.open_path(folder.clone(), None::<&str>));
    shown.map_err(|_| format!("The folder cannot be shown. The recording is in {folder}."))
}

#[tauri::command]
fn set_setting(name: String, value: Value, quell: Quell) -> Result<(), String> {
    quell.set(&name, value)
}

/// For desktops that have no place for the icon with the menu.
#[tauri::command]
fn quit(app: AppHandle) {
    app.exit(0);
}

#[tauri::command]
fn open_link(what: Link, app: AppHandle) -> Result<(), String> {
    links::open(&app, what)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn nothing_is_ever_overwritten() {
        let folder = std::env::temp_dir().join(format!("quell-place-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let name = Path::new("v1.2 (clean).wav");
        for expected in [
            "v1.2 (clean).wav",
            "v1.2 (clean) 2.wav",
            "v1.2 (clean) 3.wav",
        ] {
            let place = free_place(&folder, name);
            assert_eq!(place, folder.join(expected));
            fs::write(place, "").unwrap();
        }
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn whoever_waits_for_an_answer_gets_it_or_learns_that_there_is_none() {
        let answer = tauri::async_runtime::block_on(told(|tell| {
            std::thread::spawn(move || tell(7));
        }));
        assert_eq!(answer, Some(7));
        let none = tauri::async_runtime::block_on(told::<u32>(drop));
        assert_eq!(none, None);
    }
}
