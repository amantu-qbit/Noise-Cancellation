//! The thread that all sound of a microphone passes through.
//!
//! It is woken by the callback of the microphone, works on whole frames of 10 ms, and hands the
//! result to the pipes that lead to the outputs. While it runs it neither allocates nor frees
//! memory nor waits for a lock: whatever it needs is made elsewhere and handed over ready to use,
//! and whatever it no longer needs is handed back.

use crate::clean::Cleaner;
use crate::clock;
use crate::meter::{meter, Meter, Pictures};
use crate::mix::Mixer;
use crate::number::Number;
use crate::pipe::{pipe, Inflow, Outflow};
use crate::priority;
use crate::resample::{Resampler, LIVE};
use crate::ring::Writer;
use crate::sound::{Alarm, Recorded};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Seconds of a frame.
const FRAME: f64 = 0.01;
/// The rate at which the engine works if it does not take that of the microphone.
const FALLBACK: u32 = 48_000;
/// Frames for which a new cleaner listens in before it takes over.
const LISTEN: usize = 100;
/// Frames in which it takes over.
const BLEND: usize = 5;
/// Seconds after which it has taken over for certain.
pub const HANDOVER: f64 = (LISTEN + BLEND) as f64 * FRAME + 0.1;
/// Parts that can be on their way to the worker.
const PARTS: usize = 16;

/// The rate at which the sound of a microphone at `rate` is cleaned.
pub fn engine_rate(rate: u32) -> u32 {
    if quell::is_supported_sample_rate(rate) {
        rate
    } else {
        FALLBACK
    }
}

/// What the worker works with and can be given anew while it runs.
pub enum Part {
    /// The way to an output.
    Outlet(Outlet, Option<Box<Inflow>>),
    Speakers(Option<Box<Speakers>>),
    Cleaner(Option<Box<Cleaner>>),
    /// Where the sound before and after goes, side by side, for the trial.
    Recorder(Option<Box<Writer>>),
}

/// Where clean sound can go, at the same time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outlet {
    /// To the other apps, or to the output that was chosen instead.
    Main,
    /// To the ears of the person.
    Listening,
}

/// The worker, as seen by whoever gives it work. It ends when this is dropped.
pub struct Worker {
    parts: SyncSender<Part>,
    spent: Receiver<Part>,
    controls: Arc<Controls>,
    pictures: Pictures,
    alarm: Alarm,
    thread: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Controls {
    limit_db: Number,
    raw: AtomicBool,
    watched: AtomicBool,
    stop: AtomicBool,
    /// The part of the time that the work takes.
    load: Number,
}

impl Worker {
    /// Begin to work on what `recorded` holds. `alarm` is what its callback rings.
    pub fn start(recorded: Recorded, alarm: Alarm, cleaner: Cleaner, limit_db: f32) -> Self {
        let (parts, incoming) = sync_channel(PARTS);
        let (outgoing, spent) = sync_channel(4 * PARTS);
        let controls = Arc::new(Controls::default());
        controls.limit_db.set(limit_db as f64);
        let (mut core, pictures) =
            Core::new(recorded, cleaner, controls.clone(), incoming, outgoing);
        let shared = controls.clone();
        let thread = thread::Builder::new()
            .name("quell work".into())
            .spawn(move || {
                priority::raise();
                let mut load = 0.0;
                while !shared.stop.load(Relaxed) {
                    let begun = clock::now();
                    let frames = core.work(begun);
                    if frames > 0 {
                        let taken = (clock::now() - begun) / (frames as f64 * FRAME);
                        load += 0.01 * (taken - load);
                        shared.load.set(load);
                    }
                    thread::park_timeout(Duration::from_millis(50));
                }
            });
        let thread = thread.expect("the system has room for a thread");
        let _ = alarm.set(thread.thread().clone());
        Self {
            parts,
            spent,
            controls,
            pictures,
            alarm,
            thread: Some(thread),
        }
    }

