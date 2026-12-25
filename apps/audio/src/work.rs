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
use crate::pipe::Inflow;
use crate::priority;
use crate::reference::Reference;
use crate::resample::{Resampler, LIVE};
use crate::ring::Writer;
use crate::sound::{Alarm, Recorded};
use crate::timeline::Timeline;
use quell::LearnedVoice;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering::Relaxed};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Seconds of a frame.
pub const FRAME: f64 = 0.01;
/// The rate at which the engine works if it does not take that of the microphone.
const FALLBACK: u32 = 48_000;
/// Frames for which a new cleaner listens in before it takes over.
const LISTEN: usize = 100;
/// Frames in which it takes over.
const BLEND: usize = 5;
/// Parts that can be on their way to the worker.
const PARTS: usize = 16;
/// Frames by which the microphone is held back at the most.
const HELD: usize = 5;
/// Before that changes it waits for a pause: for frames that are this many times softer than the
/// loudest of late. Less and less is enough for it, and after so many frames it waits no longer.
const SOFTER: f32 = 10.0;
const PATIENCE: usize = 50;
/// It does not wait while the loudspeakers are louder than this, about -50 dB, because their echo
/// would be heard for as long.
const SILENT: f32 = 0.003;
/// Frames after which nothing is left of what the person has heard of themselves.
const FORGOTTEN: u32 = 300;
/// Frames after which an echo that could not be reached is one no longer, if nobody hears of it.
const GONE: u32 = 3_000;

/// The rate at which the sound of a microphone at `rate` is cleaned.
pub fn engine_rate(rate: u32) -> u32 {
    if quell::is_supported_sample_rate(rate) {
        rate
    } else {
        FALLBACK
    }
}

/// Frames of 10 ms with a peak above this, -40 dBFS, after which it is sure that there is an echo.
/// If there were none, that would have been noticed in half the time.
const PROOF: u32 = 600;
const AUDIBLE: f32 = 0.01;
/// What [`Worker::expect_echo`] says.
const NONE: u8 = 1;
const THERE: u8 = 2;

/// Takes down what the microphone hears and what others get, side by side.
pub struct Recorder {
    pub ring: Writer,
    /// Whether it begins only when no cleaner is about to take over from another one. That would
    /// shift one side against the other, as they are not equally fast. Only the worker knows when
    /// it is done: if the computer stands still for a moment, it takes longer than usual.
    pub waits: bool,
}

/// What the worker works with and can be given anew while it runs.
pub enum Part {
    /// The way to an output.
    Outlet(Outlet, Option<Box<Inflow>>),
    Speakers(Option<Box<Speakers>>),
    Cleaner(Option<Box<Cleaner>>),
    /// Where the sound before and after goes, side by side, for the trial.
    Recorder(Option<Box<Recorder>>),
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
    voice: AtomicBool,
    only_mine: AtomicBool,
    raw: AtomicBool,
    overheard: AtomicBool,
    /// Whether an echo is to be expected from now on, or 0 if nothing is new about that.
    expected: AtomicU8,
    watched: AtomicBool,
    stop: AtomicBool,
    /// The part of the time that the work takes.
    load: Number,
    /// Frames that have been worked on.
    done: AtomicU32,
}

