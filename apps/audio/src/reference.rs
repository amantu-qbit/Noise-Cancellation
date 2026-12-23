//! What the loudspeakers play, by the time of the microphone.
//!
//! Only who knows what was played, and when, can take its echo out. For that, two streams have to
//! be laid side by side that have begun at different moments, are counted by two clocks and come in
//! blocks of different lengths, some of them late. And they have to stay where they are, to a
//! fraction of a millisecond: whenever one shifts against the other, the canceller has to learn
//! anew how the echo comes about.
//!
//! So nothing in here depends on how much sound there is or on when somebody looks. A [`Timeline`]
//! tells for either stream when it has recorded what, and a frame of the microphone gets what was
//! played a fixed time before it. What has not arrived by then, or was never recorded, is silence,
//! and what comes after it is in its place again.

use crate::resample::{Weights, LIVE};
use crate::sound::Recorded;
use crate::timeline::Timeline;

/// The time that sound may be late.
const MARGIN: f64 = 0.004;
/// The most that it is waited for longer than usual, and what is added to what it has needed.
const LONGEST: f64 = 0.06;
const SPARE: f64 = 0.002;
/// Sound is waited for longer if it has often been too late. Every time counts one, those that are
/// so many seconds apart; it has faded to a third after so many, and so much is often.
const APART: f64 = 0.05;
const FADE: f64 = 2.0;
const OFTEN: f64 = 4.0;
/// Seconds without that after which the usual time will do again.
const CALM: f64 = 60.0;
/// Seconds of sound that are kept. After a standstill the microphone asks for old sound.
const KEPT: f64 = 1.0;
/// A shift that can be spread over a frame, in seconds.
const SMOOTH: f64 = 0.001;

/// The sound of the loudspeakers, for the frames of a microphone.
pub struct Reference {
    recorded: Recorded,
    raw: Vec<f32>,
    /// The last of the sound, and how many frames were recorded before it.
    sound: Vec<f32>,
    before: u64,
    rate: f64,
    weights: Weights,
    /// Frames per sample that goes out, and the place at which the next one lies.
    step: f64,
    place: f64,
    timeline: Timeline,
    /// How long before a frame of the microphone was played what goes with it.
    delay: f64,
    /// How often sound was too late, when for the last time, and by how much at the most.
    often: f64,
    late: f64,
    most: f64,
    /// When that was last too often, if the sound is waited for longer because of it.
    busy: Option<f64>,
}

impl Reference {
    /// Prepare `recorded` for a microphone whose sound has the rate `rate`.
    pub fn new(recorded: Recorded, rate: u32) -> Self {
        let from = recorded.format.rate;
        let block = from as usize / 100;
        Self {
            raw: vec![0.0; block * recorded.format.channels],
            sound: Vec::with_capacity((2.0 * KEPT * from as f64) as usize + block),
            before: 0,
            rate: from as f64,
            weights: Weights::new(from, rate, LIVE),
            step: from as f64 / rate as f64,
            place: f64::NEG_INFINITY,
            timeline: Timeline::default(),
            delay: 0.0,
            often: 0.0,
            late: f64::NEG_INFINITY,
            most: 0.0,
            busy: None,
            recorded,
        }
    }

    /// Fetch what has arrived. Never allocates.
    pub fn collect(&mut self) {
        let channels = self.recorded.format.channels;
        // The room hears the sum of the loudspeakers.
        let share = 1.0 / channels as f32;
        loop {
            let frames = self.recorded.ring.read(&mut self.raw);
            if frames == 0 {
                break;
            }
            if self.sound.len() + frames > self.sound.capacity() {
                let old = self.sound.len() - (KEPT * self.rate) as usize;
                self.sound.drain(..old);
                self.before += old as u64;
            }
            let recorded = self.raw[..frames * channels].chunks_exact(channels);
            let mono = recorded.map(|frame| share * frame.iter().sum::<f32>());
            self.sound.extend(mono);
        }
        let progress = &self.recorded.progress;
        let in_time = self.timeline.follow(progress);
        let stalest = progress.stalest();
        if in_time {
            // So old was the end of the recording at the most before it went on.
            self.wait(stalest - self.timeline.anchor());
        }
    }

    /// Settle for how long sound is waited for, if somebody had to wait `needed` seconds.
    fn wait(&mut self, needed: f64) {
        let now = self.timeline.last();
        let reach = self.weights.reach() as f64 / self.rate;
        let usual = self.recorded.progress.period() + reach + MARGIN;
        let needed = needed + reach;
        // Nothing helps against a standstill.
        let late = needed > usual && needed < usual + LONGEST;
        if late && now - self.late > APART {
            self.often = 1.0 + self.often * (-(now - self.late) / FADE).exp();
            self.late = now;
            self.most = match self.often < 1.5 {
                true => needed,
                false => needed.max(self.most),
            };
            if self.often > OFTEN {
                self.busy = Some(now);
                self.delay = self.delay.max(self.most + SPARE);
            }
        }
        if self.busy.is_some_and(|busy| now - busy > CALM) {
            (self.busy, self.delay) = (None, usual);
        }
        self.delay = self.delay.max(usual);
    }

