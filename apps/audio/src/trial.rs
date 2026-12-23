//! A short recording to hear the difference.
//!
//! It is taken from the same thread that serves the other apps, before and after, so that what is
//! heard is what others would hear. For the same reason its loudness is left alone: the engine
//! does not change the level of a voice, and to raise one side would raise what it has left of the
//! noise.

use crate::files::Peaks;
use crate::player::{Frame, Tape};
use crate::ring::Reader;
use std::sync::Arc;

/// A recording that is being made.
pub struct Recording {
    /// Number of the opening of the microphone that it is made from.
    pub input: u64,
    ring: Reader,
    rate: u32,
    /// Samples to be left out at the beginning, before and after.
    skip: [usize; 2],
    sides: [Vec<f32>; 2],
    peaks: [Peaks; 2],
    /// Samples of the whole recording.
    length: usize,
}

impl Recording {
    /// Leave out what comes in the next `wait` seconds, and then record `seconds` from `ring`, where
    /// the sound after is `latency` samples behind that before.
    pub fn new(
        input: u64,
        ring: Reader,
        rate: u32,
        latency: usize,
        seconds: f32,
        wait: f64,
    ) -> Self {
        let skip = (wait * rate as f64) as usize;
        Self {
            input,
            ring,
            rate,
            skip: [skip, skip + latency],
            sides: Default::default(),
            peaks: Default::default(),
            length: (seconds as f64 * rate as f64).round() as usize,
        }
    }

    /// Take in what has arrived, and tell how much of the recording is there, from 0 to 1.
    pub fn collect(&mut self) -> f32 {
        let mut frames = [0.0; 960];
        loop {
            let count = self.ring.read(&mut frames);
            if count == 0 {
                return self.sides[1].len() as f32 / self.length as f32;
            }
            for (side, samples) in self.sides.iter_mut().enumerate() {
                let skip = self.skip[side].min(count);
                self.skip[side] -= skip;
                let room = self.length - samples.len();
                let begin = samples.len();
                let new = frames[..2 * count]
                    .iter()
                    .skip(side)
                    .step_by(2)
                    .skip(skip)
                    .take(room);
                samples.extend(new);
                self.peaks[side].push(&samples[begin..], 1);
            }
        }
    }

    /// The peaks of both sides so far.
    pub fn peaks(&self) -> [Vec<f32>; 2] {
        [0, 1].map(|side| self.peaks[side].draw(self.length as u64))
    }

    /// The recording, for the player.
    pub fn finish(self) -> Take {
        Take {
            sides: Arc::new(self.sides),
            rate: self.rate,
            at: 0,
        }
    }
}

/// A finished recording.
#[derive(Clone)]
pub struct Take {
    sides: Arc<[Vec<f32>; 2]>,
    rate: u32,
    at: usize,
}

impl Take {
    /// The recording from `position` on, from 0 to 1.
    pub fn from(&self, position: f64) -> Self {
        let at = (position.clamp(0.0, 1.0) * self.sides[0].len() as f64) as usize;
        Self { at, ..self.clone() }
    }
}

impl Tape for Take {
    fn rate(&self) -> u32 {
        self.rate
    }

    fn length(&self) -> u64 {
        self.sides[0].len() as u64
    }

    fn position(&self) -> u64 {
        self.at as u64
    }

    fn read(&mut self, frames: &mut Vec<Frame>) {
        let end = (self.at + 2048).min(self.sides[0].len());
        let [before, after] = &*self.sides;
        let both = before[self.at..end].iter().zip(&after[self.at..end]);
        frames.extend(both.map(|(before, after)| [*before, *before, *after, *after]));
        self.at = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ring::ring;
    use crate::state::PEAKS;

    #[test]
    fn both_sides_begin_with_the_same_sample() {
        for (wait, begin) in [(0.0, 0), (0.3, 14_400)] {
            let (mut writer, reader) = ring(48_000, 2);
            let mut recording = Recording::new(1, reader, 48_000, 960, 0.5, wait);
            // The number of the sample is its value, and the side after is 960 samples behind.
            let sound = |i: usize| i as f32 / 100_000.0;
            let mut written = 0;
            let mut part = 0.0;
            while part < 1.0 {
                assert!(written < 48_000, "the recording never ends");
                writer.write_with(480, |i, side| {
                    if side == 0 {
                        sound(written + i)
                    } else {
                        sound((written + i).max(960) - 960)
                    }
                });
                written += 480;
                let now = recording.collect();
                assert!(now >= part);
                part = now;
                let [before, after] = recording.peaks();
                assert!(before.len() >= after.len());
                assert_eq!(after.len(), (PEAKS as f32 * part) as usize);
            }
            assert_eq!(written, begin + 24_000 + 960);
            let mut tape = recording.finish();
            let mut frames = Vec::new();
            while tape.position() < tape.length() {
                tape.read(&mut frames);
            }
            assert_eq!(frames.len(), 24_000);
            for (i, frame) in frames.iter().enumerate() {
                assert_eq!(*frame, [sound(begin + i); 4]);
            }
            assert_eq!(tape.from(0.25).position(), 6000);
        }
    }
}
