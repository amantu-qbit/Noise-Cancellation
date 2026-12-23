//! The few places outside of the app that the window can open. It names them;
//! the addresses are here, so that nothing in the window can open others.

use serde::Deserialize;
use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;

const SOURCE: &str = "https://github.com/amantu-qbit/Noise-Cancellation";
/// Where VB-Audio offers the cable that serves as a microphone on Windows.
const CABLE: &str = "https://vb-audio.com/Cable/";

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Link {
    Cable,
    Source,
    Releases,
    Help,
    SoundSettings,
    PrivacySettings,
}

pub fn open(app: &AppHandle, link: Link) -> Result<(), String> {
    let url = match link {
        Link::Cable => CABLE.to_owned(),
        Link::Source => SOURCE.to_owned(),
        Link::Releases => format!("{SOURCE}/releases"),
        Link::Help => format!("{SOURCE}/blob/HEAD/docs/app.md"),
        Link::SoundSettings => return sound_settings(app),
        Link::PrivacySettings => return privacy_settings(app),
    };
    open_url(app, &url)
}

fn open_url(app: &AppHandle, url: &str) -> Result<(), String> {
    let opened = app.opener().open_url(url, None::<&str>);
    opened.map_err(|error| error.to_string())
}

#[cfg(target_os = "windows")]
fn sound_settings(app: &AppHandle) -> Result<(), String> {
    open_url(app, "ms-settings:sound")
}

#[cfg(target_os = "windows")]
fn privacy_settings(app: &AppHandle) -> Result<(), String> {
    open_url(app, "ms-settings:privacy-microphone")
}

#[cfg(target_os = "macos")]
fn sound_settings(app: &AppHandle) -> Result<(), String> {
    open_url(app, "x-apple.systempreferences:com.apple.preference.sound")
}

#[cfg(target_os = "macos")]
fn privacy_settings(app: &AppHandle) -> Result<(), String> {
    const PLACE: &str =
        "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone";
    open_url(app, PLACE)
}

/// Every desktop has its own program for this.
#[cfg(target_os = "linux")]
fn sound_settings(_: &AppHandle) -> Result<(), String> {
    const PROGRAMS: [&[&str]; 5] = [
        &["gnome-control-center", "sound"],
        &["systemsettings", "kcm_pulseaudio"],
        &["cinnamon-settings", "sound"],
        &["pavucontrol"],
        &["pavucontrol-qt"],
    ];
    let started = PROGRAMS.iter().any(|program| {
        let mut command = std::process::Command::new(program[0]);
        match command.args(&program[1..]).spawn() {
            Ok(mut child) => {
                // Take note of its end, or it stays in the list of processes.
                std::thread::spawn(move || child.wait());
                true
            }
            Err(_) => false,
        }
    });
    let missing = "Quell found no program for the sound settings of this system.";
    started.then_some(()).ok_or_else(|| missing.to_owned())
}

/// Nothing on a Linux desktop keeps an ordinary program from a microphone.
#[cfg(target_os = "linux")]
fn privacy_settings(app: &AppHandle) -> Result<(), String> {
    sound_settings(app)
}
