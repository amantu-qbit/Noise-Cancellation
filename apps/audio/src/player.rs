//! Plays a recording in two versions side by side, of which one is heard at a time.

use crate::priority;
use crate::resample::{Resampler, LIVE};
use crate::ring::{ring, Reader, Writer};
use crate::slot::Moving;
use crate::sound::{Lost, Own, Sound, Stream, Supply};
use crate::state::{Problem, Side};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// The left and the right side of the version before and of that after.
pub type Frame = [f32; 4];

/// A recording in two versions.
pub trait Tape: Send {
    /// Frames per second.
    fn rate(&self) -> u32;
    /// Length in frames.
    fn length(&self) -> u64;
    /// The frame that is read next.
    fn position(&self) -> u64;
    /// Append what comes next to `frames`; nothing means that this is the end.
    fn read(&mut self, frames: &mut Vec<Frame>);
}

/// Seconds of sound that are kept ready.
const READY: f64 = 0.5;
/// Seconds that have to be ready before anything is heard.
const START: f64 = 0.05;
/// Seconds in which one version turns into the other, and sound sets in and breaks off.
const FADE: f64 = 0.01;
/// The longest that an output needs to play what it has been given.
const REST: Duration = Duration::from_millis(120);

/// A recording that is being played. Dropping it takes a moment, so that it ends without a click.
pub struct Player {
    stream: Option<Stream>,
    shared: Arc<Shared>,
    feeder: Option<JoinHandle<()>>,
    /// Where it began, and its length, in seconds.
    begin: f64,
    length: f64,
}

#[derive(Default)]
struct Shared {
    after: AtomicBool,
    /// Stop to play.
    leave: AtomicBool,
    /// Everything has been put into the ring.
    fed: AtomicBool,
    /// Everything has been played.
    ended: AtomicBool,
    blocks: AtomicU32,
    /// Frames that have been played.
    frames: AtomicU64,
    /// The rate at which they were.
    rate: AtomicU32,
}

impl Player {
    /// Play `tape` from where it is.
    pub fn open(
        sound: &dyn Sound,
        output: &str,
        tape: Box<dyn Tape>,
        side: Side,
        lost: Lost,
    ) -> Result<Self, Problem> {
        let shared = Arc::new(Shared::default());
        shared.after.store(side == Side::After, Relaxed);
        let mut feeder = None;
        let rate = tape.rate() as f64;
        let (begin, length) = (tape.position() as f64 / rate, tape.length() as f64 / rate);
        let start = |rate: u32| -> Box<dyn Supply> {
            shared.rate.store(rate, Relaxed);
            let (writer, reader) = ring((READY * rate as f64) as usize, 4);
            let deck = Deck::new(reader, rate, side, shared.clone());
            let shared = shared.clone();
            let thread = thread::Builder::new().name("quell player".into());
            feeder = thread.spawn(move || feed(tape, writer, rate, &shared)).ok();
            Box::new(deck)
        };
        let stream = Some(sound.play_own(Own::Recording, output, Box::new(start), lost)?);
        Ok(Self {
            stream,
            shared,
            feeder,
            begin,
            length,
        })
    }

    pub fn set_side(&self, side: Side) {
        self.shared.after.store(side == Side::After, Relaxed);
    }

    /// How far the recording has been played, from 0 to 1, and whether that was all.
    pub fn position(&self) -> (f64, bool) {
        let rate = self.shared.rate.load(Relaxed).max(1) as f64;
        let played = self.begin + self.shared.frames.load(Relaxed) as f64 / rate;
        (
            (played / self.length).min(1.0),
            self.shared.ended.load(Relaxed),
        )
    }
}

impl Moving for Player {
    fn blocks(&self) -> Option<u32> {
        Some(self.shared.blocks.load(Relaxed))
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.leave.store(true, Relaxed);
        if let Some(feeder) = self.feeder.take() {
            feeder.thread().unpark();
            let _ = feeder.join();
        }
        thread::sleep(REST);
        self.stream = None;
    }
}