impl Worker {
    /// Begin to work on what `recorded` holds. `alarm` is what its callback rings. `end` is given
    /// what has been learned about the voice when the work is over.
    pub fn start(
        recorded: Recorded,
        alarm: Alarm,
        cleaner: Cleaner,
        (limit_db, voice, only_mine): (f32, bool, bool),
        end: impl FnOnce(LearnedVoice) + Send + 'static,
    ) -> Self {
        let (parts, incoming) = sync_channel(PARTS);
        let (outgoing, spent) = sync_channel(4 * PARTS);
        let controls = Arc::new(Controls::default());
        controls.limit_db.set(limit_db as f64);
        controls.voice.store(voice, Relaxed);
        controls.only_mine.store(only_mine, Relaxed);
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
                end(core.cleaner.learned());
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

    /// Whether the voice is to sound better than the microphone lets it.
    pub fn set_voice(&self, on: bool) {
        self.controls.voice.store(on, Relaxed);
    }

    /// Whether others in the room are held back while the person pauses.
    pub fn set_only_mine(&self, on: bool) {
        self.controls.only_mine.store(on, Relaxed);
    }

    /// Whether others get the sound as it was recorded, instead of the clean sound.
    pub fn set_raw(&self, raw: bool) {
        self.controls.raw.store(raw, Relaxed);
    }

    /// Whether the loudspeakers play the clean sound, so that the person hears themselves.
    pub fn set_overheard(&self, overheard: bool) {
        self.controls.overheard.store(overheard, Relaxed);
    }

    /// Say whether there may be an echo now, because the headphones were pulled out or plugged in.
    pub fn expect_echo(&self, there: bool) {
        let expected = if there { THERE } else { NONE };
        self.controls.expected.store(expected, Relaxed);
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

    /// Frames that have been worked on so far, which tells whether the microphone delivers any and
    /// the thread is alive.
    pub fn frames(&self) -> u32 {
        self.controls.done.load(Relaxed)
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
    timeline: Timeline,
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
    /// The last frames, the newest at the end, by how many of them the microphone is held back,
    /// and the frame that is worked on.
    latest: Vec<f32>,
    held: usize,
    microphone: Vec<f32>,
    /// The energy of the loudest frame of late, and for how many frames `held` has been due to
    /// change, which is forgotten in as many.
    loudest: f32,
    due: usize,
    cleaner: Box<Cleaner>,
    /// A cleaner that listens in, and for how many frames it has.
    next: Option<(Box<Cleaner>, usize)>,
    outlets: [Option<Box<Inflow>>; 2],
    speakers: Option<Box<Speakers>>,
    recorder: Option<Box<Recorder>>,
    /// Frames for which the person has not heard themselves.
    alone: u32,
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
            timeline: Timeline::default(),
            block,
            raw: vec![0.0; block * device.channels],
            mono: vec![0.0; block],
            mixer: Mixer::new(device.channels),
            converter: converts.then(|| Resampler::new(device.rate, rate, LIVE)),
            waiting: Vec::with_capacity(4 * frame),
            frame,
            frames: 0,
            latest: vec![0.0; (HELD + 1) * frame],
            held: 0,
            microphone: vec![0.0; frame],
            loudest: 0.0,
            due: 0,
            cleaner: Box::new(cleaner),
            next: None,
            outlets: [None, None],
            speakers: None,
            recorder: None,
            alone: FORGOTTEN,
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
        self.timeline.follow(&self.recorded.progress);
        if let Some(speakers) = &mut self.speakers {
            speakers.reference.collect();
        }
        let mut frames = 0;
        while self.gather() {
            self.hold_back();
            self.process(now);
            self.waiting.drain(..self.frame);
            frames += 1;
        }
        self.controls.done.fetch_add(frames as u32, Relaxed);
        frames
    }

    fn accept(&mut self, part: Part) {
        let old = match part {
            Part::Outlet(outlet, new) => Part::Outlet(
                outlet,
                std::mem::replace(&mut self.outlets[outlet as usize], new),
            ),
            Part::Speakers(new) => {
                if let Some(speakers) = &new {
                    // What has been found out about others says nothing about these.
                    let there = speakers.echo.known().there;
                    self.cleaner.expect_echo(there);
                    if let Some((next, _)) = &mut self.next {
                        next.expect_echo(there);
                    }
                }
                Part::Speakers(std::mem::replace(&mut self.speakers, new))
            }
            Part::Recorder(new) => Part::Recorder(std::mem::replace(&mut self.recorder, new)),
            Part::Cleaner(mut new) => {
                if let (Some(cleaner), Some(speakers)) = (&mut new, &self.speakers) {
                    cleaner.expect_echo(speakers.echo.known().there);
                }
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

    /// Take the frame at the front of `waiting`, or an earlier one if the loudspeakers need that.
    fn hold_back(&mut self) {
        let newest = HELD * self.frame;
        self.latest.copy_within(self.frame.., 0);
        self.latest[newest..].copy_from_slice(&self.waiting[..self.frame]);
        let back = |frames: usize| &self.latest[newest - frames * self.frame..][..self.frame];
        self.microphone.copy_from_slice(back(self.held));
        let energy = |sound: &[f32]| sound.iter().map(|x| x * x).sum::<f32>();
        // Half of it is forgotten in a third of a second.
        self.loudest = energy(back(0)).max(0.98 * self.loudest);
        let held = self.speakers.as_ref().map_or(0, |speakers| speakers.held);
        if held == self.held {
            self.due = self.due.saturating_sub(1);
            return;
        }
        // Some of the sound comes twice then, or is left out. In a pause nobody hears that.
        self.due += 1;
        let between = held.min(self.held)..=held.max(self.held);
        let loud = between
            .map(|frames| energy(back(frames)))
            .fold(0.0, f32::max);
        let softer = SOFTER - (SOFTER - 1.0) * self.due as f32 / PATIENCE as f32;
        let pause = loud * softer * softer <= self.loudest;
        let silent = energy(&self.speaker) < SILENT * SILENT * self.frame as f32;
        let echo = self.speakers.is_some() && !silent;
        if !pause && !echo && self.due < PATIENCE {
            return;
        }
        // It does not click either.
        let step = 1.0 / self.frame as f32;
        for (i, (sample, new)) in self.microphone.iter_mut().zip(back(held)).enumerate() {
            *sample += (new - *sample) * step * i as f32;
        }
        self.held = held;
    }

    /// Clean the frame and pass it on.
    fn process(&mut self, now: f64) {
        let microphone = &self.microphone;
        let at = self.frames as f64 * FRAME;
        self.frames += 1;
        // Who hears themselves later than they speak, as somebody who listens does, seems to come
        // ahead of the loudspeakers. That is no echo.
        self.alone = match self.controls.overheard.load(Relaxed) {
            true => 0,
            false => self.alone.saturating_add(1),
        };
        let alone = self.alone > FORGOTTEN;
        match &mut self.speakers {
            Some(speakers) => {
                let complete = self.timeline.time(at + FRAME);
                speakers.reference.take(complete, &mut self.speaker);
                let known = match self.controls.expected.swap(0, Relaxed) {
                    0 => None,
                    expected => Some(expected == THERE),
                };
                if let Some(there) = known {
                    speakers.echo.there.store(there, Relaxed);
                    speakers.proof = 0;
                    self.cleaner.expect_echo(there);
                    if let Some((next, _)) = &mut self.next {
                        next.expect_echo(there);
                    }
                }
                if !speakers.are_heeded(alone, &self.speaker) {
                    self.speaker.fill(0.0);
                }
            }
            None => self.speaker.fill(0.0),
        }
        let limit_db = self.controls.limit_db.get() as f32;
        let voice = self.controls.voice.load(Relaxed);
        let only_mine = self.controls.only_mine.load(Relaxed);
        self.cleaner.set_limit(limit_db);
        self.cleaner.set_voice(voice);
        self.cleaner.set_only_mine(only_mine);
        let mut info = self
            .cleaner
            .process_pair(microphone, &self.speaker, &mut self.clean);
        let speech = info.speech_probability;
        if let Some((next, listened)) = &mut self.next {
            next.set_limit(limit_db);
            next.set_voice(voice);
            next.set_only_mine(only_mine);
            if *listened + 1 == LISTEN {
                // From here on both do the same to the voice. What the new one has found out by
                // itself is less, and would be heard as a jump.
                next.recall(&self.cleaner.learned());
            }
            info = next.process_pair(microphone, &self.speaker, &mut self.other);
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

        if let Some(speakers) = &mut self.speakers {
            // While the microphone has yet to be held back for an echo, and for a moment after
            // that, the same one can be found once more. It must not count twice.
            let heed = alone && self.due == 0;
            speakers.hold(if heed { info.echo_ahead } else { 0 });
            let newest = self.next.as_ref().map_or(&self.cleaner, |(next, _)| next);
            if let Some(there) = newest.finds_echo() {
                speakers.echo.there.store(there, Relaxed);
            }
        }

        self.blend();
        let at = at - self.held as f64 * FRAME;
        let [main, listening] = &mut self.outlets;
        for (outlet, sound) in [(main, &self.main), (listening, &self.clean)] {
            if let Some(outlet) = outlet {
                outlet.push(now, at, sound);
            }
        }
        let microphone = &self.microphone;
        if let Some(recorder) = &mut self.recorder {
            recorder.waits &= self.next.is_some();
            if !recorder.waits {
                let sides = [microphone, &self.clean];
                let ring = &mut recorder.ring;
                ring.write_with(self.frame, |i, side| sides[side][i]);
            }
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
        self.past[end..].copy_from_slice(&self.microphone);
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

/// What the loudspeakers play.
///
/// A sound comes a constant time later in the frames of the [`Reference`] than it was played: the
/// length of a block, and what the jitter requires. Its echo is in the frames of the microphone
/// later still, by the time that it takes through the loudspeakers and the room. Where that time is
/// so short that the echo comes first, the microphone is held back.
pub struct Speakers {
    reference: Reference,
    /// Frames by which the microphone has to be held back.
    held: usize,
    /// Frames since an echo came so early that this does not help.
    missed: u32,
    /// Frames in which they played something while there was an echo, as far as that was known.
    proof: u32,
    echo: Arc<Echo>,
}

/// What is known about the echo of an output in a microphone. In the next call with both, nobody
/// should have to wait until it is found out anew.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Known {
    /// Whether there is one: headphones have none.
    pub there: bool,
    /// Frames by which the microphone has to be held back.
    pub held: u32,
}

/// What the worker finds out about the echo of loudspeakers, for whoever has opened them.
#[derive(Default)]
pub struct Echo {
    there: AtomicBool,
    held: AtomicU32,
    missed: AtomicBool,
}

impl Echo {
    pub fn known(&self) -> Known {
        Known {
            there: self.there.load(Relaxed),
            held: self.held(),
        }
    }

    /// Frames by which the microphone has to be held back.
    pub fn held(&self) -> u32 {
        self.held.load(Relaxed)
    }

    /// Whether the echo comes even earlier than that, so that it cannot be removed.
    pub fn is_missed(&self) -> bool {
        self.missed.load(Relaxed)
    }
}

impl Speakers {
    /// Whether what they `play` is to be told to the cleaner. If they play anything but the voice
    /// of the person, `alone`, it always is. But people listen to themselves in headphones, where
    /// their own voice sounds so much like what they say that it would soon pass for an echo, and
    /// be cut out. Only if there surely is an echo, it has to be told, or loudspeakers would howl.
    fn are_heeded(&mut self, alone: bool, play: &[f32]) -> bool {
        let there = self.echo.known().there;
        if alone {
            let loud = play.iter().any(|sample| sample.abs() > AUDIBLE);
            self.proof = match there {
                true => self.proof.saturating_add(loud as u32),
                false => 0,
            };
        }
        alone || (there && self.proof > PROOF)
    }

    /// Prepare `recorded` for a microphone at `rate`, the rate at which its sound is cleaned. The
    /// work begins with what is `known` about the echo.
    pub fn new(recorded: Recorded, rate: u32, known: Known) -> Self {
        let speakers = Self {
            reference: Reference::new(recorded, rate),
            held: HELD.min(known.held as usize),
            missed: GONE,
            proof: 0,
            echo: Arc::default(),
        };
        speakers.echo.there.store(known.there, Relaxed);
        speakers.echo.held.store(speakers.held as u32, Relaxed);
        speakers
    }

    pub fn echo(&self) -> Arc<Echo> {
        self.echo.clone()
    }

    /// The echo has come `ahead` frames before the sound that it stems from.
    fn hold(&mut self, ahead: usize) {
        let needed = self.held + ahead;
        self.missed = match needed > HELD {
            true => 0,
            false => self.missed.saturating_add(1),
        };
        self.held = needed.min(HELD);
        self.echo.held.store(self.held as u32, Relaxed);
        self.echo.missed.store(self.missed < GONE, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipe::pipe;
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
            let cleaner = Cleaner::new(engine_rate(rate), model, 60.0, false).unwrap();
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
            let recorder = Recorder {
                ring: writer,
                waits: false,
            };
            self.parts
                .send(Part::Recorder(Some(Box::new(recorder))))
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
        let other = Cleaner::new(48_000, Model::Statistical, 60.0, false).unwrap();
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
    fn a_recording_waits_until_the_model_has_changed() {
        let [_, sound] = noisy(48_000, 3);
        let mut bench = Bench::new(48_000, 1, Model::Neural);
        bench.clean(&sound);
        // Nothing is taken out, so the clean side is the other one, but later.
        bench.controls.limit_db.set(0.0);
        let other = Cleaner::new(48_000, Model::Statistical, 0.0, false).unwrap();
        let later = other.latency();
        let (ring, mut reader) = crate::ring::ring(3 * 48_000, 2);
        let recorder = Recorder { ring, waits: true };
        bench
            .parts
            .send(Part::Cleaner(Some(Box::new(other))))
            .unwrap();
        bench
            .parts
            .send(Part::Recorder(Some(Box::new(recorder))))
            .unwrap();
        for block in sound.as_chunks::<480>().0 {
            bench.blocks += 1;
            let now = bench.blocks as f64 * 0.01;
            bench.capture.take(now, block.iter().copied());
            bench.core.work(now);
        }
        let mut sides = [vec![], vec![]];
        let mut both = [0.0; 2];
        while reader.read(&mut both) == 1 {
            sides[0].push(both[0]);
            sides[1].push(both[1]);
        }
        assert!(sides[0].len() > 48_000 && sides[0].len() < sound.len() - LISTEN * 480);
        // From the first second on, in pieces: what differs is far softer than the sound.
        let [before, after] = &sides;
        let pairs = before.chunks(4_800).zip(after[later..].chunks(4_800));
        for (before, after) in pairs.filter(|(_, after)| after.len() == 4_800) {
            let apart: Vec<f32> = before.iter().zip(after).map(|(a, b)| a - b).collect();
            assert!(rms(&apart) < 0.3 * rms(before), "{}", rms(&apart));
        }
    }

    /// Somebody speaks softly into a microphone that makes the voice dull.
    fn dull(seconds: usize) -> Vec<f32> {
        let voice = speech_like(&mut Rng::new(5), 48_000, seconds * 48_000);
        let level = 0.06 / rms(&voice);
        let mut low = 0.0;
        let darken = voice.iter().map(|sample| {
            low += 0.12 * (level * sample - low);
            low
        });
        darken.collect()
    }

    /// The level of the voice in every second, in dB.
    fn levels(sound: &[f32]) -> Vec<f32> {
        let seconds = sound.as_chunks::<48_000>().0.iter();
        seconds.map(|x| 20.0 * rms(x).log10()).collect()
    }

    #[test]
    fn the_voice_is_better_only_if_the_person_wants_that() {
        let sound = dull(12);
        let mut bench = Bench::new(48_000, 1, Model::Neural);
        let plain = levels(&bench.clean(&sound));
        let mut bench = Bench::new(48_000, 1, Model::Neural);
        bench.controls.voice.store(true, Relaxed);
        let better = levels(&bench.clean(&sound));
        println!("{plain:.1?}\n{better:.1?}");
        let lifted = |i: usize| better[i] - plain[i];
        assert!((8..12).all(|i| lifted(i) > 5.0));
        // Others who get the sound as it was recorded get it like that.
        bench.controls.raw.store(true, Relaxed);
        bench.clean(&sound[..48_000]);
        let end = bench.core.past.len() - 480;
        assert_eq!(bench.core.main, bench.core.past[end - 960..][..480]);
        // Off means off, soon after.
        bench.controls.voice.store(false, Relaxed);
        let mut bare = Bench::new(48_000, 1, Model::Neural);
        bare.clean(&[&sound[..], &sound[..48_000]].concat());
        let both = [&mut bench, &mut bare].map(|bench| bench.clean(&sound[48_000..4 * 48_000]));
        assert_eq!(both[0][2 * 48_000..], both[1][2 * 48_000..]);
    }

    #[test]
    fn somebody_far_away_is_held_back_only_if_the_person_wants_that() {
        let near = speech_like(&mut Rng::new(5), 48_000, 8 * 48_000);
        let far = speech_like(&mut Rng::new(6), 48_000, 6 * 48_000);
        let far = far.iter().map(|sample| 0.05 * sample);
        let sound: Vec<f32> = near.iter().copied().chain(far).collect();
        let [without, with] = [false, true].map(|on| {
            let mut bench = Bench::new(48_000, 1, Model::Neural);
            bench.controls.only_mine.store(on, Relaxed);
            levels(&bench.clean(&sound))
        });
        println!("{without:.1?}\n{with:.1?}");
        // While the person speaks, nothing changes. What is left in a pause may go.
        let mut spoken = (0..8).filter(|i| without[*i] > -40.0);
        assert!(spoken.all(|i| (without[i] - with[i]).abs() < 0.1));
        assert!((9..14).all(|i| without[i] - with[i] > 10.0));
    }

    #[test]
    fn another_cleaner_goes_on_with_the_same_voice() {
        // Once the same one goes on, and once another one takes over, which has heard just enough to
        // be wrong about the voice.
        let sound = dull(20);
        let (first, rest) = sound.split_at(14 * 48_000);
        for (model, echo) in [(Model::Neural, true), (Model::Statistical, false)] {
            // What is done to the voice in each second, in dB.
            let lift = |change: bool| -> Vec<f32> {
                let [with, without] = [true, false].map(|voice| {
                    let mut bench = Bench::new(48_000, 1, Model::Neural);
                    bench.controls.voice.store(voice, Relaxed);
                    bench.clean(first);
                    if change {
                        let next = Cleaner::new(48_000, model, 60.0, echo).unwrap();
                        let part = Part::Cleaner(Some(Box::new(next)));
                        bench.parts.send(part).unwrap();
                    }
                    levels(&bench.clean(rest))
                });
                with.iter().zip(without).map(|(a, b)| a - b).collect()
            };
            let [same, other] = [false, true].map(lift);
            println!("{model:?}: {same:.1?}, {other:.1?}");
            for (same, other) in same.iter().zip(&other) {
                assert!((same - other).abs() < 1.5, "{same}, {other}");
            }
        }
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

    /// What is taken for granted about loudspeakers that nobody knows.
    const HEARD: Known = Known {
        there: true,
        held: 0,
    };

    /// Rates of a microphone and of loudspeakers whose clocks go wrong in opposite ways.
    const APART: [f64; 2] = [48_000.0 * 1.000_15, 44_100.0 * 0.999_85];

    /// Loudspeakers at 44.1 kHz for a microphone at 48.
    fn loudspeakers(known: Known) -> (Speakers, Capture) {
        let format = Format {
            rate: 44_100,
            channels: 2,
        };
        let (speaker, recorded) = capture(format, Alarm::default());
        (Speakers::new(recorded, 48_000, known), speaker)
    }

    impl Bench {
        /// Let the worker hear loudspeakers as well.
        fn with_speakers(model: Model, echo: bool) -> (Self, Capture) {
            let mut bench = Self::new(48_000, 1, model);
            bench.core.cleaner = Box::new(Cleaner::new(48_000, model, 60.0, echo).unwrap());
            let (speakers, speaker) = loudspeakers(HEARD);
            let part = Part::Speakers(Some(Box::new(speakers)));
            bench.parts.send(part).unwrap();
            (bench, speaker)
        }
    }

    #[test]
    fn the_echo_of_the_loudspeakers_is_removed() {
        // Somebody at the other end speaks, and the microphone hears it later, from two sides.
        const SECONDS: usize = 12;
        let voice = speech_like(&mut Rng::new(7), 48_000, (SECONDS + 1) * 48_000);
        let at = |time: f64| {
            let place = time.max(0.0) * 48_000.0;
            let here = place as usize;
            voice[here] + (voice[here + 1] - voice[here]) * place.fract() as f32
        };
        // Blocks of 10 ms, as far as they are complete at a certain time.
        let time = |side: usize, frame: usize| frame as f64 / APART[side];
        // After 2 ms the microphone hears what is known of the loudspeakers after 15.
        for (model, echo, after, least, held) in [
            (Model::Neural, false, 0.060, -1.0, 0..=0),
            (Model::Neural, true, 0.060, 40.0, 0..=0),
            (Model::Neural, true, 0.002, 40.0, 2..=3),
            (Model::Statistical, true, 0.060, 25.0, 0..=0),
            (Model::Statistical, true, 0.002, 25.0, 2..=3),
        ] {
            let heard = |time: f64| 0.3 * at(time - after) - 0.15 * at(time - after - 0.007);
            let (mut bench, mut speaker) = Bench::with_speakers(model, echo);
            let mut played = 0;
            let mut power = [0.0; 2];
            for block in 0..SECONDS * 100 {
                let now = time(0, 480 * (block + 1));
                while time(1, played + 441) <= now {
                    let samples = (0..2 * 441).map(|i| at(time(1, played + i / 2)));
                    speaker.take(time(1, played + 441), samples);
                    played += 441;
                }
                let samples = (0..480).map(|i| heard(time(0, 480 * block + i)));
                bench.capture.take(now, samples);
                assert_eq!(bench.core.work(now), 1);
                // It takes a moment to find out how the sound gets from one to the other.
                if block > SECONDS * 50 {
                    let sides = [&bench.core.microphone, &bench.core.clean];
                    for (power, side) in power.iter_mut().zip(sides) {
                        *power += rms(side).powi(2);
                    }
                }
            }
            let lower = 10.0 * (power[0] / power[1]).log10();
            let back = bench.core.held;
            println!(
                "{model:?}, to be removed: {echo}, after {after} s: {lower:.1} dB lower, \
                 held back by {back} frames"
            );
            assert!(lower > least);
            assert!(held.contains(&back));
        }
    }

    #[test]
    fn whoever_begins_knows_whether_there_is_an_echo() {
        // Somebody in headphones: the microphone hears nothing of what they play.
        let played = speech_like(&mut Rng::new(7), 48_000, 48_000);
        let noise = white_noise(&mut Rng::new(8), 48_000, 0.01);
        let (mut bench, mut speaker) = Bench::with_speakers(Model::Statistical, true);
        let mut block = 0;
        let mut run = |bench: &mut Bench, blocks: usize| -> Vec<bool> {
            let blocks = (0..blocks).map(|_| {
                let now = (block + 1) as f64 * 0.01;
                let samples = (0..2 * 441).map(|i| played[(block * 441 + i / 2) % 48_000]);
                speaker.take(now, samples);
                bench
                    .capture
                    .take(now, noise[block % 100 * 480..][..480].iter().copied());
                assert_eq!(bench.core.work(now), 1);
                block += 1;
                bench.core.speakers.as_ref().unwrap().echo.known().there
            });
            blocks.collect()
        };
        let there = run(&mut bench, 800);
        assert!(there[0], "nobody knew it");
        assert!(!there[799], "there is none");
        // Another cleaner does not have to find that out again, nor one that does not even look.
        for (model, echo) in [(Model::Neural, true), (Model::Statistical, false)] {
            let next = Cleaner::new(48_000, model, 60.0, echo).unwrap();
            bench
                .parts
                .send(Part::Cleaner(Some(Box::new(next))))
                .unwrap();
            let there = run(&mut bench, LISTEN + BLEND);
            assert!(!there.contains(&true), "{model:?}");
            assert!(bench.core.next.is_none(), "it has taken over");
            assert_eq!(bench.core.cleaner.finds_echo(), echo.then_some(false));
        }
        // About other loudspeakers it says nothing.
        let next = Cleaner::new(48_000, Model::Statistical, 60.0, true).unwrap();
        for part in [
            Part::Cleaner(Some(Box::new(next))),
            Part::Speakers(Some(Box::new(loudspeakers(HEARD).0))),
        ] {
            bench.core.accept(part);
        }
        let (next, _) = bench.core.next.as_ref().unwrap();
        assert_eq!(next.finds_echo(), Some(true));
    }

    #[test]
    fn who_hears_themselves_in_headphones_has_no_echo() {
        let said = speech_like(&mut Rng::new(7), 48_000, 48_000);
        // Whether anything is known, and what.
        for (there, proof) in [(false, 0), (true, 0), (true, PROOF + 1)] {
            let mut bench = Bench::new(48_000, 1, Model::Statistical);
            *bench.core.cleaner = Cleaner::new(48_000, Model::Statistical, 60.0, true).unwrap();
            let (mut speakers, mut speaker) = loudspeakers(Known { there, held: 0 });
            speakers.proof = proof;
            let part = Part::Speakers(Some(Box::new(speakers)));
            bench.parts.send(part).unwrap();
            bench.controls.overheard.store(true, Relaxed);
            let mut heard = false;
            for block in 0..200 {
                let now = (block + 1) as f64 * 0.01;
                // Their own voice comes back a little later.
                let samples = (0..2 * 441).map(|i| said[(block * 441 + i / 2) % 48_000]);
                speaker.take(now, samples);
                let samples = said[block % 100 * 480..][..480].iter().copied();
                bench.capture.take(now, samples);
                bench.core.work(now);
                heard |= bench.core.speaker.iter().any(|sample| *sample != 0.0);
            }
            assert_eq!(heard, proof > PROOF, "only loudspeakers may howl");
        }
    }

    #[test]
    fn who_hears_themselves_is_not_held_back() {
        // The loudspeakers play what is said, but later.
        let voice = speech_like(&mut Rng::new(3), 48_000, 14 * 48_000);
        let (mut bench, mut speaker) = Bench::with_speakers(Model::Statistical, true);
        let mut held = Vec::new();
        for block in 0..1_400 {
            let now = (block + 1) as f64 * 0.01;
            bench.controls.overheard.store(block < 700, Relaxed);
            let late = |i: usize| (block * 480 + i * 480 / 441).saturating_sub(960);
            let samples: Vec<f32> = (0..2 * 441).map(|i| voice[late(i / 2)]).collect();
            speaker.take(now, samples.into_iter());
            let samples = voice[block * 480..][..480].iter().copied();
            bench.capture.take(now, samples);
            assert_eq!(bench.core.work(now), 1);
            held.push(bench.core.held);
        }
        assert_eq!(
            held[..700 + FORGOTTEN as usize],
            [0; 700 + FORGOTTEN as usize]
        );
        // The same without listening is an echo that comes first.
        assert!(held.last().is_some_and(|&held| held > 0));
    }

    #[test]
    fn an_echo_that_comes_too_early_is_told() {
        let (mut speakers, _) = loudspeakers(HEARD);
        let echo = speakers.echo();
        speakers.hold(4);
        assert_eq!((echo.held(), echo.is_missed()), (4, false));
        speakers.hold(2);
        assert_eq!((echo.held(), echo.is_missed()), (HELD as u32, true));
        (1..GONE).for_each(|_| speakers.hold(0));
        assert!(echo.is_missed());
        speakers.hold(0);
        assert_eq!((echo.held(), echo.is_missed()), (HELD as u32, false));
    }

    #[test]
    fn holding_the_microphone_back_is_not_heard_as_a_click() {
        let steepest = |sound: &[f32]| {
            let steps = sound.windows(2).map(|pair| (pair[1] - pair[0]).abs());
            steps.fold(0.0, f32::max)
        };
        let voice = speech_like(&mut Rng::new(3), 48_000, 3 * 48_000);
        let (mut bench, _speaker) = Bench::with_speakers(Model::Statistical, true);
        let (mut heard, mut before) = (Vec::new(), 0);
        for (i, block) in voice.as_chunks::<480>().0.iter().enumerate() {
            if i == 150 {
                bench.core.speakers.as_mut().unwrap().held = HELD;
            }
            bench.capture.take(i as f64 * 0.01, block.iter().copied());
            assert_eq!(bench.core.work(i as f64 * 0.01), 1);
            heard.extend_from_slice(&bench.core.microphone);
            if bench.core.held == 0 {
                before = i + 1;
            }
        }
        assert!((150..=150 + PATIENCE).contains(&before), "{before}");
        assert!(steepest(&heard) <= steepest(&voice));
        assert_eq!(heard[..before * 480], voice[..before * 480]);
        assert_eq!(
            heard[(before + 1) * 480..],
            voice[(before + 1 - HELD) * 480..(300 - HELD) * 480]
        );
        // Without loudspeakers there is no reason for it.
        bench.parts.send(Part::Speakers(None)).unwrap();
        for i in 300..302 + PATIENCE {
            bench.capture.take(i as f64 * 0.01, [0.1; 480].into_iter());
            bench.core.work(i as f64 * 0.01);
        }
        assert_eq!(bench.core.microphone, [0.1; 480]);
        assert_eq!(bench.core.held, 0);
    }

    #[test]
    fn the_microphone_is_held_back_in_a_pause() {
        const COUNT: usize = 6 * 48_000;
        let voice = speech_like(&mut Rng::new(3), 48_000, COUNT);
        let (blocks, usual) = (voice.as_chunks::<480>().0, rms(&voice));
        // Once it is quiet, and once a fan is running all the time.
        for fan in [0.0, 0.1 * usual] {
            let noise = white_noise(&mut Rng::new(4), COUNT, fan);
            let mut loudest = f32::MIN;
            for (asked, held) in (200..500).step_by(10).zip((1..=HELD).cycle()) {
                let (mut bench, _speaker) = Bench::with_speakers(Model::Statistical, true);
                let mut frames = 0;
                while bench.core.held == 0 {
                    if frames == asked {
                        bench.core.speakers.as_mut().unwrap().held = held;
                    }
                    let now = frames as f64 * 0.01;
                    let both = blocks[frames].iter().zip(&noise[frames * 480..]);
                    bench
                        .capture
                        .take(now, both.map(|(voice, noise)| voice + noise));
                    assert_eq!(bench.core.work(now), 1);
                    frames += 1;
                }
                // This much of the voice comes twice.
                let part = blocks[frames - 1 - held..frames].as_flattened();
                let level = 20.0 * (rms(part) / usual).log10();
                println!("{held} frames due at {asked}, held back at {frames}, {level:.1} dB");
                assert!(frames - asked < PATIENCE);
                loudest = loudest.max(level);
            }
            assert!(
                loudest < -10.0,
                "a part of a word comes twice: {loudest} dB"
            );
        }
    }

    /// Open loudspeakers that play `sound` after so many frames, and return for how many the
    /// microphone waits to be held back.
    ///
    /// The echo comes after 2 ms, but the sound itself 15 ms late. Either that is found out, or it
    /// is `known` by how many frames the microphone has to be held back.
    fn waits_for_loudspeakers(sound: &[f32], opened: usize, known: usize) -> usize {
        let noise = white_noise(&mut Rng::new(2), sound.len(), 1e-4);
        let (mut bench, mut speaker) = Bench::with_speakers(Model::Statistical, true);
        let (mut played, mut waited) = (0, 0);
        for (i, noise) in noise.as_chunks::<480>().0.iter().enumerate() {
            let now = (i + 1) as f64 * 0.01;
            while (played + 441) as f64 / APART[1] <= now {
                let at = |i: usize| sound[(played + i) * 480 / 441];
                if i >= opened {
                    speaker.take(now, (0..2 * 441).map(|i| at(i / 2)));
                }
                played += 441;
            }
            let heard = sound[..(i + 1) * 480 - 96].iter().rev().take(480).rev();
            let echo = heard.zip(noise).map(|(sound, noise)| 0.3 * sound + noise);
            bench.capture.take(now, echo);
            bench.core.work(now);
            let speakers = bench.core.speakers.as_mut().unwrap();
            if i == opened {
                speakers.held = known;
            }
            waited += (speakers.held != bench.core.held) as usize;
        }
        let (held, echo) = (bench.core.held, bench.core.speakers.unwrap().echo());
        println!("opened at {opened}, {known} known: waited for {waited}, held back by {held}");
        assert!((2..=3).contains(&held) && !echo.is_missed());
        waited
    }

    #[test]
    fn the_microphone_does_not_wait_while_an_echo_is_heard() {
        let voice = speech_like(&mut Rng::new(1), 48_000, 4 * 48_000);
        for (opened, known) in [(0, 0), (60, 3), (80, 3), (100, 3), (120, 3), (140, 3)] {
            let waited = waits_for_loudspeakers(&voice, opened, known);
            assert!(waited <= 5, "{waited} frames of echo");
        }
    }

    #[test]
    fn an_echo_does_not_count_twice_while_the_microphone_waits() {
        // Nobody minds the echo of a hiss that is so soft, but it tells how early it comes.
        let mut hiss = white_noise(&mut Rng::new(1), 4 * 48_000, 0.002);
        for (opened, known) in [(0, 0), (60, 3)] {
            let waited = waits_for_loudspeakers(&hiss, opened, known);
            assert!(waited > PATIENCE / 2, "{waited}");
        }
        // Nor does it if the wait is over just before the echo is found once more.
        hiss[102 * 480..130 * 480].fill(0.0);
        let waited = waits_for_loudspeakers(&hiss, 60, 3);
        assert!((PATIENCE / 2..PATIENCE).contains(&waited), "{waited}");
    }

    #[test]
    fn who_never_pauses_is_held_back_after_half_a_second() {
        let (mut bench, _speaker) = Bench::with_speakers(Model::Statistical, true);
        let mut frames = 0;
        let mut held = |bench: &mut Bench| {
            let now = frames as f64 * 0.01;
            frames += 1;
            bench.capture.take(now, [0.1; 480].into_iter());
            assert_eq!(bench.core.work(now), 1);
            bench.core.held
        };
        assert!((0..100).all(|_| held(&mut bench) == 0));
        bench.core.speakers.as_mut().unwrap().held = HELD;
        let waited = (1..).find(|_| held(&mut bench) == HELD);
        assert_eq!(waited, Some(PATIENCE));
        // It is the same when loudspeakers go later, whatever they have played last.
        assert!((0..100).all(|_| held(&mut bench) == HELD));
        bench.core.speaker.fill(0.1);
        bench.parts.send(Part::Speakers(None)).unwrap();
        let waited = (1..).find(|_| held(&mut bench) == 0);
        assert_eq!(waited, Some(PATIENCE));
    }

    #[test]
    fn an_output_goes_on_playing_when_the_microphone_is_held_back() {
        // A tone of 1 kHz is the same after a frame. Whatever is not smooth has been spoiled.
        let tone = |i: usize| 0.5 * ((i % 48) as f32 / 48.0 * std::f32::consts::TAU).sin();
        let turn = 2.0 * (std::f32::consts::TAU / 48.0).cos();
        let (mut bench, _speaker) = Bench::with_speakers(Model::Statistical, true);
        bench.controls.raw.store(true, Relaxed);
        let (inflow, mut outflow) = pipe(48_000, 48_000, bench.core.recorded.progress.clone());
        let watch = inflow.watch();
        bench.core.outlets[0] = Some(Box::new(inflow));
        let (mut rough, mut before, mut delays) = (0.0f32, [0.0f32; 2], Vec::new());
        for block in 0..1_500 {
            match block {
                500 => bench.core.speakers.as_mut().unwrap().held = HELD,
                1_000 => bench.parts.send(Part::Speakers(None)).unwrap(),
                _ => {}
            }
            let now = (block + 1) as f64 * 0.01;
            bench.capture.take(
                now,
                (block * 480..)
                    .take(480)
                    .map(tone)
                    .collect::<Vec<_>>()
                    .into_iter(),
            );
            assert_eq!(bench.core.work(now), 1);
            let mut out = [0.0; 480];
            outflow.fill(now + 0.005, &mut out);
            for sample in out {
                if block > 100 {
                    rough = rough.max((sample + before[0] - turn * before[1]).abs());
                }
                before = [before[1], sample];
            }
            if block % 500 == 499 {
                delays.push(watch.gauge().delay);
            }
        }
        println!(
            "jolts up to {rough:.1e}, delays {delays:.4?}, {:?}",
            watch.gauge()
        );
        assert!(rough < 1e-3, "a jolt of {rough}");
        assert_eq!(watch.gauge().gaps, 0);
        let more = HELD as f64 * FRAME;
        assert!((delays[1] - delays[0] - more).abs() < 0.005, "{delays:?}");
        assert!((delays[2] - delays[1] + more).abs() < 0.005, "{delays:?}");
    }

    #[test]
    fn loudspeakers_and_microphone_stay_together() {
        // Both record a click every second, by the same wall clock but with clocks of their own.
        let rates = APART;
        let (mut bench, mut speaker) = Bench::with_speakers(Model::Statistical, false);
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
