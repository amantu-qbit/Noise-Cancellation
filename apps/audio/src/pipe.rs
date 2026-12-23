//! A pipe for sound between two devices that do not keep the same time.
//!
//! No two sample clocks run at quite the same rate. What one device records in an hour, another
//! plays in an hour and half a second, and a plain buffer between them runs dry or overflows
//! sooner or later. This pipe converts the rate on the way, by a ratio that follows the clocks.
//!
//! Both ends move in blocks, and at different moments, so the filling of the buffer jumps up and
//! down all the time and says little. The pipe looks at something calmer: a stream that has moved
//! `n` frames at the time `t` would have begun at `t - n / rate`, had it kept the pace all along.
//! This *anchor* comes out the same for every block except for the jitter, and drifts with the
//! clock of the device. The anchors of both streams, and the place in the recording that the end
//! of the buffer belongs to, give the delay from one device to the other to a few microseconds,
//! whatever the blocks are doing. Changes of the ratio far too small to be heard hold the delay
//! where it should be.
//!
//! Where it should be is measured, too: it has to bridge the longest time that new sound takes to
//! arrive and the most that the output is ever early, and that is what it is set to, plus a
//! little.

use crate::number::Number;
use crate::resample::{Resampler, LIVE};
use crate::ring::{ring, Reader, Writer};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;

/// Sound that the buffer holds, in seconds.
const CAPACITY: f64 = 0.3;
/// The time for which arriving sound is watched before any is played.
const WATCH: f64 = 0.15;
/// Delay on top of what the devices were seen to need.
const MARGIN: f64 = 0.002;
/// Delay on top of that at the beginning, when they have not been seen for long, and the time in
/// which most of it goes away.
const CAUTION: f64 = 0.01;
const TRUST: f64 = 10.0;
/// The longest delay for the sake of a device that stutters.
const LONGEST: f64 = 0.08;
/// By how much the delay may be too long before sound is left out to shorten it.
const LEAP: f64 = 0.04;
/// The time over which sound sets in and breaks off.
const FADE: f64 = 0.005;

/// Change of speed per second of delay that is too long or too short.
const PULL: f64 = 0.25;
/// The largest change of speed for that: 1.7 cents of a semitone.
const GENTLE: f64 = 0.001;
/// The largest difference between two clocks that is believed.
const FASTEST: f64 = 0.01;

/// How far the stream of a device has come. Its callback writes, anybody may read.
#[derive(Default)]
pub struct Progress {
    anchor: Number,
    frames: AtomicU64,
    blocks: AtomicU32,
}

impl Progress {
    /// Another `frames` frames have passed at `now`.
    pub fn advance(&self, now: f64, frames: usize, rate: u32) {
        let frames = self.frames.load(Relaxed) + frames as u64;
        self.frames.store(frames, Relaxed);
        self.anchor.set(now - frames as f64 / rate as f64);
        self.blocks.fetch_add(1, Relaxed);
    }

    /// Blocks that have passed so far, which tells whether the stream moves at all.
    pub fn blocks(&self) -> u32 {
        self.blocks.load(Relaxed)
    }

    /// When the stream would have begun, had it kept its nominal rate all along.
    pub fn anchor(&self) -> f64 {
        self.anchor.get()
    }
}

/// What a pipe is doing, for whoever wants to look.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Gauge {
    /// Seconds from the moment that a sound has been recorded to the moment that it has been
    /// handed to the output. 0 while nothing is played.
    pub delay: f64,
    /// By how much the clock of the recording is faster than that of the output, as a ratio.
    pub drift: f64,
    /// Times that the sound broke off because nothing had arrived.
    pub gaps: u32,
}

/// What both ends know.
#[derive(Default)]
struct Shared {
    /// Anchor of the recording.
    origin: Number,
    /// Anchor of the output.
    exit: Number,
    /// The most that the output has lately been early.
    haste: Number,
    /// By how many seconds the end of the buffer lies further on in the output than in the
    /// recording.
    lead: Number,
    /// The delay that the output has to begin with.
    target: Number,
    drift: Number,
    playing: AtomicBool,
    /// Nothing more is to be heard.
    closed: AtomicBool,
    gaps: AtomicU32,
    /// Blocks that the output has asked for.
    asked: AtomicU32,
}