    /// Hand over a part. The one that it replaces is freed here, sooner or later.
    pub fn give(&self, part: Part) {
        self.tidy();
        // Fails only if the worker has died, which shows elsewhere.
        let _ = self.parts.send(part);
        if let Some(thread) = self.alarm.get() {
            thread.unpark();
        }
    }

    /// Free what the worker no longer needs.
    pub fn tidy(&self) {
        while self.spent.try_recv().is_ok() {}
    }

    pub fn set_limit(&self, limit_db: f32) {
        self.controls.limit_db.set(limit_db as f64);
    }

    /// Whether others get the sound as it was recorded, instead of the clean sound.
    pub fn set_raw(&self, raw: bool) {
        self.controls.raw.store(raw, Relaxed);
    }

    /// Whether anybody looks at the pictures. If not, none are drawn.
    pub fn set_watched(&self, watched: bool) {
        self.controls.watched.store(watched, Relaxed);
    }

    pub fn pictures(&mut self) -> &mut Pictures {
        &mut self.pictures
    }

    /// The part of the time that the work takes, from 0 to 1.
    pub fn load(&self) -> f64 {
        self.controls.load.get()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.controls.stop.store(true, Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

/// The work itself, without the thread.
struct Core {
    recorded: Recorded,
    /// Frames of the device that are read at a time, about 10 ms, and room for them.
    block: usize,
    raw: Vec<f32>,
    mono: Vec<f32>,
    mixer: Mixer,
    converter: Option<Resampler>,
    /// Sound at the rate of the engine that waits until a frame is full.
    waiting: Vec<f32>,
    frame: usize,
    frames: u64,
    cleaner: Box<Cleaner>,
    /// A cleaner that listens in, and for how many frames it has.
    next: Option<(Box<Cleaner>, usize)>,
    outlets: [Option<Box<Inflow>>; 2],
    speakers: Option<Box<Speakers>>,
    recorder: Option<Box<Writer>>,
    speaker: Vec<f32>,
    clean: Vec<f32>,
    other: Vec<f32>,
    /// What was recorded last, to pass it on as late as the clean sound, and how much of the
    /// sound that goes to others is clean, from 0 to 1.
    past: Vec<f32>,
    share: f32,
    main: Vec<f32>,
    meter: Meter,
    controls: Arc<Controls>,
    parts: Receiver<Part>,
    spent: SyncSender<Part>,
}

impl Core {
    fn new(
        recorded: Recorded,
        cleaner: Cleaner,
        controls: Arc<Controls>,
        parts: Receiver<Part>,
        spent: SyncSender<Part>,
    ) -> (Self, Pictures) {
        let device = recorded.format;
        let rate = engine_rate(device.rate);
        let frame = rate as usize / 100;
        let block = device.rate as usize / 100;
        // The model with the longest delay sets how far back anybody has to look.
        let latency = quell::Model::ALL
            .iter()
            .map(|model| model.latency_frames())
            .max();
        let latency = latency.unwrap_or(0) * frame;
        let (meter, pictures) = meter(rate, latency);
        let converts = rate != device.rate;
        let core = Self {
            block,
            raw: vec![0.0; block * device.channels],
            mono: vec![0.0; block],
            mixer: Mixer::new(device.channels),
            converter: converts.then(|| Resampler::new(device.rate, rate, LIVE)),
            waiting: Vec::with_capacity(4 * frame),
            frame,
            frames: 0,
            cleaner: Box::new(cleaner),
            next: None,
            outlets: [None, None],
            speakers: None,
            recorder: None,
            speaker: vec![0.0; frame],
            clean: vec![0.0; frame],
            other: vec![0.0; frame],
            past: vec![0.0; latency + frame],
            share: 1.0,
            main: vec![0.0; frame],
            meter,
            controls,
            parts,
            spent,
            recorded,
        };
        (core, pictures)
    }

    /// Work on everything that has arrived by `now`, and return how many frames that was.
    fn work(&mut self, now: f64) -> usize {
        while let Ok(part) = self.parts.try_recv() {
            self.accept(part);
        }
        if let Some(speakers) = &mut self.speakers {
            speakers.collect(now);
        }
        let mut frames = 0;
        while self.gather() {
            self.process(now);
            self.waiting.drain(..self.frame);
            frames += 1;
        }
        frames
    }

    fn accept(&mut self, part: Part) {
        let old = match part {
            Part::Outlet(outlet, new) => Part::Outlet(
                outlet,
                std::mem::replace(&mut self.outlets[outlet as usize], new),
            ),
            Part::Speakers(new) => Part::Speakers(std::mem::replace(&mut self.speakers, new)),
            Part::Recorder(new) => Part::Recorder(std::mem::replace(&mut self.recorder, new)),
            Part::Cleaner(new) => {
                let new = new.map(|cleaner| (cleaner, 0));
                Part::Cleaner(std::mem::replace(&mut self.next, new).map(|(cleaner, _)| cleaner))
            }
        };
        self.hand_back(old);
    }

    fn hand_back(&self, part: Part) {
        // There is always room: the other side frees what is there before it sends anything new.
        let _ = self.spent.try_send(part);
    }

    /// Fill `waiting` with at least a frame, if enough has arrived.
    fn gather(&mut self) -> bool {
        while self.waiting.len() < self.frame {
            if self.recorded.ring.len() < self.block {
                return false;
            }
            self.recorded.ring.read(&mut self.raw);
            self.mixer.mix(&self.raw, &mut self.mono);
            match &mut self.converter {
                Some(converter) => converter.convert(&self.mono, |s| self.waiting.push(s)),
                None => self.waiting.extend_from_slice(&self.mono),
            }
        }
        true
    }

    /// Clean the frame at the front of `waiting` and pass it on.
    fn process(&mut self, now: f64) {
        let microphone = &self.waiting[..self.frame];
        let at = self.frames as f64 * FRAME;
        self.frames += 1;
        match &mut self.speakers {
            // The moment at which the frame was complete, without the jitter of the callbacks.
            Some(speakers) => {
                let complete = self.recorded.progress.anchor() + at + FRAME;
                speakers.take(complete, &mut self.speaker);
            }
            None => self.speaker.fill(0.0),
        }
        self.cleaner.set_limit(self.controls.limit_db.get() as f32);
        let speech = self
            .cleaner
            .process_pair(microphone, &self.speaker, &mut self.clean);
        if let Some((next, listened)) = &mut self.next {
            next.set_limit(self.controls.limit_db.get() as f32);
            next.process_pair(microphone, &self.speaker, &mut self.other);
            *listened += 1;
            if *listened > LISTEN {
                let ramp = 1.0 / (BLEND * self.frame) as f32;
                let begun = ((*listened - LISTEN - 1) * self.frame) as f32;
                for (i, (clean, other)) in self.clean.iter_mut().zip(&self.other).enumerate() {
                    *clean += (other - *clean) * ramp * (begun + i as f32);
                }
            }
        }
        if self
            .next
            .as_ref()
            .is_some_and(|(_, listened)| *listened == LISTEN + BLEND)
        {
            if let Some((next, _)) = self.next.take() {
                let old = std::mem::replace(&mut self.cleaner, next);
                self.hand_back(Part::Cleaner(Some(old)));
            }
        }

        self.blend();
        let [main, listening] = &mut self.outlets;
        for (outlet, sound) in [(main, &self.main), (listening, &self.clean)] {
            if let Some(outlet) = outlet {
                outlet.push(now, at, sound);
            }
        }
        let microphone = &self.waiting[..self.frame];
        if let Some(recorder) = &mut self.recorder {
            let sides = [microphone, &self.clean];
            recorder.write_with(self.frame, |i, side| sides[side][i]);
        }
        if self.controls.watched.load(Relaxed) {
            self.meter
                .take(microphone, &self.clean, self.cleaner.latency(), speech);
        }
    }

    /// Put together what others get: the clean sound or the recorded one, or something in between
    /// for a moment when the person has switched.
    fn blend(&mut self) {
        let end = self.past.len() - self.frame;
        self.past.copy_within(self.frame.., 0);
        self.past[end..].copy_from_slice(&self.waiting[..self.frame]);
        self.main.copy_from_slice(&self.clean);
        let wanted = if self.controls.raw.load(Relaxed) {
            0.0
        } else {
            1.0
        };
        if [self.share, wanted] == [1.0; 2] {
            return;
        }
        let step = 1.0 / (BLEND * self.frame) as f32;
        for (main, raw) in self.main.iter_mut().zip(&self.past) {
            self.share += (wanted - self.share).clamp(-step, step);
            *main = raw + self.share * (*main - raw);
        }
    }
}

/// What the loudspeakers play, brought to the rate and the clock of the microphone.
///
/// A sound is in the frames of the loudspeakers a constant time later than it was recorded from
/// them: the length of a block, and what the jitter requires. Its echo is in the frames of the
/// microphone later still, by the time that it takes through the loudspeakers and the room.
pub struct Speakers {
    recorded: Recorded,
    raw: Vec<f32>,
    mono: Vec<f32>,
    frames: u64,
    inflow: Inflow,
    outflow: Outflow,
}

impl Speakers {
    /// Prepare `recorded` for a microphone at `rate`, the rate at which its sound is cleaned.
    pub fn new(recorded: Recorded, rate: u32) -> Self {
        let block = recorded.format.rate as usize / 100;
        let (inflow, outflow) = pipe(recorded.format.rate, rate, recorded.progress.clone());
        Self {
            raw: vec![0.0; block * recorded.format.channels],
            mono: Vec::with_capacity(block),
            frames: 0,
            inflow,
            outflow,
            recorded,
        }
    }

    /// Fetch what has been recorded by `now`.
    fn collect(&mut self, now: f64) {
        let Recorded { ring, format, .. } = &mut self.recorded;
        loop {
            let frames = ring.read(&mut self.raw);
            if frames == 0 {
                return;
            }
            // The room hears the sum of the loudspeakers.
            let share = 1.0 / format.channels as f32;
            let recorded = self.raw[..frames * format.channels].chunks_exact(format.channels);
            self.mono.clear();
            self.mono
                .extend(recorded.map(|frame| share * frame.iter().sum::<f32>()));
            self.inflow
                .push(now, self.frames as f64 / format.rate as f64, &self.mono);
            self.frames += frames as u64;
        }
    }

    /// Fill `frame` with what belongs to the frame of the microphone that was complete at `now`.
    fn take(&mut self, now: f64, frame: &mut [f32]) {
        self.outflow.fill(now, frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound::{capture, Capture, Format};
    use crate::state::Model;
    use quell::synth::{mix_at_snr, rms, speech_like, white_noise, Rng};

    /// A worker without a thread, for simulated time.
    struct Bench {
        core: Core,
        capture: Capture,
        parts: SyncSender<Part>,
        pictures: Pictures,
        controls: Arc<Controls>,
        format: Format,
        blocks: u64,
    }

    impl Bench {
        fn new(rate: u32, channels: usize, model: Model) -> Self {
            let format = Format { rate, channels };
            let (capture, recorded) = capture(format, Alarm::default());
            let (parts, incoming) = sync_channel(PARTS);
            let (outgoing, _) = sync_channel(PARTS);
            let controls = Arc::new(Controls::default());
            controls.limit_db.set(60.0);
            let cleaner = Cleaner::new(engine_rate(rate), model, 60.0).unwrap();
            let (core, pictures) =
                Core::new(recorded, cleaner, controls.clone(), incoming, outgoing);
            Self {
                core,
                capture,
                parts,
                pictures,
                controls,
                format,
                blocks: 0,
            }
        }

        /// Record what `sound` holds on every channel in blocks of 10 ms, and collect the clean
        /// sound.
        fn clean(&mut self, sound: &[f32]) -> Vec<f32> {
            let (writer, mut reader) = crate::ring::ring(self.core.frame * 8, 2);
            self.parts
                .send(Part::Recorder(Some(Box::new(writer))))
                .unwrap();
            let mut clean = Vec::new();
            for block in sound.chunks_exact(self.format.rate as usize / 100) {
                self.blocks += 1;
                let now = self.blocks as f64 * 0.01;
                let channels = self.format.channels;
                let frames: Vec<f32> = block.iter().flat_map(|s| vec![*s; channels]).collect();
                self.capture.take(now, frames.into_iter());
                self.core.work(now);
                let mut both = [0.0; 2];
                while reader.read(&mut both) == 1 {
                    clean.push(both[1]);
                }
            }
            clean
        }
    }

    fn noisy(rate: u32, seconds: usize) -> [Vec<f32>; 2] {
        let count = seconds * rate as usize;
        let voice = speech_like(&mut Rng::new(1), rate, count);
        let noise = white_noise(&mut Rng::new(2), count, 0.02);
        let both = mix_at_snr(&voice, &noise, 5.0);
        [voice, both]
    }

    #[test]
    fn noise_is_removed_at_every_rate_a_microphone_may_have() {
        for (rate, channels) in [
            (48_000, 1),
            (44_100, 2),
            (16_000, 1),
            (96_000, 2),
            (22_050, 1),
        ] {
            let mut bench = Bench::new(rate, channels, Model::Neural);
            let count = 6 * rate as usize;
            let noise = white_noise(&mut Rng::new(2), count, 0.02);
            let clean = bench.clean(&noise);
            let expected = 6 * engine_rate(rate) as usize;
            assert!(
                expected - clean.len() < expected / 50,
                "{} of {expected}",
                clean.len()
            );
            let left = 20.0 * (rms(&clean[clean.len() / 2..]) / rms(&noise)).log10();
            assert!(
                left < -20.0,
                "{rate} Hz: the noise is only {left:.1} dB lower"
            );
        }
    }

    #[test]
    fn the_model_changes_without_a_jolt() {
        let [_, sound] = noisy(48_000, 9);
        let (first, rest) = sound.split_at(3 * 48_000);
        let mut bench = Bench::new(48_000, 1, Model::Neural);
        let mut clean = bench.clean(first);
        let other = Cleaner::new(48_000, Model::Statistical, 60.0).unwrap();
        bench
            .parts
            .send(Part::Cleaner(Some(Box::new(other))))
            .unwrap();
        clean.extend(bench.clean(rest));
        assert_eq!(bench.core.cleaner.latency(), 480, "the new one is in place");
        assert_eq!(clean.len(), sound.len());
        let step = |samples: &[f32]| {
            samples
                .windows(2)
                .map(|pair| (pair[1] - pair[0]).abs())
                .fold(0.0, f32::max)
        };
        let change = 3 * 48_000 + LISTEN * 480;
        let around = step(&clean[change - 480..change + 480 * (BLEND + 1)]);
        assert!(around <= step(&clean), "a step of {around}");
    }

    #[test]
    fn the_limit_takes_effect_while_running() {
        let noise = white_noise(&mut Rng::new(2), 6 * 48_000, 0.02);
        let mut bench = Bench::new(48_000, 1, Model::Neural);
        bench.clean(&noise);
        bench.controls.limit_db.set(12.0);
        let clean = bench.clean(&noise);
        let left = 20.0 * (rms(&clean[2 * 48_000..]) / rms(&noise)).log10();
        assert!((left + 12.0).abs() < 1.0, "the noise is {left:.1} dB lower");
    }

    #[test]
    fn others_can_have_the_sound_as_it_was_recorded() {
        let [_, sound] = noisy(48_000, 2);
        let mut bench = Bench::new(48_000, 1, Model::Neural);
        bench.controls.raw.store(true, Relaxed);
        let main = |bench: &mut Bench, sound: &[f32]| -> Vec<f32> {
            let mut heard = Vec::new();
            for block in sound.as_chunks::<480>().0 {
                bench.clean(block);
                heard.extend_from_slice(&bench.core.main);
            }
            heard
        };
        let (first, second) = sound.split_at(48_000);
        let mut heard = main(&mut bench, first);
        let begin = BLEND * 480;
        assert_eq!(heard[begin..], sound[begin - 960..first.len() - 960]);
        // Clean again, without a jolt.
        bench.controls.raw.store(false, Relaxed);
        heard.extend(main(&mut bench, second));
        assert_eq!(bench.core.main, bench.core.clean);
        let step = |samples: &[f32]| {
            let steps = samples.windows(2).map(|pair| (pair[1] - pair[0]).abs());
            steps.fold(0.0, f32::max)
        };
        let around = first.len() - 480..first.len() + begin + 480;
        assert!(step(&heard[around.clone()]) <= step(&sound[around.start - 960..around.end]));
    }

    #[test]
    fn pictures_are_drawn_for_whoever_looks() {
        let [_, sound] = noisy(48_000, 1);
        let mut bench = Bench::new(48_000, 1, Model::Neural);
        bench.clean(&sound);
        assert!(bench.pictures.latest().is_none());
        bench.controls.watched.store(true, Relaxed);
        bench.clean(&sound);
        let picture = bench.pictures.latest().expect("somebody looks");
        assert!(picture.input > -60.0 && picture.input < 0.0);
        assert!(
            bench.pictures.latest().is_none(),
            "every picture comes once"
        );
    }

    #[test]
    fn loudspeakers_and_microphone_stay_together() {
        // Both record a click every second, by the same wall clock but with clocks of their own.
        let rates = [48_000.0 * 1.000_15, 44_100.0 * 0.999_85];
        let mut bench = Bench::new(48_000, 1, Model::Statistical);
        let format = Format {
            rate: 44_100,
            channels: 2,
        };
        let (mut speaker, recorded) = capture(format, Alarm::default());
        bench
            .parts
            .send(Part::Speakers(Some(Box::new(Speakers::new(
                recorded, 48_000,
            )))))
            .unwrap();
        let block = [480u64, 441];
        let click = |side: usize, frame: u64| {
            let time = frame as f64 / rates[side];
            let distance = (time - time.round()) * rates[side];
            (0.5 * (-0.05 * distance * distance).exp()) as f32
        };
        let mut done = [0u64; 2];
        let mut offsets = Vec::new();
        while done[0] < 48_000 * 600 {
            let due = [0, 1].map(|side| (done[side] + block[side]) as f64 / rates[side]);
            let side = (due[1] < due[0]) as usize;
            let now = due[side];
            let frames = done[side]..done[side] + block[side];
            done[side] += block[side];
            if side == 1 {
                let samples: Vec<f32> = frames.flat_map(|frame| [click(1, frame); 2]).collect();
                speaker.take(now, samples.into_iter());
                bench.core.work(now);
                continue;
            }
            let samples: Vec<f32> = frames.map(|frame| click(0, frame)).collect();
            bench.capture.take(now, samples.iter().copied());
            bench.core.work(now);
            // Where the click is in the frame of the loudspeakers and when it was made tell how
            // much later the microphone heard the same moment.
            let heard = &bench.core.speaker;
            let peak = (0..480)
                .max_by(|&a, &b| heard[a].total_cmp(&heard[b]))
                .unwrap();
            if heard[peak] > 0.4 && (20..460).contains(&peak) {
                let time = (done[0] - 480 + peak as u64) as f64 / rates[0];
                offsets.push(time - time.round());
            }
        }
        let late = &offsets[30..];
        let range = late
            .iter()
            .fold([f64::MAX, f64::MIN], |[a, b], &x| [a.min(x), b.max(x)]);
        println!("{} clicks, later by {range:.5?} s", offsets.len());
        assert!(late.len() > 400, "{} clicks", late.len());
        assert!(range[0] > 0.0 && range[1] < 0.016, "{range:?}");
        assert!(range[1] - range[0] < 5e-4, "{range:?}");
    }
}
