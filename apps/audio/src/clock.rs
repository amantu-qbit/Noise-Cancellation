//! The time by which all threads of the sound agree.

use std::sync::OnceLock;
use std::time::Instant;

/// Seconds since the first call. The clock never goes back, and reading it costs a few dozen
/// nanoseconds, so a sound callback may do it.
pub fn now() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}