impl Shared {
    fn delay(&self, exit: f64) -> f64 {
        exit - self.origin.get() + self.lead.get()
    }
}

/// For looking at a pipe from outside.
#[derive(Clone)]
pub struct Watch(Arc<Shared>);

impl Watch {
    pub fn gauge(&self) -> Gauge {
        let delay = self.0.delay(self.0.exit.get());
        let playing = self.0.playing.load(Relaxed);
        Gauge {
            delay: if playing { delay } else { 0.0 },
            drift: self.0.drift.get(),
            gaps: self.0.gaps.load(Relaxed),
        }
    }

    /// Blocks that the output has asked for so far, which tells whether it moves at all.
    pub fn blocks(&self) -> u32 {
        self.0.asked.load(Relaxed)
    }

    /// Fall silent with the next block, whatever the pipe still holds.
    pub fn close(&self) {
        self.0.closed.store(true, Relaxed);
    }
}

/// Make a pipe from a stream at `from` Hz, whose progress is `recorded`, to one at `to` Hz.
pub fn pipe(from: u32, to: u32, recorded: Arc<Progress>) -> (Inflow, Outflow) {
    let (writer, reader) = ring((CAPACITY * to as f64) as usize, 1);
    let shared = Arc::new(Shared {
        target: Number::new(f64::INFINITY),
        ..Default::default()
    });
    let block = to as usize / 10;
    let inflow = Inflow {
        recorded,
        rate: from as f64,
        rate_out: to as f64,
        resampler: Resampler::new(from, to, LIVE),
        ring: writer,
        shared: shared.clone(),
        line: Line::default(),
        drift: Drift::default(),
        began: None,
        arrived: 0.0,
        block: Vec::with_capacity(block),
        held: Vec::with_capacity(block),
    };
    let outflow = Outflow {
        ring: reader,
        rate: to as f64,
        shared,
        line: Line::default(),
        rise: (1.0 / (FADE * to as f64)) as f32,
        level: 1.0,
        from: 0.0,
        last: 0.0,
    };
    (inflow, outflow)
}

/// The end of a pipe that sound goes into, on the thread that works on it.
pub struct Inflow {
    recorded: Arc<Progress>,
    rate: f64,
    rate_out: f64,
    resampler: Resampler,
    ring: Writer,
    shared: Arc<Shared>,
    line: Line,
    drift: Drift,
    /// When the first sound came.
    began: Option<f64>,
    /// The place in the recording, in seconds, up to which sound has arrived in the buffer.
    arrived: f64,
    block: Vec<f32>,
    /// The first block that was left out, to be blended with the first one that no longer is.
    held: Vec<f32>,
}

impl Inflow {
    /// Look at the pipe from outside.
    pub fn watch(&self) -> Watch {
        Watch(self.shared.clone())
    }

    /// Put in `samples`, at most 50 ms of them, at the time `now`. They begin `at` seconds into the
    /// recording. Never allocates.
    pub fn push(&mut self, now: f64, at: f64, samples: &[f32]) {
        self.line.follow(self.recorded.anchor());
        if self.began.is_some() {
            // Up to this moment the output had to get by with what had arrived before.
            self.line.stray(now, now - self.line.anchor - self.arrived);
        }
        let began = *self.began.get_or_insert(now);
        let target = match now - began {
            watched if watched < WATCH => f64::INFINITY,
            watched => {
                let margin = MARGIN + CAUTION * (-watched / TRUST).exp();
                (self.line.farthest() + self.shared.haste.get() + margin).min(LONGEST)
            }
        };

        self.block.clear();
        self.resampler
            .convert(samples, |sample| self.block.push(sample));
        self.arrived = at + (samples.len() as f64 - self.resampler.behind()) / self.rate;

        let playing = self.shared.playing.load(Relaxed);
        let clocks = self.shared.exit.get() - self.line.anchor;
        let excess = clocks + self.lead(self.block.len()) - target;
        let room = self.ring.free() >= self.block.len();
        if playing && excess < LEAP {
            let elapsed = samples.len() as f64 / self.rate;
            self.drift.follow(clocks, elapsed);
            let pull = (PULL * excess).clamp(-GENTLE, GENTLE);
            self.resampler.set_speed(1.0 + self.drift.slope + pull);
            self.shared.drift.set(self.drift.slope);
        }

        // An output that has stood still leaves the buffer too full to be emptied by going a bit
        // faster. Blocks are left out until the delay is right again.
        let leaping = !self.held.is_empty();
        let too_long = playing && excess > if leaping { 0.0 } else { LEAP };
        let mut written = 0;
        if room && !too_long {
            blend(&self.held, &mut self.block);
            self.held.clear();
            written = self.ring.write(self.block.iter().copied());
        } else if !leaping {
            std::mem::swap(&mut self.held, &mut self.block);
        }
        debug_assert!(written == 0 || written == self.block.len());
        self.shared.origin.set(self.line.anchor);
        self.shared.lead.set(self.lead(0));
        self.shared.target.set(target);
    }

