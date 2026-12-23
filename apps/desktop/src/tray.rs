//! The icon that shows whether noise is being removed, with a small menu.

use crate::shell::Shell;
use crate::window;
use quell_audio::{State, Status};
use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{include_image, App, AppHandle, Manager, Wry};

const ICON: &str = "quell";
const ON: Image<'_> = include_image!("icons/tray-on.png");
const OFF: Image<'_> = include_image!("icons/tray-off.png");

/// The entry that switches the engine, to keep its mark right.
struct Switch(CheckMenuItem<Wry>);

pub fn add(app: &mut App) -> tauri::Result<()> {
    let switch = CheckMenuItem::with_id(app, "switch", "Remove noise", true, false, None::<&str>)?;
    let open = MenuItem::with_id(app, "open", "Open Quell", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let line = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&switch, &open, &line, &quit])?;
    TrayIconBuilder::with_id(ICON)
        .icon_templated(OFF)
        .tooltip("Quell")
        .menu(&menu)
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_menu_event(|app, event| match event.id().as_ref() {
            "switch" => {
                let shell = app.state::<Shell>();
                let on = shell.state().live.on;
                shell.engine(|engine| engine.set_live(!on));
            }
            "open" => window::show(app),
            "quit" => app.exit(0),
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
                    window::show(icon.app_handle());
                }
            }
        })
        .build(app)?;
    app.manage(Switch(switch));
    let state = app.state::<Shell>().state();
    follow(app.handle(), &state);
    Ok(())
}

/// Show what is the case. Does not wait until it is shown: the thread that the
/// icon belongs to may itself be waiting for the engine.
pub fn follow(app: &AppHandle, state: &State) {
    let (on, status) = (state.live.on, state.live.status);
    let in_use = state.microphone.in_use;
    let inside = app.clone();
    // An icon that does not follow is no reason to stop.
    let _ = app.run_on_main_thread(move || {
        let (Some(icon), Some(switch)) = (inside.tray_by_id(ICON), inside.try_state::<Switch>())
        else {
            return;
        };
        let (picture, words) = match status {
            Status::Running => (ON, "Quell: your microphone is clean"),
            Status::Waiting => (ON, "Quell: ready for your next call"),
            Status::Starting => (ON, "Quell: starting"),
            Status::Off if in_use => (OFF, "Quell: off, so others hear the noise too"),
            Status::Off => (OFF, "Quell: off"),
            Status::Error => (OFF, "Quell: something is wrong"),
        };
        let _ = icon.set_icon_templated(Some(picture));
        let _ = icon.set_tooltip(Some(words));
        let _ = switch.0.set_checked(on);
    });
}
