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
//!
//! A computer that is busy with something else holds up the sound now and then. How long that takes
//! is kept in mind for a quarter of an hour, but only for a minute or two if it was much longer than
//! usual and has happened once. After that the delay goes back so slowly that nobody hears it. What
//! comes too late even so leaves a hole, and the end of the sound before it is drawn out to hide
//! that.

use crate::number::Number;
use crate::resample::{Resampler, LIVE};
use crate::ring::{ring, Reader, Writer};
use crate::timeline::{Progress, Timeline};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::Arc;

/// Sound that the buffer holds, in seconds. Some devices work in blocks of a sixth of a second.
const CAPACITY: f64 = 1.0;
/// The time for which arriving sound is watched before any is played.
const WATCH: f64 = 0.15;
/// Delay on top of what the devices were seen to need.
const MARGIN: f64 = 0.002;
/// Delay on top of that at the beginning, when they have not been seen for long, and the time in
/// which most of it goes away.
const CAUTION: f64 = 0.01;
const TRUST: f64 = 10.0;
/// The longest delay for the sake of a device that stutters, on top of the length of its blocks.
const LONGEST: f64 = 0.08;
/// By how much the delay may be longer all the time if that spares people one hole in a quarter
/// of an hour. A computer that is held up again and again gets a long delay, and one that was held
/// up by more than this only once gets it for a minute or two. With 0.02 there are a few more
/// holes, and with 0.04 the delay is a little longer, but neither is better or worse for that.
const PRICE: f64 = 0.03;
/// By how much and for how long the delay may be too long before sound is left out to shorten it.
/// Most of that would be a part of a word, so anything less goes away by the speed alone. An output
/// that was merely late catches up at once.
const LEAP: f64 = 0.1;
const PATIENCE: f64 = 0.05;
/// The time over which sound sets in and breaks off.
const FADE: f64 = 0.005;

/// Change of speed per second of delay that is too long or too short.
const PULL: f64 = 0.25;
/// The largest change of speed for that: 1.7 cents of a semitone. As long as it is not clear how
/// fast the clocks drift apart, it may be this many times as large.
const GENTLE: f64 = 0.001;
const HURRIED: f64 = 4.0;
/// The largest difference between two clocks that is believed.
const FASTEST: f64 = 0.01;

/// What a pipe is doing, for whoever wants to look.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Gauge {
    /// Seconds from the moment that a sound has been recorded to the moment that it has been
    /// handed to the output. 0 while nothing is played.
    pub delay: f64,
    /// By how much the clock of the recording is faster than that of the output, as a ratio.
    pub drift: f64,
    /// Times that the sound broke off, because nothing had arrived or because the output did not
    /// get it in time.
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
    /// Nothing more comes.
    ended: AtomicBool,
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
    let tail = Tail::new(to as f64, writer.free());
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
        timeline: Timeline::default(),
        waits: Longest::default(),
        drift: Drift::default(),
        began: None,
        arrived: 0.0,
        next: 0.0,
        needed: 0.0,
        block: Vec::with_capacity(block),
    };
    let outflow = Outflow {
        ring: reader,
        rate: to as f64,
        shared,
        line: Line::default(),
        hurries: Longest::default(),
        behind: None,
        rise: (1.0 / (FADE * to as f64)) as f32,
        level: 1.0,
        tail,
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
    timeline: Timeline,
    /// How old the end of the buffer gets before it goes on.
    waits: Longest,
    drift: Drift,
    /// When the first sound came.
    began: Option<f64>,
    /// The place in the recording, in seconds, up to which sound has arrived in the buffer, and
    /// that up to which it has been put in, a little further on.
    arrived: f64,
    next: f64,
    /// The delay that it takes.
    needed: f64,
    block: Vec<f32>,
}

impl Inflow {
    /// Look at the pipe from outside.
    pub fn watch(&self) -> Watch {
        Watch(self.shared.clone())
    }

