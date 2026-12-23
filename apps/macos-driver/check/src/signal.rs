//! A sound that tells at every sample which one it is, and what became of it on its way.

use std::fmt;
use std::time::Instant;

/// Samples have numbers of so many bits, as many as fit into the precision of 32-bit floats. They
/// repeat after almost six minutes.
const BITS: u32 = 24;
const NUMBERS: i64 = 1 << BITS;

/// Scatters the numbers, so that the sound is noise. As it is odd, no two of them meet.
const FACTOR: i64 = 0x37_79B1;
const INVERSE: i64 = inverse(FACTOR);

/// What undoes the multiplication by an odd `factor`, by Newton's method: each step doubles the
/// number of right bits, which are three at the start.
const fn inverse(factor: i64) -> i64 {
    let (mut inverse, mut bits) = (factor, 3);
    while bits < BITS {
        inverse = (inverse * (2 - factor * inverse).rem_euclid(NUMBERS)).rem_euclid(NUMBERS);
        bits *= 2;
    }
    inverse
}

/// The sample with this number.
pub fn sample(number: i64) -> f32 {
    let value = (number.rem_euclid(NUMBERS) * FACTOR).rem_euclid(NUMBERS);
    if value == NUMBERS / 2 {
        // This would be silence, which is to mean that there is no sample.
        return f32::EPSILON / 4.0;
    }
    (value as f64 / (NUMBERS / 2) as f64 - 1.0) as f32
}

/// The number of a sample, from 0 to [`NUMBERS`], or `None` for silence.
pub fn number(sample: f32) -> Option<i64> {
    if sample == 0.0 {
        return None;
    }
    let value = ((f64::from(sample) + 1.0) * (NUMBERS / 2) as f64).round() as i64;
    Some((value * INVERSE).rem_euclid(NUMBERS))
}

/// What an app has recorded.
#[derive(Debug, Default)]
pub struct Take {
    pub blocks: Vec<Block>,
    pub samples: Vec<f32>,
}

/// What came in one cycle.
#[derive(Clone, Copy, Debug)]
pub struct Block {
    /// The sample time of the first sample.
    pub start: i64,
    pub length: i64,
    pub arrived: Instant,
}

impl Block {
    pub fn end(&self) -> i64 {
        self.start + self.length
    }
}

impl Take {
    /// With room for everything, so that nothing is allocated while sound is running.
    pub fn with_room_for(samples: usize) -> Self {
        Self {
            blocks: Vec::with_capacity(samples),
            samples: Vec::with_capacity(samples),
        }
    }

    /// Adds a block that has just arrived, if there is still room.
    pub fn add(&mut self, start: i64, samples: &[f32]) {
        if self.samples.len() + samples.len() <= self.samples.capacity() {
            let (length, arrived) = (samples.len() as i64, Instant::now());
            self.blocks.push(Block {
                start,
                length,
                arrived,
            });
            self.samples.extend_from_slice(samples);
        }
    }

    /// How often a block does not follow the one before, because the app was not called in time.
    pub fn skips(&self) -> usize {
        self.blocks
            .windows(2)
            .filter(|pair| pair[0].end() != pair[1].start)
            .count()
    }

    /// When the sample at a sample time has arrived.
    pub fn arrival(&self, time: i64) -> Option<Instant> {
        let block = self
            .blocks
            .iter()
            .find(|block| (block.start..block.end()).contains(&time));
        block.map(|block| block.arrived)
    }

    /// How loud it is where it is not silent, as the root of the mean square.
    pub fn level(&self) -> f64 {
        let sound = self.samples.iter().filter(|&&sample| sample != 0.0);
        let (count, sum) = sound.fold((0_u32, 0.0), |(count, sum), &sample| {
            (count + 1, sum + f64::from(sample).powi(2))
        });
        (sum / f64::from(count.max(1))).sqrt()
    }

