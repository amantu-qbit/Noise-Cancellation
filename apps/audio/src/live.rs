//! The streams that are open while the engine runs, with what belongs to each.

use crate::clean::Cleaner;
use crate::clock;
use crate::pipe::{pipe, Gauge, Inflow, Watch};
use crate::ring::Reader;
use crate::slot::Moving;
use crate::sound::{capture, odd, Alarm, Begin, Lost, Sound, Source, Stream, Supply, Voice};
use crate::state::{Model, Problem};
use crate::timeline::Progress;
use crate::work::{engine_rate, Echo, Known, Outlet, Part, Recorder, Speakers, Worker};
use quell::LearnedVoice;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

/// The longest that an output needs until it has asked for the end of the sound and played it. On
/// Linux, up to eight blocks go before that.
const REST: Duration = Duration::from_millis(110);
/// Seconds after a microphone was opened that are not worth keeping. Some begin with a click, and
/// the engine needs a moment to know the room.
const SETTLE: f64 = 0.3;

/// What is known about the voice through each microphone, by its id. It is open only while somebody
/// needs it, and in the next call nobody should have to wait until all is learned anew.
pub type Voices = Arc<Mutex<HashMap<String, LearnedVoice>>>;

/// The microphone, and the thread that works on what it hears.
pub struct Input {
    /// Closed before the thread ends.
    _stream: Stream,
    pub worker: Worker,
    /// The rate at which the sound is cleaned.
    pub rate: u32,
    pub progress: Arc<Progress>,
    /// The model that is in use, and whether it removes echoes.
    pub method: (Model, bool),
    /// Samples by which the clean sound is behind.
    pub latency: usize,
    /// From when on a recording of the sound is worth keeping.
    pub settled: f64,
    /// What the worker has been given.
    pub outlets: [bool; 2],
    pub speakers: bool,
    pub recorder: bool,
}

impl Input {
    pub fn open(
        sound: &dyn Sound,
        id: String,
        method: (Model, bool),
        (limit_db, voice, only_mine): (f32, bool, bool),
        voices: Voices,
        lost: Lost,
    ) -> Result<Self, Problem> {
        let alarm = Alarm::default();
        let mut recorded = None;
        let begin = |format| {
            let (capture, rest) = capture(format, alarm.clone());
            recorded = Some(rest);
            capture
        };
        let stream = sound.record(&Source::Microphone(id.clone()), Box::new(begin), lost)?;
        let recorded = recorded.ok_or_else(odd)?;
        let (rate, progress) = (engine_rate(recorded.format.rate), recorded.progress.clone());
        let mut cleaner = Cleaner::new(rate, method.0, limit_db, method.1).map_err(|_| odd())?;
        let known = |voices: &Voices| {
            let voices = voices.lock().unwrap_or_else(PoisonError::into_inner);
            voices.get(&id).cloned()
        };
        if let Some(learned) = known(&voices) {
            cleaner.recall(&learned.for_later());
        }
        let end = move |learned| {
            let mut voices = voices.lock().unwrap_or_else(PoisonError::into_inner);
            voices.insert(id, learned);
        };
        Ok(Self {
            _stream: stream,
            rate,
            progress,
            method,
            latency: cleaner.latency(),
            settled: clock::now() + SETTLE,
            worker: Worker::start(recorded, alarm, cleaner, (limit_db, voice, only_mine), end),
            outlets: [false; 2],
            speakers: false,
            recorder: false,
        })
    }

    /// Go over to another model, or to one that removes echoes, or does not.
    pub fn change_method(&mut self, method: (Model, bool), limit_db: f32) {
        self.method = method;
        if let Ok(cleaner) = Cleaner::new(self.rate, method.0, limit_db, method.1) {
            self.latency = cleaner.latency();
            self.worker.give(Part::Cleaner(Some(Box::new(cleaner))));
        }
    }

    /// Send clean sound to `output`, or to nobody.
    pub fn connect(&mut self, outlet: Outlet, output: Option<&mut Output>) {
        let connected = &mut self.outlets[outlet as usize];
        match output.map(|output| output.inflow.take()) {
            Some(Some(inflow)) => {
                *connected = true;
                self.worker.give(Part::Outlet(outlet, Some(inflow)));
            }
            Some(None) => {}
            None if *connected => {
                *connected = false;
                self.worker.give(Part::Outlet(outlet, None));
            }
            None => {}
        }
    }