    /// Put in `samples`, at most 50 ms of them, at the time `now`. They begin `at` seconds into the
    /// recording. That can be before the end of the last ones: then the sound is held back from now
    /// on, and the delay grows by as much. Never allocates.
    pub fn push(&mut self, now: f64, at: f64, samples: &[f32]) {
        self.timeline.follow(&self.recorded);
        let anchor = self.timeline.anchor();
        if self.began.is_some() {
            // Up to this moment the output had to get by with what had arrived before.
            self.waits.take(now, now - anchor - self.arrived);
            self.waits.shift(self.next - at);
            self.needed = (self.needed + self.next - at).max(0.0);
        }
        self.next = at + samples.len() as f64 / self.rate;
        let began = *self.began.get_or_insert(now);
        let playing = self.shared.playing.load(Relaxed);
        let elapsed = samples.len() as f64 / self.rate;
        let gentle = GENTLE * (1.0 + (HURRIED - 1.0) * self.drift.hurry());
        let target = match now - began {
            watched if watched < WATCH => f64::INFINITY,
            watched => {
                let caution = CAUTION * (-watched / TRUST).exp();
                let needed = self.waits.longest() + self.shared.haste.get() + MARGIN + caution;
                // It gets shorter no faster than the speed can follow, so nothing is left out.
                let shorter = self.needed - gentle * elapsed;
                self.needed = needed.min(LONGEST + self.recorded.period()).max(shorter);
                self.needed
            }
        };

        self.block.clear();
        self.resampler
            .convert(samples, |sample| self.block.push(sample));
        self.arrived = at + (samples.len() as f64 - self.resampler.behind()) / self.rate;

        let clocks = self.shared.exit.get() - anchor;
        let excess = clocks + self.lead(self.block.len()) - target;
        if playing && excess < LEAP {
            self.drift.follow(clocks, elapsed);
            let pull = (PULL * excess).clamp(-gentle, gentle);
            self.resampler.set_speed(1.0 + self.drift.slope + pull);
            self.shared.drift.set(self.drift.slope);
        }
        // If there is no room, the output stands still, and will not want sound that is so old.
        if self.ring.free() >= self.block.len() {
            self.ring.write(self.block.iter().copied());
        }
        self.shared.origin.set(anchor);
        self.shared.lead.set(self.lead(0));
        self.shared.target.set(target);
    }

    /// By how many seconds the end of the buffer lies further on in the output than in the
    /// recording, once another `more` samples are in it.
    fn lead(&self, more: usize) -> f64 {
        (self.ring.written() + more as u64) as f64 / self.rate_out - self.arrived
    }
}

impl Drop for Inflow {
    fn drop(&mut self) {
        self.shared.ended.store(true, Relaxed);
    }
}

/// The end of a pipe that sound comes out of, in the callback of the output.
pub struct Outflow {
    ring: Reader,
    rate: f64,
    shared: Arc<Shared>,
    line: Line,
    /// How early the output is.
    hurries: Longest,
    /// Since when the delay has been much too long.
    behind: Option<f64>,
    /// Change of `level` per sample.
    rise: f32,
    /// How much of the sound is heard that is played now. The rest is the tail of the one before.
    level: f32,
    tail: Tail,
    /// The last sample that was played.
    last: f32,
}

impl Outflow {
    /// Fill `out`, which the output asks for at `now`: with sound if there is any, and with
    /// silence otherwise. Never allocates.
    pub fn fill(&mut self, now: f64, out: &mut [f32]) {
        self.shared.asked.fetch_add(1, Relaxed);
        let mut playing = self.shared.playing.load(Relaxed);
        if self.shared.closed.load(Relaxed) {
            if playing || self.tail.period > 0 {
                self.tail.end(self.last);
            }
            playing = false;
        } else if !playing && self.begin(now, out.len()) {
            self.level = 0.0;
            playing = true;
        }
        let mut there = 0;
        if playing {
            self.catch_up(now, out.len());
            let anchor = self.anchor(now, out.len());
            self.line.follow(anchor);
            self.hurries.take(now, self.line.anchor - anchor);
            self.shared.exit.set(self.line.anchor);
            self.shared.haste.set(self.hurries.longest());
            there = self.ring.read(out);
        }
        let (sound, silence) = out.split_at_mut(there);
        self.fade(sound);
        self.last = sound.last().copied().unwrap_or(self.last);
        if playing && !silence.is_empty() {
            self.shared.gaps.fetch_add(1, Relaxed);
            match self.shared.ended.load(Relaxed) {
                true => self.tail.end(self.last),
                false => self.tail.draw(&self.ring, self.last),
            }
            playing = false;
        }
        silence.fill_with(|| self.tail.next());
        self.last = silence.last().copied().unwrap_or(self.last);
        self.shared.playing.store(playing, Relaxed);
    }