    /// The stretches of sound, between silence.
    pub fn runs(&self) -> Vec<Run> {
        let mut runs: Vec<Run> = Vec::new();
        let times = self
            .blocks
            .iter()
            .flat_map(|block| block.start..block.end());
        for (time, &sample) in times.zip(&self.samples) {
            let Some(number) = number(sample) else {
                continue;
            };
            match runs.last_mut() {
                Some(run) if run.goes_on(time, number) => run.length += 1,
                _ => runs.push(Run {
                    start: time,
                    length: 1,
                    number,
                }),
            }
        }
        runs
    }
}

/// Samples whose numbers follow each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    /// The sample time of the first one.
    pub start: i64,
    pub length: i64,
    /// The number of the first one.
    pub number: i64,
}

impl Run {
    pub fn end(&self) -> i64 {
        self.start + self.length
    }

    /// How late the samples are, if their numbers are the sample times at which they were played.
    pub fn delay(&self) -> i64 {
        (self.start - self.number).rem_euclid(NUMBERS)
    }

    /// The sample time of the sample with this number, if it is one of these.
    pub fn time_of(&self, number: i64) -> Option<i64> {
        let time = self.start + number - self.number;
        (self.start..self.end()).contains(&time).then_some(time)
    }

    fn goes_on(&self, time: i64, number: i64) -> bool {
        self.end() == time && (self.number + self.length).rem_euclid(NUMBERS) == number
    }
}

impl fmt::Display for Run {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "{} samples at {}, the first is number {}",
            self.length, self.start, self.number
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sample_tells_its_number() {
        for start in [
            0,
            NUMBERS / 2 - 500,
            NUMBERS - 1_000,
            5 * NUMBERS - 500,
            1 << 45,
        ] {
            for time in start..start + 1_000 {
                let sample = sample(time);
                assert!((-1.0..1.0).contains(&sample) && sample != 0.0);
                assert_eq!(number(sample), Some(time.rem_euclid(NUMBERS)), "at {time}");
            }
        }
        assert_eq!(number(0.0), None);
        // The one number whose sample would otherwise be silent.
        let quiet = (NUMBERS / 2 * INVERSE).rem_euclid(NUMBERS);
        assert_eq!(number(sample(quiet)), Some(quiet));
    }

    #[test]
    fn a_take_shows_what_is_missing_and_what_is_late() {
        let mut take = Take::with_room_for(400);
        let block = |numbers: std::ops::Range<i64>| numbers.map(sample).collect::<Vec<_>>();
        take.add(1_000, &[0.0; 100]);
        take.add(1_100, &block(844..944));
        // A block was skipped, and the next one is one sample later than it should be.
        take.add(1_300, &block(1_043..1_143));
        take.add(1_400, &[0.0; 100]);
        take.add(1_500, &block(0..100));
        assert_eq!(take.samples.len(), 400);
        assert_eq!(take.skips(), 1);
        assert_eq!(take.arrival(1_350), Some(take.blocks[2].arrived));
        assert_eq!(take.arrival(1_250), None);
        assert!((take.level() - 0.577).abs() < 0.05, "{}", take.level());
        let runs = take.runs();
        let runs: Vec<_> = runs
            .iter()
            .map(|run| (run.start, run.length, run.delay()))
            .collect();
        assert_eq!(runs, [(1_100, 100, 256), (1_300, 100, 257)]);
    }

    #[test]
    fn numbers_that_start_again_do_not_end_a_run() {
        let mut take = Take::with_room_for(200);
        let played = 7 * NUMBERS - 100..7 * NUMBERS + 100;
        take.add(7 * NUMBERS - 80, &played.map(sample).collect::<Vec<_>>());
        let run = Run {
            start: 7 * NUMBERS - 80,
            length: 200,
            number: NUMBERS - 100,
        };
        assert_eq!(take.runs(), [run]);
        assert_eq!(run.delay(), 20);
        assert_eq!(run.time_of(NUMBERS - 99), Some(run.start + 1));
        assert_eq!(run.time_of(NUMBERS + 100), None);
    }
}