/// Read the tape and keep the ring full.
fn feed(mut tape: Box<dyn Tape>, mut ring: Writer, rate: u32, shared: &Shared) {
    priority::raise();
    let from = tape.rate();
    let mut converters = (from != rate).then(|| [0; 4].map(|_| Resampler::new(from, rate, LIVE)));
    let mut frames = Vec::new();
    let mut sides = [const { Vec::new() }; 4];
    loop {
        frames.clear();
        tape.read(&mut frames);
        for (channel, side) in sides.iter_mut().enumerate() {
            side.clear();
            let samples = frames.iter().map(|frame| frame[channel]);
            match &mut converters {
                None => side.extend(samples),
                Some(converters) => {
                    let samples: Vec<f32> = samples.collect();
                    let converter = &mut converters[channel];
                    converter.convert(&samples, |sample| side.push(sample));
                    if samples.is_empty() {
                        converter.finish(|sample| side.push(sample));
                    }
                }
            }
        }
        let mut done = 0;
        while done < sides[0].len() {
            if shared.leave.load(Relaxed) {
                return;
            }
            let more = ring.write_with(sides[0].len() - done, |i, side| sides[side][done + i]);
            done += more;
            if more == 0 {
                thread::park_timeout(Duration::from_millis(20));
            }
        }
        if frames.is_empty() {
            return shared.fed.store(true, Relaxed);
        }
    }
}

/// The end of the player in the callback of the output.
struct Deck {
    ring: Reader,
    shared: Arc<Shared>,
    /// Frames that have to be there before the first is played, and whether it was.
    start: usize,
    playing: bool,
    /// Change per frame of the two values below.
    step: f32,
    /// How loud it is, from 0 to 1.
    level: f32,
    /// How much is heard of the version after, from 0 to 1.
    blend: f32,
    /// What was heard last.
    last: [f32; 2],
    /// What is left of it after a frame without sound.
    decay: f32,
}

impl Deck {
    fn new(ring: Reader, rate: u32, side: Side, shared: Arc<Shared>) -> Self {
        let step = (1.0 / (FADE * rate as f64)) as f32;
        Self {
            ring,
            shared,
            start: (START * rate as f64) as usize,
            playing: false,
            step,
            level: 0.0,
            blend: if side == Side::After { 1.0 } else { 0.0 },
            last: [0.0; 2],
            decay: 1.0 - 4.0 * step,
        }
    }
}