    /// By how many seconds the end of the buffer lies further on in the output than in the
    /// recording, once another `more` samples are in it.
    fn lead(&self, more: usize) -> f64 {
        (self.ring.written() + more as u64) as f64 / self.rate_out - self.arrived
    }
}

/// Turn the beginning of `new` from `old` into itself.
fn blend(old: &[f32], new: &mut [f32]) {
    let count = old.len().min(new.len());
    for (i, (old, new)) in old.iter().zip(new).enumerate() {
        *new = old + (*new - old) * i as f32 / count as f32;
    }
}

/// The end of a pipe that sound comes out of, in the callback of the output.
pub struct Outflow {
    ring: Reader,
    rate: f64,
    shared: Arc<Shared>,
    line: Line,
    /// Change of `level` per sample.
    rise: f32,
    /// How much of what is played now, sound or silence, is heard. The rest is `from`.
    level: f32,
    /// The sample at which the last change from sound to silence or back was made.
    from: f32,
    last: f32,
}

impl Outflow {
    /// Fill `out`, which the output asks for at `now`: with sound if there is any, and with
    /// silence otherwise. Never allocates.
    pub fn fill(&mut self, now: f64, out: &mut [f32]) {
        self.shared.asked.fetch_add(1, Relaxed);
        let mut playing = self.shared.playing.load(Relaxed);
        let changes = match self.shared.closed.load(Relaxed) {
            true => playing,
            false => !playing && self.begin(now, out.len()),
        };
        if changes {
            self.turn();
            playing = !playing;
        }
        let mut there = 0;
        if playing {
            let anchor = self.anchor(now, out.len());
            self.line.follow(anchor);
            self.line.stray(now, self.line.anchor - anchor);
            self.shared.exit.set(self.line.anchor);
            self.shared.haste.set(self.line.farthest());
            there = self.ring.read(out);
        }
        let (sound, silence) = out.split_at_mut(there);
        self.fade(sound);
        if playing && !silence.is_empty() {
            self.shared.gaps.fetch_add(1, Relaxed);
            self.turn();
            playing = false;
        }
        silence.fill(0.0);
        self.fade(silence);
        self.shared.playing.store(playing, Relaxed);
    }

    /// The anchor of the output if it takes another `count` samples at `now`.
    fn anchor(&self, now: f64, count: usize) -> f64 {
        now - (self.ring.read_so_far() + count as u64) as f64 / self.rate
    }

    /// Whether to begin to play with `count` samples at `now`, and if so, with the right one.
    fn begin(&mut self, now: f64, count: usize) -> bool {
        let excess = self.shared.delay(self.anchor(now, count)) - self.shared.target.get();
        let surplus = (excess * self.rate).max(0.0) as usize;
        if excess < 0.0 || surplus + count > self.ring.len() {
            return false;
        }
        self.ring.skip(surplus);
        self.line.restart();
        true
    }

    /// From here on there is something else to be heard. Go over to it from the last sample.
    fn turn(&mut self) {
        self.from = self.last;
        self.level = 0.0;
    }

    fn fade(&mut self, samples: &mut [f32]) {
        for sample in &mut *samples {
            if self.level >= 1.0 {
                break;
            }
            *sample = self.from + (*sample - self.from) * self.level;
            self.level += self.rise;
        }
        self.last = samples.last().copied().unwrap_or(self.last);
    }
}

/// The anchor of a stream, freed from the jitter, and how far the stream strays from it.
#[derive(Default)]
struct Line {
    anchor: f64,
    /// Blocks that the anchor is the mean of.
    seen: f64,
    /// The farthest in this span of time and in the one before.
    farthest: [f64; 2],
    span: f64,
    until: f64,
}

