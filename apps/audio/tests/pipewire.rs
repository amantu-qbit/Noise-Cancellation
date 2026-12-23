//! The engine on a computer with PipeWire, which speaks the language of PulseAudio.
#![cfg(target_os = "linux")]

mod common;

const START: &str = "exec dbus-run-session -- sh -c \
    'pipewire & sleep 1; wireplumber & pipewire-pulse & wait'";

#[test]
fn everything_works_with_pipewire() {
    let programs = [
        "pipewire",
        "wireplumber",
        "pipewire-pulse",
        "dbus-run-session",
    ];
    common::server::tour("pipewire", &programs, START);
}