    /// Count a hole that did not come from the pipe, but from an output that has run dry behind it.
    pub fn broke(&self) {
        self.shared.gaps.fetch_add(1, Relaxed);
    }

    /// The anchor of the output if it takes another `count` samples at `now`.
    fn anchor(&self, now: f64, count: usize) -> f64 {
        now - (self.ring.read_so_far() + count as u64) as f64 / self.rate
    }

    /// By how much the delay is too long if the output takes another `count` samples at `now`.
    fn excess(&self, now: f64, count: usize) -> f64 {
        self.shared.delay(self.anchor(now, count)) - self.shared.target.get()
    }

    /// Whether to begin to play with `count` samples at `now`, and if so, with the right one.
    fn begin(&mut self, now: f64, count: usize) -> bool {
        let excess = self.excess(now, count);
        let surplus = (excess * self.rate).max(0.0) as usize;
        if excess < 0.0 || surplus + count > self.ring.len() {
            return false;
        }
        self.ring.skip(surplus);
        self.line.restart();
        true
    }

    /// What waits after a standstill is old. Leave it out, so that others hear what is said now.
    fn catch_up(&mut self, now: f64, count: usize) {
        let excess = self.excess(now, count);
        if excess < LEAP {
            self.behind = None;
        } else if now - *self.behind.get_or_insert(now) > PATIENCE {
            let surplus = (excess * self.rate) as usize;
            self.tail.draw(&self.ring, self.last);
            self.level = 0.0;
            self.ring
                .skip(surplus.min(self.ring.len().saturating_sub(count)));
            self.line.restart();
            self.behind = None;
        }
    }

    /// Let new sound set in while the tail of the last one goes on.
    fn fade(&mut self, sound: &mut [f32]) {
        for sample in sound {
            if self.level >= 1.0 {
                break;
            }
            let tail = self.tail.next();
            *sample = tail + (*sample - tail) * self.level;
            self.level += self.rise;
        }
    }
}

/// What is heard where there is no sound: the end of the last one, drawn out.
///
/// A voice hardly changes from one of its periods to the next. So the last one goes on for a
/// moment, softer and softer, and hides most holes. What lasts longer becomes silence, since
/// nobody knows what is said in it.
struct Tail {
    rate: f64,
    /// Frames of the ring, which still has what was played last.
    room: usize,
    /// The last of the sound. This many samples at its end are the period, or none if there is
    /// nothing to go on with.
    sound: Vec<f32>,
    period: usize,
    /// Samples of the tail that have been played.
    age: usize,
    /// By how much its beginning misses the last sample. This goes away in no time, but without a
    /// click.
    miss: f32,
}

impl Tail {
    /// The shortest and the longest period, in seconds, and how much sound is compared to find it.
    const SHORTEST: f64 = 0.002_5;
    const LONGEST: f64 = 0.016;
    const COMPARED: f64 = 0.016;
    /// For that so many samples per second will do, and it takes no longer at a higher rate.
    const COARSE: f64 = 8_000.0;
    /// For so long the tail is as loud as the sound was, and then it takes so long to go away.
    const LOUD: f64 = 0.01;
    const SOFTER: f64 = 0.04;

    fn new(rate: f64, room: usize) -> Self {
        let kept = Self::LONGEST + Self::COMPARED;
        Self {
            rate,
            room,
            sound: vec![0.0; (kept * rate) as usize + 1],
            period: 0,
            age: 0,
            miss: 0.0,
        }
    }

    fn samples(&self, time: f64) -> usize {
        (time * self.rate) as usize
    }

