//! Where samples wait on their way from the feed to the microphone.

use crate::clock::PERIOD;
use std::sync::atomic::{AtomicU64, Ordering};

/// Frames that the ring holds, 0.68 seconds. The feed writes up to two of the largest blocks
/// (4096 frames) ahead of the clock and the microphone reads as far behind it. The other half is
/// for readers that are woken late.
pub const LENGTH: usize = 32_768;

/// So many frames at a time are looked at whether they have been there before.
const PIECE: usize = 16;

/// Marks the round of samples that nobody has played this time.
const OLD: u32 = 1 << 31;

/// A ring of samples, addressed by sample time.
///
/// Each slot holds a sample together with the round that it was written in. A reader therefore
/// recognizes a slot that was not written this time round, or already belongs to the next one, and
/// takes silence instead of old sound. Since both travel in one atomic, any number of threads can
/// read and write without waiting for each other.
#[derive(Debug)]
pub struct Ring {
    slots: Box<[AtomicU64]>,
}

impl Ring {
    pub fn new() -> Self {
        Self {
            slots: (0..LENGTH).map(|_| AtomicU64::new(0)).collect(),
        }
    }

    /// Puts `samples` at the sample time `start` and the ones that follow it.
    ///
    /// Core Audio takes them from a buffer of one period. Where Quell was late, or hangs, that still
    /// holds what was there one round before, or two if there was a gap. No voice says the same
    /// twice to the last bit, so what comes once more is marked, and is silence for all who read it.
    pub fn write(&self, start: i64, samples: &[f32]) {
        for (index, samples) in samples.chunks(PIECE).enumerate() {
            let start = start.wrapping_add((index * PIECE) as i64);
            let is_old = [1, 2].iter().any(|periods| {
                self.holds(start.wrapping_sub(periods * i64::from(PERIOD)), samples)
            });
            let mark = if is_old { OLD } else { 0 };
            for (index, sample) in samples.iter().enumerate() {
                let (slot, round) = place(start, index);
                let value = u64::from(round | mark) << 32 | u64::from(sample.to_bits());
                self.slots[slot].store(value, Ordering::Relaxed);
            }
        }
    }

    /// Whether just these samples were put at the sample time `start`, whether they were old by
    /// then or not.
    fn holds(&self, start: i64, samples: &[f32]) -> bool {
        samples.iter().enumerate().all(|(index, sample)| {
            let (slot, round) = place(start, index);
            let value = self.slots[slot].load(Ordering::Relaxed);
            (value >> 32) as u32 & !OLD == round && value as u32 == sample.to_bits()
        })
    }

    /// Takes what lies at the sample time `start` and the ones that follow it.
    pub fn read(&self, start: i64, samples: &mut [f32]) {
        for (index, sample) in samples.iter_mut().enumerate() {
            let (slot, round) = place(start, index);
            let value = self.slots[slot].load(Ordering::Relaxed);
            let written = (value >> 32) as u32 == round;
            *sample = if written {
                f32::from_bits(value as u32)
            } else {
                0.0
            };
        }
    }
}

/// The slot of a sample time and the round that it falls into. Round 0, which an empty slot seems
/// to be from, lies before the start of the clock.
fn place(start: i64, index: usize) -> (usize, u32) {
    let time = start.wrapping_add(index as i64);
    let length = LENGTH as i64;
    (
        time.rem_euclid(length) as usize,
        time.div_euclid(length).wrapping_add(1) as u32 & !OLD,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(ring: &Ring, start: i64, count: usize) -> Vec<f32> {
        // Filled with something else than silence, to see that the ring overwrites all of it.
        let mut samples = vec![f32::NAN; count];
        ring.read(start, &mut samples);
        samples
    }

    #[test]
    fn what_was_written_is_read_any_number_of_times() {
        let ring = Ring::new();
        let samples = [0.5, -1.0, 1e-9, 3.0];
        ring.write(1_000, &samples);
        assert_eq!(read(&ring, 1_000, 4), samples);
        assert_eq!(read(&ring, 1_000, 4), samples);
        assert_eq!(read(&ring, 999, 6), [0.0, 0.5, -1.0, 1e-9, 3.0, 0.0]);
    }

    #[test]
    fn nothing_is_there_until_it_is_written() {
        let ring = Ring::new();
        let length = LENGTH as i64;
        for start in [-length - 2, -2, 0, length - 2, 5 * length] {
            assert_eq!(read(&ring, start, 4), [0.0; 4]);
        }
    }

    #[test]
    fn old_sound_is_neither_repeated_nor_mistaken_for_new() {
        let ring = Ring::new();
        let length = LENGTH as i64;
        ring.write(length - 2, &[1.0; 4]);
        // One round later nothing has been written yet.
        assert_eq!(read(&ring, 2 * length - 2, 4), [0.0; 4]);
        // Once the next round is written, the last one is gone.
        ring.write(2 * length - 2, &[2.0; 4]);
        assert_eq!(read(&ring, length - 2, 4), [0.0; 4]);
        assert_eq!(read(&ring, 2 * length - 2, 4), [2.0; 4]);
    }

    #[test]
    fn what_comes_again_after_a_period_is_silence() {
        let ring = Ring::new();
        let period = i64::from(PERIOD);
        let samples: Vec<f32> = (1..=100).map(|n| n as f32).collect();
        ring.write(5, &samples);
        for round in 1..10 {
            ring.write(5 + round * period, &samples);
            assert_eq!(read(&ring, 5 + round * period, 100), [0.0; 100]);
        }
        // A gap does not make it new, and only what is really the same is old.
        let mut others = samples.clone();
        others[50..].fill(0.5);
        ring.write(5 + 11 * period, &others);
        let read = read(&ring, 5 + 11 * period, 100);
        assert_eq!(read[..48], [0.0; 48]);
        assert_eq!(read[48..], others[48..]);
    }

    #[test]
    fn a_block_longer_than_the_ring_leaves_its_end() {
        let ring = Ring::new();
        let samples: Vec<f32> = (0..LENGTH + 10).map(|n| n as f32 + 1.0).collect();
        ring.write(0, &samples);
        let read = read(&ring, 0, LENGTH + 10);
        assert_eq!(read[..10], [0.0; 10]);
        assert_eq!(read[10..], samples[10..]);
    }

    #[test]
    fn absurd_times_do_no_harm() {
        let ring = Ring::new();
        for start in [i64::MIN, i64::MAX - 1, -1] {
            ring.write(start, &[1.0; 4]);
            read(&ring, start, 4);
        }
        assert_eq!(read(&ring, 1_000, 4), [0.0; 4]);
    }
}