impl Supply for Deck {
    fn fill(&mut self, _: f64, frames: &mut [[f32; 2]]) {
        let shared = &self.shared;
        shared.blocks.fetch_add(1, Relaxed);
        let (fed, there) = (shared.fed.load(Relaxed), self.ring.len());
        self.playing |= fed || there >= self.start;
        let there = if self.playing {
            there.min(frames.len())
        } else {
            0
        };
        let toward = |value: f32, goal: bool| match goal {
            true => (value + self.step).min(1.0),
            false => (value - self.step).max(0.0),
        };
        let (after, leave) = (shared.after.load(Relaxed), shared.leave.load(Relaxed));
        for (i, frame) in frames[..there].iter_mut().enumerate() {
            self.level = toward(self.level, !leave);
            self.blend = toward(self.blend, after);
            *frame = [0, 1].map(|side| {
                let versions = [self.ring.peek(i, side), self.ring.peek(i, side + 2)];
                self.level * (versions[0] + self.blend * (versions[1] - versions[0]))
            });
        }
        self.ring.skip(there);
        self.last = frames[..there].last().copied().unwrap_or(self.last);
        for frame in &mut frames[there..] {
            self.last = self.last.map(|sample| self.decay * sample);
            *frame = self.last;
        }
        shared.frames.fetch_add(there as u64, Relaxed);
        if fed && self.ring.len() == 0 {
            shared.ended.store(true, Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    /// Two tones of different height and loudness.
    struct Tones {
        rate: u32,
        at: u64,
        length: u64,
    }

    impl Tape for Tones {
        fn rate(&self) -> u32 {
            self.rate
        }
        fn length(&self) -> u64 {
            self.length
        }
        fn position(&self) -> u64 {
            self.at
        }
        fn read(&mut self, frames: &mut Vec<Frame>) {
            for _ in 0..self.length.saturating_sub(self.at).min(1000) {
                let turn = 2.0 * PI * self.at as f32 / self.rate as f32;
                let [before, after] = [0.5 * (200.0 * turn).sin(), 0.1 * (300.0 * turn).sin()];
                frames.push([before, before, after, after]);
                self.at += 1;
            }
        }
    }

    /// Everything that is played of `tape` at 48 kHz; `each` is called before every block.
    fn play(tape: Tones, side: Side, mut each: impl FnMut(usize, &Shared)) -> (Vec<f32>, u64) {
        let shared = Arc::new(Shared::default());
        shared.after.store(side == Side::After, Relaxed);
        let (writer, reader) = ring(24_000, 4);
        let mut deck = Deck::new(reader, 48_000, side, shared.clone());
        let feeder = {
            let shared = shared.clone();
            thread::spawn(move || feed(Box::new(tape), writer, 48_000, &shared))
        };
        let mut heard = Vec::new();
        for block in 0.. {
            each(block, &shared);
            let over = || shared.fed.load(Relaxed) || shared.leave.load(Relaxed);
            while !over() && deck.ring.len() < 4800 {
                thread::yield_now();
            }
            let mut frames = [[0.0; 2]; 480];
            deck.fill(0.0, &mut frames);
            assert!(frames.iter().all(|[left, right]| left == right));
            heard.extend(frames.map(|[left, _]| left));
            if shared.ended.load(Relaxed) || shared.leave.load(Relaxed) && block > 200 {
                break;
            }
        }
        shared.leave.store(true, Relaxed);
        feeder.join().unwrap();
        (heard, shared.frames.load(Relaxed))
    }

    fn largest_step(samples: &[f32]) -> f32 {
        samples
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max)
    }

    /// The largest step within the louder tone.
    const SMOOTH: f32 = 0.5 * 2.0 * PI * 200.0 / 48_000.0;

    #[test]
    fn a_tape_is_played_from_its_place_to_its_end() {
        for rate in [48_000, 44_100, 16_000] {
            let length = 2 * rate as u64;
            let tape = Tones {
                rate,
                at: length / 4,
                length,
            };
            let (heard, frames) = play(tape, Side::Before, |_, _| {});
            assert!(frames.abs_diff(72_000) <= 1, "{frames} frames");
            let expected = |i: usize| 0.5 * (2.0 * PI * 200.0 * (0.5 + i as f32 / 48_000.0)).sin();
            let error = (1000..71_000)
                .map(|i| (heard[i] - expected(i)).abs())
                .fold(0.0, f32::max);
            assert!(error < 1e-2, "{rate} Hz is off by {error}");
            assert!(largest_step(&heard) < 1.3 * SMOOTH);
        }
    }

    #[test]
    fn the_sides_change_while_it_plays_and_stay_in_step() {
        let tape = Tones {
            rate: 48_000,
            at: 0,
            length: 96_000,
        };
        let (heard, _) = play(tape, Side::After, |block, shared| {
            shared.after.store(!(60..120).contains(&block), Relaxed);
        });
        let loudest = |range: std::ops::Range<usize>| {
            heard[range]
                .iter()
                .fold(0.0f32, |most, sample| most.max(sample.abs()))
        };
        assert!((loudest(1000..28_000) - 0.1).abs() < 1e-3);
        assert!((loudest(30_000..57_000) - 0.5).abs() < 1e-3);
        assert!((loudest(59_000..95_000) - 0.1).abs() < 1e-3);
        assert!(largest_step(&heard) < 1.3 * SMOOTH);
    }

    #[test]
    fn it_ends_without_a_click() {
        let tape = Tones {
            rate: 48_000,
            at: 0,
            length: 480_000,
        };
        let (heard, _) = play(tape, Side::Before, |block, shared| {
            shared.leave.store(block >= 50, Relaxed);
        });
        assert!(largest_step(&heard) < 1.3 * SMOOTH);
        assert!(heard[24_000 + 480..].iter().all(|&sample| sample == 0.0));
    }
}