    /// Go on with what was last read from `ring`, after the sample `last`.
    fn draw(&mut self, ring: &Reader, last: f32) {
        let count = self.sound.len();
        for (i, sample) in self.sound.iter_mut().enumerate() {
            *sample = ring.peek(self.room - count + i, 0);
        }
        self.period = self.find();
        self.age = 0;
        let begin = count - self.period;
        self.miss = last - self.sound[begin - 1];
        // The end of the period goes over into what came before it.
        let quarter = self.period / 4;
        for i in 0..quarter {
            let (at, share) = (count - quarter + i, i as f32 / quarter as f32);
            self.sound[at] += share * (self.sound[at - self.period] - self.sound[at]);
        }
    }

    /// The time after which the sound is most like itself, in samples.
    fn find(&self) -> usize {
        let step = self.samples(1.0 / Self::COARSE).max(1);
        let (count, compared) = (self.sound.len(), self.samples(Self::COMPARED));
        let alike = |period: usize| {
            let [now, before] = [0, period].map(|ago| {
                let end = count - ago;
                self.sound[end - compared..end].iter().step_by(step)
            });
            let sums = now.zip(before).fold([0.0f32; 3], |[both, a, b], (x, y)| {
                [both + x * y, a + x * x, b + y * y]
            });
            sums[0] / (sums[1] * sums[2] + 1e-12).sqrt()
        };
        let best = |from: usize, to: usize, step: usize| {
            let periods = (from..=to).step_by(step);
            let best = periods.map(|period| (alike(period), period));
            best.max_by(|a, b| a.0.total_cmp(&b.0))
                .map_or(to, |(_, period)| period)
        };
        let [shortest, longest] = [Self::SHORTEST, Self::LONGEST].map(|time| self.samples(time));
        let about = best(shortest, longest, step);
        best(about + 1 - step, longest.min(about + step - 1), 1)
    }

    /// Go on with nothing after the sample `last`, which only fades out.
    fn end(&mut self, last: f32) {
        (self.period, self.age, self.miss) = (0, 0, last);
    }

    fn next(&mut self) -> f32 {
        let time = self.age as f64 / self.rate;
        if time > Self::LOUD + Self::SOFTER {
            return 0.0;
        }
        let beginning = (1.0 - time / FADE).max(0.0) as f32;
        let mut sample = self.miss * beginning;
        if self.period > 0 {
            let loud = (1.0 - (time - Self::LOUD) / Self::SOFTER).min(1.0) as f32;
            sample += loud * self.sound[self.sound.len() - self.period + self.age % self.period];
        }
        self.age += 1;
        sample
    }
}

/// The anchor of an output, freed from the jitter.
#[derive(Default)]
struct Line {
    anchor: f64,
    /// Blocks that the anchor is the mean of.
    seen: f64,
}

impl Line {
    /// Blocks over which the anchor is averaged, about two seconds.
    const MEMORY: f64 = 200.0;
    /// A larger difference is not jitter: the output has paused.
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
}

/// How long something can take, as far as that can be told from how long it took lately.
#[derive(Default)]
struct Longest {
    /// The longest time in this minute, in the one before, and so on.
    minutes: [f64; 16],
    span: f64,
    until: f64,
}

impl Longest {
    fn take(&mut self, now: f64, time: f64) {
        if now >= self.until {
            self.minutes.rotate_right(1);
            self.minutes[0] = 0.0;
            // Streams are at their worst when they begin; that is forgotten within seconds.
            if self.span < 60.0 {
                self.minutes[2..].fill(0.0);
            }
            self.span = if self.span < 4.0 {
                (2.0 * self.span).max(1.0)
            } else {
                60.0
            };
            self.until = now + self.span;
        }
        self.minutes[0] = self.minutes[0].max(time);
    }

    /// All of them are longer from now on, by `time`, or shorter again.
    fn shift(&mut self, time: f64) {
        self.minutes = self.minutes.map(|longest| (longest + time).max(0.0));
    }