impl Line {
    /// Blocks over which the anchor is averaged, about two seconds.
    const MEMORY: f64 = 200.0;
    /// A larger difference is not jitter: the stream has paused.
    const PAUSE: f64 = 0.1;

    fn follow(&mut self, anchor: f64) {
        if (anchor - self.anchor).abs() > Self::PAUSE {
            self.restart();
        }
        self.seen = (self.seen + 1.0).min(Self::MEMORY);
        self.anchor += (anchor - self.anchor) / self.seen;
    }

    /// Find the anchor anew.
    fn restart(&mut self) {
        self.seen = 0.0;
    }

    /// The stream is off the line by `distance` at `now`.
    fn stray(&mut self, now: f64, distance: f64) {
        if now >= self.until {
            self.farthest = [0.0, self.farthest[0]];
            // Streams are at their worst when they begin; that is forgotten sooner.
            self.span = (2.0 * self.span).clamp(1.0, 60.0);
            self.until = now + self.span;
        }
        self.farthest[0] = self.farthest[0].max(distance);
    }

    fn farthest(&self) -> f64 {
        self.farthest[0].max(self.farthest[1])
    }
}

/// How fast two clocks drift apart.
#[derive(Default)]
struct Drift {
    offset: f64,
    slope: f64,
}

impl Drift {
    /// How quickly the slope is found, per second.
    const HASTE: f64 = 0.1;
    /// Clocks do not get further from what is expected of them than this. If they do, a stream
    /// has lost a block or begun anew, which says nothing about how fast they drift.
    const JUMP: f64 = 0.002;