    /// Fill `frame` with what goes with the frame of the microphone that was complete at `now`.
    /// Never allocates.
    pub fn take(&mut self, now: f64, frame: &mut [f32]) {
        let count = frame.len() as f64;
        let end = self.timeline.place(now - self.delay) * self.rate;
        let begin = end - count * self.step;
        let last = std::mem::replace(&mut self.place, end);
        let at = |place: f64| {
            let sound = self.weights.at(&self.sound, place - self.before as f64);
            sound.unwrap_or(0.0)
        };
        if (begin - last).abs() < SMOOTH * self.rate {
            let step = (end - last) / count;
            for (i, sample) in frame.iter_mut().enumerate() {
                *sample = at(last + i as f64 * step);
            }
        } else {
            // Something has shifted. A jolt that nobody has played would be taken for an echo.
            for (i, sample) in frame.iter_mut().enumerate() {
                let [old, new] = [last, begin].map(|from| at(from + i as f64 * self.step));
                *sample = old + (new - old) * (i as f64 / count) as f32;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound::{capture, Alarm, Capture, Format};
    use quell::synth::Rng;

    /// What is played tells when, since it rises all the time. It is never silent.
    fn played(time: f64) -> f32 {
        (0.1 + 0.01 * time) as f32
    }

    /// When `sample` was played.
    fn time_of(sample: f32) -> f64 {
        (sample as f64 - 0.1) / 0.01
    }

    /// A device that records, in simulated time.
    struct Device {
        capture: Capture,
        format: Format,
        /// Frames per second that its clock really makes.
        rate: f64,
        block: usize,
        /// So many blocks come at the same moment, up to so many seconds too late.
        burst: u64,
        jitter: f64,
        rng: Rng,
        /// When it does not record, and when its callback is not called, although it does.
        pauses: Vec<[f64; 2]>,
        standstills: Vec<[f64; 2]>,
        blocks: u64,
        /// When the next block comes.
        due: f64,
    }

    impl Device {
        fn new(rate: u32, ppm: f64, block: usize, seed: u64) -> (Self, Recorded) {
            let format = Format { rate, channels: 2 };
            let (capture, recorded) = capture(format, Alarm::default());
            let device = Self {
                capture,
                format,
                rate: rate as f64 * (1.0 + 1e-6 * ppm),
                block,
                burst: 1,
                jitter: 0.0,
                rng: Rng::new(seed),
                pauses: Vec::new(),
                standstills: Vec::new(),
                blocks: 0,
                due: 0.0,
            };
            (device, recorded)
        }

        /// When the frame with this number was recorded.
        fn time(&self, frame: f64) -> f64 {
            let time = frame / self.rate;
            self.pauses.iter().fold(
                time,
                |time, [from, to]| {
                    if time < *from {
                        time
                    } else {
                        time + to - from
                    }
                },
            )
        }

        /// Settle when the next block comes.
        fn plan(&mut self) {
            let blocks = (self.blocks / self.burst + 1) * self.burst;
            let end = self.time((blocks * self.block as u64) as f64 - 1e-6);
            let end = end + self.jitter * self.rng.uniform() as f64;
            let heard = self.standstills.iter().fold(end, |end, [from, to]| {
                if (*from..*to).contains(&end) {
                    *to
                } else {
                    end
                }
            });
            self.due = heard.max(self.due);
        }

        fn deliver(&mut self) {
            let first = self.blocks * self.block as u64;
            let samples: Vec<f32> = (0..self.block * self.format.channels)
                .map(|i| played(self.time((first + (i / self.format.channels) as u64) as f64)))
                .collect();
            self.capture.take(self.due, samples.into_iter());
            self.blocks += 1;
            self.plan();
        }
    }

    /// What the worker does with a microphone and loudspeakers.
    struct Rig {
        microphone: Device,
        speakers: Device,
        recorded: Recorded,
        timeline: Timeline,
        reference: Reference,
        frames: u64,
        /// When the frames of the microphone were recorded, and the least and the most that the
        /// reference was late in them, unless some of it was missing.
        late: Vec<(f64, Option<[f64; 2]>)>,
    }

    impl Rig {
        fn new([microphone, speakers]: [(Device, Recorded); 2]) -> Self {
            let rate = microphone.0.format.rate;
            Self {
                microphone: microphone.0,
                speakers: speakers.0,
                recorded: microphone.1,
                timeline: Timeline::default(),
                reference: Reference::new(speakers.1, rate),
                frames: 0,
                late: Vec::new(),
            }
        }

        fn usual() -> Self {
            Self::new([
                Device::new(48_000, 100.0, 480, 1),
                Device::new(44_100, -100.0, 441, 2),
            ])
        }

        fn run(&mut self, until: f64) {
            for device in [&mut self.microphone, &mut self.speakers] {
                device.due = 0.0;
                device.plan();
            }
            while self.microphone.due.min(self.speakers.due) < until {
                if self.speakers.due < self.microphone.due {
                    self.speakers.deliver();
                } else {
                    self.microphone.deliver();
                    self.work();
                }
            }
        }

        fn work(&mut self) {
            self.timeline.follow(&self.recorded.progress);
            self.reference.collect();
            let count = self.microphone.format.rate as usize / 100;
            let mut heard = vec![0.0; 2 * count];
            let mut frame = vec![0.0; count];
            while self.recorded.ring.len() >= count {
                self.recorded.ring.read(&mut heard);
                self.frames += 1;
                let complete = self.timeline.time(self.frames as f64 * 0.01);
                self.reference.take(complete, &mut frame);
                let first = (self.frames - 1) * count as u64;
                let time = |i: usize| self.microphone.time((first + i as u64) as f64);
                let late = frame
                    .iter()
                    .enumerate()
                    .map(|(i, &sample)| time(i) - time_of(sample));
                let range = late.fold(EMPTY, |[a, b], late| [a.min(late), b.max(late)]);
                let whole = frame.iter().all(|&sample| sample > 0.05);
                self.late.push((time(count - 1), whole.then_some(range)));
            }
        }

        fn between(&self, from: f64, to: f64) -> impl Iterator<Item = Option<[f64; 2]>> + '_ {
            let frames = self.late.iter();
            frames
                .filter(move |(time, _)| (from..to).contains(time))
                .map(|(_, range)| *range)
        }

        /// The least and the most that the reference was late from `from` to `to`.
        fn late(&self, from: f64, to: f64) -> [f64; 2] {
            let whole = self.between(from, to).flatten();
            whole.fold(EMPTY, |[a, b], [least, most]| [a.min(least), b.max(most)])
        }

        /// Frames in that time for which something was missing.
        fn missing(&self, from: f64, to: f64) -> usize {
            self.between(from, to).filter(Option::is_none).count()
        }

        /// When the reference was last away from where it is in the end, or not there.
        fn right_since(&self) -> f64 {
            let [least, most] = self.late(self.late.last().unwrap().0 - 1.0, f64::INFINITY);
            assert!(most - least < 5e-4, "never still: {least:.4} to {most:.4}");
            let right = |range: &Option<[f64; 2]>| {
                range.is_some_and(|range| range[0] > least - 5e-4 && range[1] < most + 5e-4)
            };
            let last = self.late.iter().rev().find(|(_, range)| !right(range));
            last.map_or(0.0, |(time, _)| *time)
        }
    }

    const EMPTY: [f64; 2] = [f64::INFINITY, f64::NEG_INFINITY];

    #[test]
    fn two_streams_stay_together() {
        println!("microphone  loudspeakers  clocks  jitter  late from to");
        for (rates, blocks) in [
            ([48_000, 48_000], [480, 480]),
            ([48_000, 44_100], [480, 441]),
            ([44_100, 48_000], [441, 512]),
            ([16_000, 48_000], [160, 480]),
            ([48_000, 48_000], [8_192, 480]),
            ([48_000, 48_000], [480, 8_192]),
            ([48_000, 96_000], [128, 960]),
            ([48_000, 16_000], [1_024, 128]),
        ] {
            for (ppm, jitter) in [(0.0, 0.0), (150.0, 0.001), (-60.0, 0.004)] {
                let mut devices = [0, 1].map(|side| {
                    let ppm = [ppm, -ppm][side];
                    Device::new(rates[side], ppm, blocks[side], side as u64)
                });
                for (device, _) in &mut devices {
                    device.jitter = jitter;
                }
                let mut rig = Rig::new(devices);
                rig.run(60.0);
                let [least, most] = rig.late(2.0, 60.0);
                let block = blocks[1] as f64 / rates[1] as f64;
                let missing = rig.missing(0.2, 60.0);
                println!(
                    "{:6}/{:4}  {:6}/{:4}  {:4}  {:.3}  {:.5} {:.5}  missing {}",
                    rates[0],
                    blocks[0],
                    rates[1],
                    blocks[1],
                    2.0 * ppm,
                    jitter,
                    least,
                    most,
                    missing,
                );
                assert!(missing < 3, "{missing} frames lack something");
                assert!(most < block + 0.007, "late by {most}");
                assert!(most - least < 1.5e-3, "{least} to {most}");
            }
        }
    }

    /// Let something happen at different moments, and return how long after it everything was as
    /// before.
    fn after(what: &str, times: &[f64], length: f64, happens: impl Fn(&mut Rig, [f64; 2])) -> f64 {
        let mut longest = 0.0;
        for &time in times {
            let mut rig = Rig::usual();
            for device in [&mut rig.microphone, &mut rig.speakers] {
                device.jitter = 0.000_5;
            }
            happens(&mut rig, [time, time + length]);
            rig.run(time + length + 20.0);
            // At first nothing is known at all.
            let recovery = rig.right_since() - (time + length).max(0.1);
            let [least, most] = rig.late(time + length + 5.0, f64::INFINITY);
            println!(
                "{what} for {length} s at {time} s: {least:.5} to {most:.5} s late, right again \
                 after {recovery:.3} s"
            );
            assert!(least > 0.0140 && most < 0.0152, "{least} to {most}");
            longest = recovery.max(longest);
        }
        longest
    }

    /// Moments at which something may happen: soon after the beginning, and later.
    const TIMES: [f64; 6] = [0.012, 0.203, 0.704, 1.507, 3.009, 12.001];
    /// How long it may last.
    const LENGTHS: [f64; 9] = [0.012, 0.03, 0.05, 0.09, 0.11, 0.25, 0.4, 1.0, 10.0];

    #[test]
    fn late_blocks_shift_nothing() {
        for length in &LENGTHS[..7] {
            let recovery = after("late sound", &TIMES, *length, |rig, span| {
                rig.speakers.standstills.push(span);
            });
            assert!(recovery < 0.02);
            let recovery = after("late microphone", &TIMES, *length, |rig, span| {
                rig.microphone.standstills.push(span);
            });
            assert!(recovery < 0.02);
            let recovery = after("standstill", &TIMES, *length, |rig, span| {
                rig.speakers.standstills.push(span);
                rig.microphone.standstills.push(span);
            });
            assert!(recovery < 0.02);
        }
    }

    #[test]
    fn a_pause_shifts_nothing() {
        for length in LENGTHS {
            let recovery = after("nothing played", &TIMES, length, |rig, span| {
                rig.speakers.pauses.push(span);
            });
            assert!(recovery < 0.3);
            let recovery = after("lost by the microphone", &TIMES, length, |rig, span| {
                rig.microphone.pauses.push(span);
            });
            assert!(recovery < 0.3);
        }
    }

    #[test]
    fn sound_that_is_often_late_is_waited_for() {
        // Two blocks come at once.
        let mut rig = Rig::usual();
        rig.speakers.burst = 2;
        rig.run(150.0);
        let [least, most] = rig.late(1.0, 150.0);
        println!(
            "two blocks at a time: {least:.4} to {most:.4} s late, missing {} and {}",
            rig.missing(0.1, 1.0),
            rig.missing(1.0, 150.0)
        );
        assert!(least > 0.022 && most < 0.024);
        assert_eq!(rig.missing(1.0, 150.0), 0);
        // A busy computer lets it stutter for ten seconds.
        let mut rig = Rig::usual();
        for i in 0..50 {
            let time = 20.0 + 0.2 * i as f64;
            rig.speakers.standstills.push([time, time + 0.03]);
        }
        rig.run(120.0);
        let usual = rig.late(5.0, 20.0);
        let busy = rig.late(22.0, 30.0);
        let calm = rig.late(95.0, 120.0);
        println!("{usual:.4?} s late, when it stutters {busy:.4?}, long after it {calm:.4?}");
        assert_eq!(rig.missing(22.0, 120.0), 0);
        assert!(busy[1] < 0.045 && busy[1] - busy[0] < 5e-4);
        assert!((calm[0] - usual[0]).abs() < 5e-4 && (calm[1] - usual[1]).abs() < 5e-4);
    }

    #[test]
    fn a_stream_that_stops_whenever_nothing_plays_stays_in_its_place() {
        let mut rig = Rig::usual();
        for device in [&mut rig.microphone, &mut rig.speakers] {
            device.jitter = 0.000_5;
        }
        // Three of every five seconds there is something, as on Windows when somebody plays
        // short sounds.
        for i in 0..24 {
            rig.speakers
                .pauses
                .push([5.0 * i as f64 + 3.0, 5.0 * i as f64 + 5.0]);
        }
        rig.run(120.0);
        for i in 0..24 {
            let begin = 5.0 * i as f64;
            let there = rig.late(begin + 0.05, begin + 3.0);
            assert!(there[0] > 0.0140 && there[1] < 0.0152, "{there:.4?}");
            assert_eq!(rig.missing(begin + 0.05, begin + 3.0), 0);
            // Silence, and not something that was played before.
            let silent = rig.between(begin + 3.05, begin + 4.99);
            assert!(silent.flatten().next().is_none());
        }
    }
}
