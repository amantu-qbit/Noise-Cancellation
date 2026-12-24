//! The one window of the app: a page that is drawn by the web view of the system.

use crate::shell::Shell;
use crate::store::Theme;
use tauri::window::Color;
use tauri::{AppHandle, Manager, Url, WebviewWindow, WebviewWindowBuilder};

/// Its name, also in `tauri.conf.json` and in `capabilities/window.json`.
pub const LABEL: &str = "main";

/// The colours of the page. The window has them before anything is drawn in it, so that it never
/// flashes white in the dark. They are those of `--paper` in `ui/style.css`.
const LIGHT: Color = Color(0xff, 0xff, 0xff, 0xff);
const DARK: Color = Color(0x1a, 0x1c, 0x1e, 0xff);

/// Make the window, which stays hidden until its page is there.
pub fn make(app: &AppHandle, theme: Theme) -> tauri::Result<()> {
    let windows = &app.config().app.windows;
    let config = windows.iter().find(|window| window.label == LABEL);
    let config = config.ok_or(tauri::Error::WindowNotFound)?;
    WebviewWindowBuilder::from_config(app, config)?
        // This is an app and no browser: nothing reloads the page, prints it, or leaves it.
        .browser_accelerator_keys(false)
        .on_navigation(is_ours)
        .enable_clipboard_access()
        .build()?;
    dress(app, theme);
    Ok(())
}

/// The page itself has an address of its own on every system.
fn is_ours(url: &Url) -> bool {
    url.scheme() == "tauri" || url.host_str() == Some("tauri.localhost")
}

/// Have the frame of the window follow the choice of the person, or else the system.
pub fn dress(app: &AppHandle, theme: Theme) {
    let Some(window) = get(app) else { return };
    let _ = window.set_theme(match theme {
        Theme::System => None,
        Theme::Light => Some(tauri::Theme::Light),
        Theme::Dark => Some(tauri::Theme::Dark),
    });
    paint(app, theme);
}

/// Give the window the colour of its page. The system may have changed its mind about it.
pub fn paint(app: &AppHandle, theme: Theme) {
    let Some(window) = get(app) else { return };
    let is_dark = match theme {
        Theme::System => window
            .theme()
            .is_ok_and(|theme| theme == tauri::Theme::Dark),
        chosen => chosen == Theme::Dark,
    };
    let _ = window.set_background_color(Some(if is_dark { DARK } else { LIGHT }));
}

pub fn get(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window(LABEL)
}

pub fn show(app: &AppHandle) {
    let Some(window) = get(app) else { return };
    #[cfg(target_os = "macos")]
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Regular);
    // Whatever fails here, the person will click again.
    let _ = window.show();
    let _ = window.unminimize();
    let _ = window.set_focus();
    app.state::<Shell>()
        .engine(|engine| engine.set_watched(true));
}

/// The same as soon as the main thread has nothing else to do. Another start of the app, and a
/// click on the icon, arrive in the middle of a message of Windows, during which a window cannot do
/// everything.
pub fn show_soon(app: &AppHandle) {
    let app = app.clone();
    // On the main thread itself it would be done at once.
    std::thread::spawn(move || {
        let inside = app.clone();
        let _ = app.run_on_main_thread(move || show(&inside));
    });
}

pub fn hide(app: &AppHandle) {
    let Some(window) = get(app) else { return };
    let _ = window.hide();
    // What nobody could turn off any more falls silent.
    app.state::<Shell>().engine(|engine| {
        engine.trial_stop();
        engine.file_stop();
        engine.set_listening(false);
        engine.set_watched(false);
    });
    // Without a window there is nothing to look for in the Dock.
    #[cfg(target_os = "macos")]
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Accessory);
}

/// With the driver of NVIDIA the window stays blank on many systems unless the web view passes its
/// picture on in the older way. Without a graphics card that way takes a third of the work.
#[cfg(target_os = "linux")]
pub fn choose_renderer() {
    const OLDER_WAY: &str = "WEBKIT_DISABLE_DMABUF_RENDERER";
    let nvidia = std::path::Path::new("/proc/driver/nvidia/version").exists();
    let cards = std::fs::read_dir("/dev/dri")
        .into_iter()
        .flatten()
        .flatten();
    let card = |file: std::fs::DirEntry| file.file_name().to_string_lossy().starts_with("render");
    if (nvidia || !cards.into_iter().any(card)) && std::env::var_os(OLDER_WAY).is_none() {
        std::env::set_var(OLDER_WAY, "1");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_has_the_colours_of_its_page() {
        let style = include_str!("../ui/style.css");
        for Color(red, green, blue, _) in [LIGHT, DARK] {
            let color = format!("--paper: #{red:02x}{green:02x}{blue:02x}");
            assert!(style.contains(&color), "{color}");
        }
    }

    #[test]
    fn nothing_leads_out_of_the_window() {
        let ours = |url: &str| is_ours(&url.parse().unwrap());
        assert!(ours("tauri://localhost/index.html"));
        assert!(ours("http://tauri.localhost/"));
        assert!(!ours("https://github.com/"));
        assert!(!ours("file:///home/index.html"));
        assert!(!ours("https://tauri.localhost.example.com/"));
    }
}
