//! The engine on a computer with PulseAudio.
#![cfg(target_os = "linux")]

mod common;

/// With the modules that remember what a person does, and with the one that makes an output if
/// there is none, as on every desktop.
const START: &str = "exec pulseaudio -n --daemonize=no --exit-idle-time=-1 \
    --use-pid-file=no --log-level=error -L module-device-restore -L module-stream-restore \
    -L module-default-device-restore -L module-always-sink -L module-native-protocol-unix";

#[test]
fn everything_works_with_pulseaudio() {
    common::server::tour("pulseaudio", &["pulseaudio"], START);
}
