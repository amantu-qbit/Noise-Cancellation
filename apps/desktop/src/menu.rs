//! The bar at the top of a Mac. The other systems show none.

use tauri::menu::Menu;
use tauri::{AppHandle, Wry};

#[cfg(not(target_os = "macos"))]
pub fn make(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    Menu::new(app)
}

/// The usual entries, but Command-Q goes the way of the icon's menu, which asks about recordings
/// that are not saved. The system's own entry would just end the app.
#[cfg(target_os = "macos")]
pub fn make(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    use tauri::menu::{MenuItem, PredefinedMenuItem as Usual, Submenu};
    let quit = MenuItem::with_id(app, crate::tray::QUIT, "Quit Quell", true, Some("Cmd+Q"))?;
    let quell = Submenu::with_items(
        app,
        "Quell",
        true,
        &[
            &Usual::about(app, None, None)?,
            &Usual::separator(app)?,
            &Usual::hide(app, None)?,
            &Usual::hide_others(app, None)?,
            &Usual::show_all(app, None)?,
            &Usual::separator(app)?,
            &quit,
        ],
    )?;
    let edit = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &Usual::copy(app, None)?,
            &Usual::paste(app, None)?,
            &Usual::select_all(app, None)?,
        ],
    )?;
    let window = Submenu::with_items(
        app,
        "Window",
        true,
        &[
            &Usual::minimize(app, None)?,
            &Usual::close_window(app, None)?,
        ],
    )?;
    Menu::with_items(app, &[&quell, &edit, &window])
}
