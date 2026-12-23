//! A number that threads share without waiting for each other.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// An `f64` in an atomic. Whoever reads it sees one that was written, never a mixture of two.
#[derive(Default)]
pub struct Number(AtomicU64);

impl Number {
    pub fn new(value: f64) -> Self {
        Self(AtomicU64::new(value.to_bits()))
    }

    pub fn get(&self) -> f64 {
        f64::from_bits(self.0.load(Relaxed))
    }

    pub fn set(&self, value: f64) {
        self.0.store(value.to_bits(), Relaxed);
    }

    /// Get the number and leave a 0.
    pub fn take(&self) -> f64 {
        f64::from_bits(self.0.swap(0, Relaxed))
    }
}
