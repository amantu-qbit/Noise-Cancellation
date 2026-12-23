//! The engine on a computer with PulseAudio.
#![cfg(target_os = "linux")]

mod common;

const START: &str = "exec pulseaudio -n --daemonize=no --exit-idle-time=-1 \
    --use-pid-file=no --log-level=error -L module-native-protocol-unix";

#[test]
fn everything_works_with_pulseaudio() {
    common::server::tour("pulseaudio", &["pulseaudio"], START);
}
