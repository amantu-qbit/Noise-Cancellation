//! The Quell desktop app: a window, an icon among those of the system, and the engine room
//! (`quell-audio`) that they belong to.
//!
//! The shell decides nothing about sound. It passes on what the window asks for and what the
//! engine tells, keeps the choices of the person from one start to the next, and does what only an
//! app can do: dialogs, links, the icon, starting along with the computer.

// No console next to the window on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod calls;
mod links;
mod menu;
mod shell;
mod store;
mod tray;
mod window;

use shell::Shell;
use std::time::Duration;
use tauri::webview::PageLoadEvent;
use tauri::{DragDropEvent, Manager, RunEvent, WindowEvent};
use tauri_plugin_autostart::MacosLauncher;

/// Given when the app starts along with the computer: only the icon appears.
const HIDDEN: &str = "--hidden";
/// Start, wait until the window has drawn itself, see whether the app answers whatever is done with
/// it, and end with status 0. The release tests run every installer's app like this.
const CHECK: &str = "--check";

/// End the app that is running, if there is one, and give the person's own microphone back. The
/// installer and the uninstaller on Windows run this, since they would end the app by force.
const QUIT: &str = "--quit";

fn given(argument: &str) -> bool {
    std::env::args().skip(1).any(|given| given == argument)
}

/// Whoever asks the program to end, like a session that is closed, gets what the menu does: no
/// microphone stays behind without anybody who speaks into it.
#[cfg(unix)]
fn end_on_request(app: &tauri::AppHandle) -> Result<(), ctrlc::Error> {
    let app = app.clone();
    ctrlc::set_handler(move || app.exit(0))
}

fn main() {
    #[cfg(target_os = "linux")]
    window::choose_renderer();

    if given(CHECK) {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(60));
            eprintln!("The window did not appear, or did not answer, within a minute.");
            std::process::exit(1);
        });
    }

    if given(QUIT) {
        // The uninstaller waits for the end.
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(20));
            std::process::exit(1);
        });
    }

    let app = tauri::Builder::default()
        // Has to come first. Whoever starts Quell again wants to see it.
        .plugin(tauri_plugin_single_instance::init(|app, arguments, _| {
            if arguments.iter().any(|argument| argument == QUIT) {
                // On Windows the other one waits until this function returns.
                app.state::<Shell>().close();
                app.exit(0);
            } else {
                window::show_soon(app);
            }
        }))
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec![HIDDEN]),
        ))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            if given(QUIT) {
                // Nobody else was there who could have ended.
                Shell::tidy(app.handle())?;
                std::process::exit(0);
            }
            #[cfg(unix)]
            end_on_request(app.handle())?;
            Shell::start(app.handle())?;
            let theme = app.state::<Shell>().settings().theme;
            window::make(app.handle(), theme)?;
            tray::add(app)?;
            if given(HIDDEN) {
                window::hide(app.handle());
            }
            Ok(())
        })
        .menu(menu::make)
        .on_page_load(|view, load| {
            if load.event() == PageLoadEvent::Finished && !given(HIDDEN) {
                window::show(view.app_handle());
            }
        })
        .on_window_event(|window, event| {
            let app = window.app_handle();
            let shell = app.state::<Shell>();
            match event {
                WindowEvent::CloseRequested { api, .. } if shell.settings().keep_in_tray => {
                    api.prevent_close();
                    window::hide(app);
                }
                WindowEvent::ThemeChanged(_) => window::paint(app, shell.settings().theme),
                WindowEvent::DragDrop(DragDropEvent::Drop { paths, .. }) => {
                    shell.engine(|engine| engine.files_add(paths.clone()));
                }
                _ => {}
            }
        })
        .invoke_handler(calls::all())
        .build(tauri::generate_context!())
        .expect("the app cannot start");

    app.run(|app, event| match event {
        // Leave nothing behind in the sound system.
        RunEvent::Exit => app.state::<Shell>().close(),
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => window::show(app),
        _ => {}
    });
}