    /// The longest time of this minute and the one before, and of those before them the longest
    /// that is worth waiting for.
    fn longest(&self) -> f64 {
        let mut sorted = self.minutes;
        sorted.sort_unstable_by(|a, b| b.total_cmp(a));
        // Not to wait for the longest few of them means as many holes.
        let cost = |&holes: &usize| sorted[holes] + PRICE * holes as f64;
        let best = (0..sorted.len()).min_by(|a, b| cost(a).total_cmp(&cost(b)));
        let worth = best.map_or(0.0, |holes| sorted[holes]);
        worth.max(self.minutes[0]).max(self.minutes[1])
    }
}

/// How fast two clocks drift apart.
#[derive(Default)]
struct Drift {
    offset: f64,
    slope: f64,
    /// Seconds for which they have been watched.
    age: f64,
}

impl Drift {
    /// How quickly the slope is found, per second: at first, when it may be anything, and later,
    /// and the time in which one becomes the other.
    const HURRY: f64 = 1.0;
    const HASTE: f64 = 0.1;
    const CALM: f64 = 5.0;
    /// Clocks do not get further from what is expected of them than this. If they do, a stream
    /// has lost a block or begun anew, which says nothing about how fast they drift.
    const JUMP: f64 = 0.002;

    /// How much there still is to find out, from 1 to 0.
    fn hurry(&self) -> f64 {
        (-self.age / Self::CALM).exp()
    }

