//! The icon that shows whether noise is being removed, with a small menu.

use crate::shell::Shell;
use crate::window;
use quell_audio::{State, Status};
use std::sync::{Mutex, PoisonError};
use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Manager, Wry};

const ICON: &str = "quell";
/// The entry that ends the app, here and in the bar of a Mac: this module hears of both.
pub const QUIT: &str = "quit";

/// A drawing in all the sizes that a system wants, the smallest first.
type Drawing = &'static [Image<'static>];

/// `icons/make.mjs` makes these.
macro_rules! drawing {
    ($($path:literal),+ $(,)?) => { &[$(tauri::include_image!($path)),+] };
}

/// macOS looks only at the opacity, and colours it to suit the menu bar.
#[cfg(target_os = "macos")]
mod drawings {
    use super::Drawing;

    pub const ON: Drawing = drawing!["icons/tray/mac-on.png"];
    pub const OFF: Drawing = drawing!["icons/tray/mac-off.png"];
    pub const ERROR: Drawing = drawing!["icons/tray/mac-error.png"];
}

/// Windows is bad at scaling, so there is one picture for each size at which it draws.
#[cfg(target_os = "windows")]
mod drawings {
    use super::Drawing;

    pub const ON: Drawing = drawing![
        "icons/tray/on-16.png",
        "icons/tray/on-20.png",
        "icons/tray/on-24.png",
        "icons/tray/on-32.png",
        "icons/tray/on-48.png",
    ];
    pub const OFF: Drawing = drawing![
        "icons/tray/off-16.png",
        "icons/tray/off-20.png",
        "icons/tray/off-24.png",
        "icons/tray/off-32.png",
        "icons/tray/off-48.png",
    ];
    pub const ERROR: Drawing = drawing![
        "icons/tray/error-16.png",
        "icons/tray/error-20.png",
        "icons/tray/error-24.png",
        "icons/tray/error-32.png",
        "icons/tray/error-48.png",
    ];
}

/// The panels of Linux scale one picture, most of them to 16, 22 or 24 pixels.
#[cfg(target_os = "linux")]
mod drawings {
    use super::Drawing;

    pub const ON: Drawing = drawing!["icons/tray/on-48.png"];
    pub const OFF: Drawing = drawing!["icons/tray/off-48.png"];
    pub const ERROR: Drawing = drawing!["icons/tray/error-48.png"];
}

/// What has to be kept right.
struct Shown {
    /// The entry that switches the engine.
    switch: CheckMenuItem<Wry>,
    /// What the icon says. The engine tells more often than that changes.
    words: Mutex<&'static str>,
}

pub fn add(app: &mut App) -> tauri::Result<()> {
    let switch = CheckMenuItem::with_id(app, "switch", "Remove noise", true, false, None::<&str>)?;
    let open = MenuItem::with_id(app, "open", "Open Quell", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, QUIT, "Quit", true, None::<&str>)?;
    let line = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&switch, &open, &line, &quit])?;
    TrayIconBuilder::with_id(ICON)
        .icon_templated(fitting(app.handle(), drawings::OFF))
        .tooltip("Quell")
        .menu(&menu)
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_menu_event(|app, event| match event.id().as_ref() {
            "switch" => {
                let shell = app.state::<Shell>();
                let on = shell.state().live.on;
                shell.engine(|engine| engine.set_live(!on));
            }
            "open" => window::show_soon(app),
            QUIT => app.state::<Shell>().quit(),
            _ => {}
        })
        .on_tray_icon_event(|icon, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                if !cfg!(target_os = "macos") {
                    window::show_soon(icon.app_handle());
                }
            }
        })
        .build(app)?;
    app.manage(Shown {
        switch,
        words: Mutex::new(""),
    });
    let state = app.state::<Shell>().state();
    follow(app.handle(), &state);
    Ok(())
}

/// The picture for the size at which Windows draws: 16 pixels, and more on a finer screen. On the
/// other systems there is only one.
fn fitting(app: &AppHandle, drawing: Drawing) -> Image<'static> {
    let monitor = app.primary_monitor().ok().flatten();
    let size = 16.0 * monitor.map_or(1.0, |monitor| monitor.scale_factor());
    let fits = drawing
        .iter()
        .find(|picture| f64::from(picture.width()) >= size);
    fits.unwrap_or(&drawing[drawing.len() - 1]).clone()
}

/// Show what is the case. Does not wait until it is shown: the thread that the
/// icon belongs to may itself be waiting for the engine.
pub fn follow(app: &AppHandle, state: &State) {
    let (on, status) = (state.live.on, state.live.status);
    let in_use = state.microphone.in_use;
    let inside = app.clone();
    // An icon that does not follow is no reason to stop.
    let _ = app.run_on_main_thread(move || {
        let (Some(icon), Some(shown)) = (inside.tray_by_id(ICON), inside.try_state::<Shown>())
        else {
            return;
        };
        let _ = shown.switch.set_checked(on);
        let (drawing, words) = match status {
            Status::Running => (drawings::ON, "Quell: your microphone is clean"),
            Status::Waiting => (drawings::ON, "Quell: ready for your next call"),
            Status::Starting => (drawings::ON, "Quell: starting"),
            Status::Off if in_use => (drawings::OFF, "Quell: off, so others hear the noise too"),
            Status::Off => (drawings::OFF, "Quell: off"),
            Status::Error => (drawings::ERROR, "Quell: something is wrong"),
        };
        let mut before = shown.words.lock().unwrap_or_else(PoisonError::into_inner);
        if *before == words {
            return;
        }
        *before = words;
        let _ = icon.set_icon_templated(Some(fitting(&inside, drawing)));
        let _ = icon.set_tooltip(Some(words));
    });
}