    /// Listen to what the loudspeakers play, or no longer.
    pub fn hear(&mut self, loopback: Option<&mut Loopback>) {
        match loopback.map(|loopback| loopback.speakers.take()) {
            Some(Some(speakers)) => {
                self.speakers = true;
                self.worker.give(Part::Speakers(Some(speakers)));
            }
            Some(None) => {}
            None if self.speakers => {
                self.speakers = false;
                self.worker.give(Part::Speakers(None));
            }
            None => {}
        }
    }

    /// Record the sound before and after, side by side.
    pub fn record(&mut self) -> Reader {
        let (writer, reader) = crate::ring::ring(self.rate as usize, 2);
        let recorder = Recorder {
            ring: writer,
            waits: true,
        };
        self.worker.give(Part::Recorder(Some(Box::new(recorder))));
        self.recorder = true;
        reader
    }

    pub fn stop_recording(&mut self) {
        if std::mem::take(&mut self.recorder) {
            self.worker.give(Part::Recorder(None));
        }
    }
}

impl Moving for Input {
    fn blocks(&self) -> Option<u32> {
        Some(self.worker.frames())
    }
}

/// A place where clean sound is played.
pub struct Output {
    stream: Option<Stream>,
    /// The way there, until the worker has it.
    inflow: Option<Box<Inflow>>,
    watch: Watch,
}

impl Output {
    /// Open an output with `play` for clean sound at `rate`, which was recorded with `progress`.
    pub fn open(
        play: impl FnOnce(Begin<u32, Box<dyn Supply>>) -> Result<Stream, Problem>,
        rate: u32,
        progress: Arc<Progress>,
    ) -> Result<Self, Problem> {
        let mut inflow = None;
        let begin = |device: u32| -> Box<dyn Supply> {
            let (into, out) = pipe(rate, device, progress);
            inflow = Some(Box::new(into));
            Box::new(Voice::new(out, device))
        };
        let stream = play(Box::new(begin))?;
        let watch = inflow.as_ref().ok_or_else(odd)?.watch();
        Ok(Self {
            stream: Some(stream),
            inflow,
            watch,
        })
    }

    pub fn gauge(&self) -> Gauge {
        self.watch.gauge()
    }
}

impl Moving for Output {
    fn blocks(&self) -> Option<u32> {
        Some(self.watch.blocks())
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        // The sound fades out, which has to be heard.
        self.watch.close();
        thread::sleep(REST);
        self.stream = None;
    }
}

/// What the loudspeakers play.
pub struct Loopback {
    _stream: Stream,
    /// What the worker needs, until it has it.
    speakers: Option<Box<Speakers>>,
    progress: Arc<Progress>,
    pub echo: Arc<Echo>,
}

impl Loopback {
    /// Record what the output `id` plays, for a microphone whose sound is cleaned at `rate`. What is
    /// `known` about its echo there is where the work begins.
    pub fn open(
        sound: &dyn Sound,
        id: String,
        rate: u32,
        known: Known,
        lost: Lost,
    ) -> Result<Self, Problem> {
        let mut parts = None;
        let begin = |format| {
            let (capture, recorded) = capture(format, Alarm::default());
            let progress = recorded.progress.clone();
            parts = Some((Speakers::new(recorded, rate, known), progress));
            capture
        };
        let stream = sound.record(&Source::Speakers(id), Box::new(begin), lost)?;
        let (speakers, progress) = parts.ok_or_else(odd)?;
        Ok(Self {
            _stream: stream,
            echo: speakers.echo(),
            speakers: Some(Box::new(speakers)),
            progress,
        })
    }
}

impl Moving for Loopback {
    /// PulseAudio and PipeWire deliver silence while nothing plays. On other systems nothing
    /// arrives then.
    fn blocks(&self) -> Option<u32> {
        cfg!(target_os = "linux").then(|| self.progress.blocks())
    }
}