    /// The clocks are `offset` apart, `elapsed` seconds after the last time.
    fn follow(&mut self, offset: f64, elapsed: f64) {
        let haste = Self::HASTE + (Self::HURRY - Self::HASTE) * self.hurry();
        self.age += elapsed;
        self.offset += self.slope * elapsed;
        let error = offset - self.offset;
        if error.abs() > Self::JUMP {
            self.offset = offset;
            return;
        }
        self.offset += 2.0 * haste * elapsed * error;
        let slope = self.slope + haste * haste * elapsed * error;
        self.slope = slope.clamp(-FASTEST, FASTEST);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quell::synth::{rms, speech_like, white_noise, Rng};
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
        /// When a callback takes place that should at this time.
        late: [fn(f64) -> f64; 2],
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
                late: [|time| time; 2],
                end: f64::INFINITY,
            }
        }

        /// Run for `seconds` with a tone of 1 kHz. `see` gets the time, the pipe and every block
        /// that comes out of it.
        fn run(&self, seconds: f64, see: impl FnMut(f64, Gauge, &[f32])) {
            let rate = self.rates[0] as u64;
            let tone = |i: u64| {
                let turns = (i * 1000 % rate) as f64 / rate as f64;
                (0.5 * (2.0 * PI * turns).sin()) as f32
            };
            self.play(seconds, (0u64..).map(tone), see);
        }

        /// The same with any other sound.
        fn play(
            &self,
            seconds: f64,
            mut sound: impl Iterator<Item = f32>,
            mut see: impl FnMut(f64, Gauge, &[f32]),
        ) {
            let mut rng = Rng::new(7);
            let recorded = Arc::new(Progress::default());
            let (mut inflow, mut outflow) = pipe(self.rates[0], self.rates[1], recorded.clone());
            let watch = inflow.watch();
            let frame = self.rates[0] as usize / 100;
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
                next[side] = self.late[side](next[side]).max(now);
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
                waiting.extend(sound.by_ref().take(self.blocks[0]));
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
            ([16_000, 48_000], [1600, 480], 0.106),
            ([48_000, 48_000], [4096, 4096], 0.101),
            ([48_000, 48_000], [480, 16_384], 0.021),
            ([48_000, 48_000], [8192, 8192], 0.187),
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
            // Twice the longest block is what it takes to know a device.
            let long = blocks[0] as f64 / rates[0] as f64 + blocks[1] as f64 / rates[1] as f64;
            assert!(
                sound.is_some_and(|at| at < 0.25 + 2.0 * long),
                "the first sound comes at {sound:?} s"
            );
            assert!(worst < 3e-5, "a jolt of {worst}");
            assert_eq!(end.gaps, 0);
            assert!(end.delay < longest, "{}", end.delay);
        }
    }

    #[test]
    fn clocks_that_are_far_apart_are_followed() {
        for apart in [-0.003, -0.001_5, 0.001_5, 0.003] {
            let mut rig = Rig::new([48_000, 48_000], [480, 480]);
            rig.clocks[0] = 1.0 + apart;
            rig.jitter = 0.001;
            let (mut longest, mut end) = (0.0f64, Gauge::default());
            rig.run(120.0, |now, gauge, _| {
                if now > 30.0 {
                    longest = longest.max(gauge.delay);
                }
                end = gauge;
            });
            println!("{apart}: up to {longest:.4} s, {end:?}");
            assert_eq!(end.gaps, 0, "{apart}");
            assert!(longest < 0.022, "{apart}: a delay of {longest} s");
            assert!((end.drift - apart).abs() < 5e-5, "{apart}: {}", end.drift);
        }
    }

    #[test]
    fn sound_can_be_held_back_and_no_longer() {
        let recorded = Arc::new(Progress::default());
        let (mut inflow, mut outflow) = pipe(48_000, 48_000, recorded.clone());
        let watch = inflow.watch();
        let mut rng = Rng::new(3);
        let mut delays = Vec::new();
        for block in 0..6_000 {
            let now = 0.01 * (block + 1) as f64 + 0.001 * rng.uniform() as f64;
            // By four blocks at once, the most there is, and later by none again.
            let held = 0.04 * (2_000..4_000).contains(&block) as u8 as f64;
            recorded.advance(now, 480, 48_000);
            inflow.push(now, 0.01 * block as f64 - held, &[0.1; 480]);
            outflow.fill(now + 0.005, &mut [0.0; 480]);
            if block % 1_000 == 999 {
                delays.push(watch.gauge().delay);
            }
        }
        println!("{delays:.4?}, {:?}", watch.gauge());
        // Nothing breaks off or is left out, for what waits in the pipe stays as much as it was.
        assert_eq!(watch.gauge().gaps, 0);
        for (from, to, more) in [(1, 2, 0.04), (3, 4, -0.04)] {
            assert!(
                (delays[to] - delays[from] - more).abs() < 0.002,
                "{delays:?}"
            );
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
            (6_000..10_000).contains(&silence),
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
    fn what_was_said_before_a_standstill_is_not_heard_long_after_it() {
        // What is recorded tells when, since it rises all the time.
        let sound = |frame: u64| 0.1 + 0.01 * (frame as f64 / 48_000.0) as f32;
        for (who, stands, length) in [
            ("the output", [false, true], 0.3),
            ("the output", [false, true], 3.0),
            ("everything", [true, true], 0.15),
            ("everything", [true, true], 0.6),
        ] {
            let recorded = Arc::new(Progress::default());
            let (mut inflow, mut outflow) = pipe(48_000, 48_000, recorded.clone());
            let watch = inflow.watch();
            let (begin, mut frames, mut old, mut out) = (5.0, 0u64, 0.0, [0.0; 480]);
            for step in 0..1_000 {
                let now = 0.01 * step as f64;
                let still = (begin..begin + length).contains(&now);
                // What a device has recorded meanwhile comes all at once.
                while !(still && stands[0]) && (frames + 480) as f64 / 48_000.0 <= now + 1e-9 {
                    let block: Vec<f32> = (frames..frames + 480).map(sound).collect();
                    recorded.advance(now, 480, 48_000);
                    inflow.push(now, frames as f64 / 48_000.0, &block);
                    frames += 480;
                }
                if still && stands[1] {
                    continue;
                }
                outflow.fill(now + 0.005, &mut out);
                let played = (out[479] as f64 - 0.1) / 0.01;
                // For a while a device that has been late is given some time.
                let usual = if stands[0] { LONGEST + 0.02 } else { 0.03 };
                if now >= begin + length && now - played > usual {
                    old = now - begin - length;
                }
            }
            println!(
                "{who} stood still for {length} s: old sound for {old:.2} s, {:?}",
                watch.gauge()
            );
            assert!(old < 0.08, "old sound for {old} s");
            assert!(watch.gauge().delay < if stands[0] { LONGEST + 0.02 } else { 0.02 });
        }
    }

    #[test]
    fn an_output_that_was_only_late_loses_nothing() {
        // It asks for everything that it has missed as soon as it can.
        let mut rig = Rig::new([48_000, 48_000], [480, 480]);
        rig.late[1] = |time| match (5.0..5.09).contains(&time) {
            true => 5.09,
            false => time,
        };
        let mut rough = rig.roughness();
        let (mut worst, mut end) = (0.0f32, Gauge::default());
        rig.run(12.0, |now, gauge, block| {
            let rough = rough(block);
            if now > 1.0 {
                worst = worst.max(rough);
            }
            end = gauge;
        });
        println!("{worst:.1e}, {end:?}");
        assert!(worst < 3e-5, "a jolt of {worst}");
        assert_eq!(end.gaps, 0);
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
    fn a_hold_up_every_minute_tears_a_hole_only_once() {
        let mut rig = Rig::new([48_000, 48_000], [480, 480]);
        rig.jitter = 0.000_5;
        // The computer is busy for 30 ms, for the first time soon after the beginning.
        rig.late[0] = |time| match (time - 5.0).rem_euclid(60.0) {
            since if since < 0.03 => time - since + 0.03,
            _ => time,
        };
        let mut rough = rig.roughness();
        let (mut worst, mut end) = (0.0f32, Gauge::default());
        rig.run(900.0, |now, gauge, block| {
            let rough = rough(block);
            if now > 6.0 {
                worst = worst.max(rough);
            }
            end = gauge;
        });
        println!("{worst:.1e}, {end:?}");
        assert_eq!(end.gaps, 1);
        assert!(worst < 3e-5, "a jolt of {worst}");
        assert!(end.delay < 0.045, "{}", end.delay);
    }

    #[test]
    fn nothing_is_left_out_after_a_hold_up() {
        for side in 0..2 {
            let mut rig = Rig::new([48_000, 48_000], [480, 480]);
            if side == 0 {
                rig.late[0] = |time| match (10.0..10.06).contains(&time) {
                    true => 10.06,
                    false => time,
                };
            } else {
                // An output that is held up plays silence, and the time for that is lost.
                rig.alive[1] = |now| !(10.0..10.08).contains(&now);
            }
            let mut rough = rig.roughness();
            let (mut worst, mut longest, mut end) = (0.0f32, 0.0f64, Gauge::default());
            rig.run(240.0, |now, gauge, block| {
                let rough = rough(block);
                if now > 10.2 {
                    worst = worst.max(rough);
                    longest = longest.max(gauge.delay);
                }
                end = gauge;
            });
            println!("{worst:.1e}, up to {longest:.4} s, {end:?}");
            assert_eq!(end.gaps, 1 - side);
            assert!(longest > 0.06, "{longest}");
            // Later the delay gets as short again as it was, but nobody hears that.
            assert!(worst < 3e-5, "a jolt of {worst}");
            assert!(end.delay < 0.016, "{}", end.delay);
        }
    }

    /// The steepest step from one sample to the next.
    fn steepest(sound: &[f32]) -> f32 {
        let steps = sound.windows(2).map(|pair| (pair[1] - pair[0]).abs());
        steps.fold(0.0, f32::max)
    }

    #[test]
    fn a_hole_is_filled_with_the_end_of_the_sound_and_does_not_click() {
        const COUNT: usize = 4 * 48_000;
        let chord = |i: usize| {
            let part = |hz: f64| (2.0 * PI * hz * i as f64 / 48_000.0).sin();
            0.15 * (part(220.0) + part(277.2) + part(329.6)) as f32
        };
        for (what, sound) in [
            ("a voice", speech_like(&mut Rng::new(3), 48_000, COUNT)),
            ("noise", white_noise(&mut Rng::new(4), COUNT, 0.05)),
            ("music", (0..COUNT).map(chord).collect()),
            ("silence", vec![0.0; COUNT]),
        ] {
            let mut rig = Rig::new([48_000, 48_000], [480, 480]);
            rig.late[0] = |time| match (2.0..2.15).contains(&time) {
                true => 2.15,
                false => time,
            };
            let (mut heard, mut hole) = (Vec::new(), 0);
            rig.play(3.9, sound.iter().copied(), |_, gauge, block| {
                heard.extend_from_slice(block);
                if gauge.gaps == 0 {
                    hole = heard.len();
                }
            });
            // It begins somewhere in the next block, and has to be silent after 50 ms.
            let [before, filled] = [hole - 480, hole + 480].map(|at| rms(&heard[at..][..480]));
            let silent = hole + 480 + 2_400;
            let steps = [&heard[hole - 2_400..hole], &heard[hole..silent]].map(steepest);
            let all = [&sound, &heard].map(|sound| steepest(sound));
            println!("{what}: level {before:.4}, then {filled:.4}, steps {steps:.4?}, {all:.4?}");
            assert!(what == "silence" || before > 0.03, "{what} is not there");
            assert!((0.5 * before..=1.2 * before).contains(&filled), "{what}");
            assert_eq!(heard[silent..][..2_400], [0.0; 2_400], "{what} goes on");
            assert!(steps[1] <= 1.3 * steps[0], "{what} clicks: {steps:?}");
            assert!(all[1] <= 1.3 * all[0], "{what} clicks: {all:?}");
        }
    }

    #[test]
    fn a_tone_goes_on_in_a_hole_at_every_rate() {
        for rate in [8_000, 16_000, 44_100, 48_000, 96_000, 192_000] {
            let mut rig = Rig::new([48_000, rate], [480, rate as usize / 100]);
            rig.late[0] = |time| match (2.0..2.15).contains(&time) {
                true => 2.15,
                false => time,
            };
            let mut rough = rig.roughness();
            let (mut worst, mut torn) = (0.0f32, f64::INFINITY);
            rig.run(4.0, |now, gauge, block| {
                let rough = rough(block);
                if gauge.gaps > 0 {
                    torn = torn.min(now);
                }
                // Nobody can tell where it begins.
                if now > 1.0 && now < torn + 0.005 {
                    worst = worst.max(rough);
                }
            });
            println!("{rate} Hz: {worst:.1e}, torn at {torn:.3} s");
            assert!(torn < 2.1);
            assert!(worst < 0.01, "{rate} Hz: a jolt of {worst}");
        }
    }

    #[test]
    fn nothing_is_made_up_when_a_call_ends() {
        // It ends on purpose, while something waits in the pipe and while it is filling a hole.
        for (end, hole) in [(1.9, false), (2.03, true)] {
            let mut rig = Rig::new([48_000, 48_000], [480, 480]);
            rig.end = end;
            rig.late[0] = |time| match (2.0..2.15).contains(&time) {
                true => 2.15,
                false => time,
            };
            let (mut before, mut after, mut gaps) = (0.0, 0, 0);
            rig.run(4.0, |now, gauge, block| {
                let sound = block.iter().filter(|&&sample| sample != 0.0).count();
                match now < end {
                    true => before = rms(block),
                    false => after += sound,
                }
                gaps = gauge.gaps;
            });
            assert_eq!(gaps, hole as u32);
            assert!(before > 0.1, "{before}");
            assert!(after <= (FADE * 48_000.0) as usize + 1, "{after}");
        }
        // The microphone ends, and the output not yet.
        let recorded = Arc::new(Progress::default());
        let (inflow, mut outflow) = pipe(48_000, 48_000, recorded.clone());
        let mut inflow = Some(inflow);
        let mut softer = 0;
        for block in 0..300 {
            let now = 0.01 * (block + 1) as f64;
            if block == 200 {
                inflow = None;
            }
            if let Some(inflow) = &mut inflow {
                recorded.advance(now, 480, 48_000);
                inflow.push(now, 0.01 * block as f64, &[0.1; 480]);
            }
            let mut out = [0.0; 480];
            outflow.fill(now + 0.005, &mut out);
            if inflow.is_none() {
                softer += out.iter().filter(|&s| (1e-9..0.099).contains(s)).count();
            }
        }
        assert!(
            (1..=(FADE * 48_000.0) as usize + 1).contains(&softer),
            "{softer}"
        );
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