    /// The clocks are `offset` apart, `elapsed` seconds after the last time.
    fn follow(&mut self, offset: f64, elapsed: f64) {
        self.offset += self.slope * elapsed;
        let error = offset - self.offset;
        if error.abs() > Self::JUMP {
            self.offset = offset;
            return;
        }
        self.offset += 2.0 * Self::HASTE * elapsed * error;
        let slope = self.slope + Self::HASTE * Self::HASTE * elapsed * error;
        self.slope = slope.clamp(-FASTEST, FASTEST);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quell::synth::Rng;
    use std::f64::consts::PI;

    /// A recording device, an output, and a pipe between them, in simulated time.
    struct Rig {
        /// Nominal rates of the recording and the output.
        rates: [u32; 2],
        /// True rates, as a ratio to the nominal ones.
        clocks: [f64; 2],
        /// Frames of a block.
        blocks: [usize; 2],
        /// The longest that a callback is late, in seconds.
        jitter: f64,
        /// Whether a callback at this time takes place at all.
        alive: [fn(f64) -> bool; 2],
        /// When the pipe is closed.
        end: f64,
    }

    impl Rig {
        fn new(rates: [u32; 2], blocks: [usize; 2]) -> Self {
            Self {
                rates,
                blocks,
                clocks: [1.0; 2],
                jitter: 0.0,
                alive: [|_| true; 2],
                end: f64::INFINITY,
            }
        }

        /// Run for `seconds` with a tone of 1 kHz. `see` gets the time, the pipe and every block
        /// that comes out of it.
        fn run(&self, seconds: f64, mut see: impl FnMut(f64, Gauge, &[f32])) {
            let mut rng = Rng::new(7);
            let recorded = Arc::new(Progress::default());
            let (mut inflow, mut outflow) = pipe(self.rates[0], self.rates[1], recorded.clone());
            let watch = inflow.watch();
            let frame = self.rates[0] as usize / 100;
            let mut tone = (0u64..).map(|i| {
                let turns = (i * 1000 % self.rates[0] as u64) as f64 / self.rates[0] as f64;
                (0.5 * (2.0 * PI * turns).sin()) as f32
            });
            let (mut waiting, mut begun) = (Vec::new(), 0usize);
            let mut out = vec![0.0; self.blocks[1]];
            let mut count = [0u64; 2];
            let due = |side: usize, count: u64| {
                let place = count as f64 + if side == 0 { 1.0 } else { 0.37 };
                place * self.blocks[side] as f64 / (self.rates[side] as f64 * self.clocks[side])
            };
            let mut next = [due(0, 0), due(1, 0)];
            while next[0].min(next[1]) < seconds {
                let side = (next[1] < next[0]) as usize;
                let now = next[side];
                count[side] += 1;
                next[side] = due(side, count[side]) + self.jitter * rng.uniform() as f64;
                next[side] = next[side].max(now);
                if !self.alive[side](now) {
                    continue;
                }
                if side == 1 {
                    if now >= self.end {
                        watch.close();
                    }
                    outflow.fill(now, &mut out);
                    see(now, watch.gauge(), &out);
                    continue;
                }
                recorded.advance(now, self.blocks[0], self.rates[0]);
                waiting.extend(tone.by_ref().take(self.blocks[0]));
                while waiting.len() >= frame {
                    let at = begun as f64 / self.rates[0] as f64;
                    inflow.push(now + 1e-4, at, &waiting[..frame]);
                    waiting.drain(..frame);
                    begun += frame;
                }
            }
        }

        /// The farthest that any sample is from where the two before it say that a tone of 1 kHz
        /// goes on. A click, a repetition and a hole all show up here.
        fn roughness(&self) -> impl FnMut(&[f32]) -> f32 {
            let turn = 2.0 * (2.0 * PI * 1000.0 / self.rates[1] as f64).cos() as f32;
            let mut before = [0.0f32; 2];
            move |block| {
                let mut worst = 0.0f32;
                for &sample in block {
                    worst = worst.max((sample + before[0] - turn * before[1]).abs());
                    before = [before[1], sample];
                }
                worst
            }
        }
    }

    #[test]
    fn an_hour_with_clocks_that_differ_is_smooth() {
        let mut rig = Rig::new([48_000, 48_000], [480, 480]);
        rig.clocks = [1.000_15, 0.999_85];
        rig.jitter = 0.001;
        let mut rough = rig.roughness();
        let (mut range, mut worst, mut end) = ([f64::MAX, 0.0f64], 0.0f32, Gauge::default());
        rig.run(3600.0, |now, gauge, block| {
            let rough = rough(block);
            if now > 1.0 {
                worst = worst.max(rough);
            }
            if now > 30.0 {
                range = [range[0].min(gauge.delay), range[1].max(gauge.delay)];
            }
            end = gauge;
        });
        println!(
            "delay from {:.5} to {:.5} s, jolts up to {worst:.1e}, {end:?}",
            range[0], range[1]
        );
        assert!(worst < 2e-5, "a jolt of {worst}");
        assert_eq!(end.gaps, 0);
        assert!(range[0] > 0.012 && range[1] < 0.016, "{range:?}");
        assert!((end.drift - 3e-4).abs() < 5e-6, "{}", end.drift);
    }

    #[test]
    fn any_blocks_and_rates_will_do() {
        for (rates, blocks, longest) in [
            ([48_000, 48_000], [480, 480], 0.016),
            ([48_000, 48_000], [512, 512], 0.025),
            ([44_100, 48_000], [441, 480], 0.016),
            ([16_000, 48_000], [160, 480], 0.018),
            ([48_000, 44_100], [256, 448], 0.021),
            ([48_000, 48_000], [1024, 1024], 0.036),
            ([96_000, 48_000], [32, 32], 0.016),
        ] {
            let mut rig = Rig::new(rates, blocks);
            rig.clocks = [0.9999, 1.0001];
            rig.jitter = 0.0005;
            let mut rough = rig.roughness();
            let (mut sound, mut worst, mut end) = (None, 0.0f32, Gauge::default());
            rig.run(50.0, |now, gauge, block| {
                let rough = rough(block);
                if sound.is_none() && block.iter().any(|&sample| sample != 0.0) {
                    sound = Some(now);
                }
                if now > 1.0 {
                    worst = worst.max(rough);
                }
                end = gauge;
            });
            println!("{rates:?} {blocks:?}: sound at {sound:.3?} s, {worst:.1e}, {end:?}");
            assert!(
                sound.is_some_and(|at| at < 0.25),
                "the first sound comes at {sound:?} s"
            );
            assert!(worst < 2e-5, "a jolt of {worst}");
            assert_eq!(end.gaps, 0);
            assert!(end.delay < longest, "{}", end.delay);
        }
    }

    /// The jolt that a tone may get where it breaks off: no more than its own slope. A hard cut
    /// makes one as large as the tone.
    const FADED: f32 = 0.066;

    #[test]
    fn a_pause_of_the_recording_becomes_silence() {
        let mut rig = Rig::new([48_000, 48_000], [480, 480]);
        rig.alive[0] = |now| !(5.0..5.2).contains(&now);
        let mut rough = rig.roughness();
        let (mut silence, mut worst, mut end) = (0, 0.0f32, Gauge::default());
        rig.run(20.0, |now, gauge, block| {
            let rough = rough(block);
            if now > 1.0 {
                worst = worst.max(rough);
                silence += block.iter().filter(|&&sample| sample == 0.0).count();
            }
            end = gauge;
        });
        println!("{silence} samples of silence, {worst:.1e}, {end:?}");
        assert_eq!(end.gaps, 1);
        assert!(worst < FADED, "a jolt of {worst}");
        assert!(
            (8_000..12_000).contains(&silence),
            "{silence} samples of silence"
        );
        assert!(end.delay < 0.016, "{}", end.delay);
    }

    #[test]
    fn an_output_that_stood_still_is_not_late_for_ever() {
        let mut rig = Rig::new([48_000, 48_000], [480, 480]);
        rig.alive[1] = |now| !(5.0..6.5).contains(&now);
        let mut rough = rig.roughness();
        let (mut worst, mut end) = (0.0f32, Gauge::default());
        rig.run(12.0, |now, gauge, block| {
            let rough = rough(block);
            if now > 1.0 {
                worst = worst.max(rough);
            }
            if now > 8.0 {
                assert!(gauge.delay < 0.02, "a delay of {} at {now} s", gauge.delay);
            }
            end = gauge;
        });
        println!("{worst:.1e}, {end:?}");
        assert!(worst < FADED, "a jolt of {worst}");
        assert!(end.gaps <= 1, "{} gaps", end.gaps);
    }

    #[test]
    fn a_lost_block_is_not_mistaken_for_drift() {
        for side in 0..2 {
            let mut rig = Rig::new([48_000, 48_000], [512, 512]);
            rig.jitter = 0.001;
            rig.alive[side] = |now| !(50.0..50.0106).contains(&now);
            let (mut drift, mut end) = (0.0f64, Gauge::default());
            rig.run(150.0, |now, gauge, _| {
                if now > 50.0 {
                    drift = drift.max(gauge.drift.abs());
                }
                end = gauge;
            });
            println!("up to {:.0} ppm, {end:?}", 1e6 * drift);
            // The speed would pull the delay out of its place otherwise.
            assert!(drift < 1.5e-4, "{drift}");
            assert!(end.gaps <= 1, "{} gaps", end.gaps);
        }
    }

    #[test]
    fn a_device_that_stutters_gets_a_longer_delay() {
        let mut rig = Rig::new([48_000, 48_000], [480, 480]);
        rig.jitter = 0.018;
        let (mut early, mut end) = (0, Gauge::default());
        rig.run(120.0, |now, gauge, _| {
            if now < 10.0 {
                early = gauge.gaps;
            }
            end = gauge;
        });
        println!("{early} gaps in 10 s, then {end:?}");
        assert!(early <= 2, "{early} gaps");
        assert_eq!(end.gaps, early, "it goes on");
        assert!(end.delay < 0.05, "{}", end.delay);
    }

    #[test]
    fn a_closed_pipe_is_silent_at_once() {
        // The delay is long, so there is much that will not be heard.
        let mut rig = Rig::new([48_000, 48_000], [1024, 1024]);
        rig.end = 5.0;
        let mut rough = rig.roughness();
        rig.run(6.0, |now, gauge, block| {
            let rough = rough(block);
            assert!(now < 1.0 || rough < FADED, "a jolt of {rough}");
            assert_eq!(gauge.gaps, 0);
            let sound = block.iter().rposition(|&sample| sample != 0.0);
            let sound = sound.map_or(0, |last| last + 1);
            match now {
                _ if now < 1.0 => {}
                _ if now < 5.0 => assert_eq!(sound, 1024),
                _ => assert!(sound <= (FADE * 48_000.0) as usize + 1, "{sound}"),
            }
        });
    }

    #[test]
    fn nothing_recorded_is_nothing_played() {
        let mut rig = Rig::new([48_000, 48_000], [480, 480]);
        rig.alive[0] = |_| false;
        rig.run(2.0, |_, gauge, block| {
            assert!(block.iter().all(|&sample| sample == 0.0));
            assert_eq!(gauge.gaps, 0);
        });
    }
}
