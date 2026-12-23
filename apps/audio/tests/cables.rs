//! The engine on a real Windows or macOS.
#![cfg(not(target_os = "linux"))]

mod common;

#[test]
fn everything_works_with_cables() {
    common::cables::tour();
}

#[test]
fn probe() {
    common::cables::probe();
}
