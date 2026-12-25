//! What Quell needs from the sound system of a computer.

use crate::everywhere::{Chosen, Defaults};
use crate::pipe::Outflow;
use crate::ring::{ring, Reader, Writer};
use crate::state::{Code, Devices, Problem};
use crate::timeline::Progress;
use std::sync::{Arc, OnceLock};
use std::thread::Thread;

#[cfg(not(target_os = "linux"))]
mod cpal;
#[cfg(target_os = "linux")]
mod linux;

/// The sound system of this computer.
pub fn system() -> Arc<dyn Sound> {
    #[cfg(target_os = "linux")]
    return Arc::new(linux::Server::default());
    #[cfg(not(target_os = "linux"))]
    return Arc::new(cpal::Host);
}

/// The devices of a computer. Every call may take a second or, with a driver that hangs, for
/// ever, so none belongs on a thread that others wait for.
pub trait Sound: Send + Sync {
    /// The devices that are there now.
    fn scan(&self) -> Result<Devices, Problem>;

    /// Begin to record. `begin` is told the format that the device has, and returns what takes in
    /// the sound.
    fn record(
        &self,
        source: &Source,
        begin: Begin<Format, Capture>,
        lost: Lost,
    ) -> Result<Stream, Problem>;

    /// Begin to play to the output with the id `output`, for others in a call. `begin` is told the
    /// rate that the device has, and returns what the sound comes from.
    fn play(
        &self,
        output: &str,
        begin: Begin<u32, Box<dyn Supply>>,
        lost: Lost,
    ) -> Result<Stream, Problem>;

    /// Begin to play what the person alone hears. Where the system has a mixer that remembers what
    /// is done to a stream, it is told what this one is, so that calls stay as loud as they are.
    fn play_own(
        &self,
        _own: Own,
        output: &str,
        begin: Begin<u32, Box<dyn Supply>>,
        lost: Lost,
    ) -> Result<Stream, Problem> {
        self.play(output, begin, lost)
    }

    /// The inputs that are the default at this very moment.
    fn default_inputs(&self) -> Result<Defaults, Problem>;

    /// The same for outputs. Only on Windows does anybody else get them wrong.
    #[cfg(any(target_os = "windows", test))]
    fn default_outputs(&self) -> Result<Defaults, Problem> {
        Ok(Defaults::default())
    }

    /// Make these inputs the default, or on Windows outputs as well. Where there is none in
    /// `defaults`, nothing is changed. The system may need a moment until it is so.
    fn set_defaults(&self, defaults: &Defaults) -> Result<(), Problem>;

    /// What the system remembers about who has chosen the default input, if `current` are the
    /// default ones now. Windows and macOS do not tell.
    fn chosen_input(&self, _current: &Defaults) -> Chosen {
        Chosen::Unknown
    }

    /// Have the system remember that somebody has chosen this input, which may be away, or that
    /// nobody has chosen any. Returns false if it cannot do that.
    fn choose_input(&self, _input: Option<&str>) -> Result<bool, Problem> {
        Ok(false)
    }

    /// The input that the system would take if nobody had chosen any, and `now` were the default.
    /// Windows and macOS do not tell, but turn to a new one by themselves.
    fn best_input(&self, _now: Option<&str>) -> Option<String> {
        None
    }

    /// Whether an app records from the input with the id `input` right now. If nobody can tell,
    /// the answer is yes: it is better to listen for nothing than to leave a call without sound.
    /// On a Mac the driver of the Quell microphone is asked instead.
    #[cfg(any(not(target_os = "macos"), test))]
    fn is_recorded(&self, _input: &str) -> bool {
        true
    }
}

/// Makes our end of a stream, once it is known how the device wants it.
pub type Begin<'a, F, E> = Box<dyn FnOnce(F) -> E + 'a>;

/// Something that can be recorded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// The input with this id.
    Microphone(String),
    /// What the output with this id plays.
    Speakers(String),
}

/// What the person hears of the app himself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Own {
    /// His clean voice while he speaks.
    Voice,
    /// A trial or a file.
    Recording,
}

/// How a device delivers its sound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    /// Frames per second.
    pub rate: u32,
    pub channels: usize,
}

fn denied() -> Problem {
    Problem::new(
        Code::Permission,
        "Quell is not allowed to use the microphone.",
    )
}

fn busy() -> Problem {
    Problem::new(Code::Busy, "Another app is using this device exclusively.")
}

fn gone() -> Problem {
    Problem::new(Code::Other, "The device was disconnected.")
}

/// The sound system is not there.
pub fn mute() -> Problem {
    Problem::new(
        Code::Other,
        "The sound system of this computer does not answer.",
    )
}

/// A device that says yes and does not mean it.
pub fn odd() -> Problem {
    Problem::new(Code::Other, "The device could not be used.")
}

/// A running stream. Dropping it ends it, which may take as long as beginning it.
pub type Stream = Box<dyn Send>;

/// Is called when a stream ends by itself.
pub type Lost = Box<dyn FnOnce(Problem) + Send>;

/// Provides sound to an output, in its callback.
pub trait Supply: Send {
    /// Fill `frames`, the left and the right side of what the output asks for at `now`. Never
    /// waits and never allocates.
    fn fill(&mut self, now: f64, frames: &mut [[f32; 2]]);

    /// The output had nothing left to play, and there will be a hole before what it gets next.
    fn broke(&mut self) {}
}

/// Seconds of sound that wait for the worker at the most.
const PATIENCE: f64 = 0.5;
/// No sample that a microphone delivers is larger.
const LOUDEST: f32 = 8.0;

/// Takes in what a device records, in its callback.
pub struct Capture {
    ring: Writer,
    progress: Arc<Progress>,
    rate: u32,
    worker: Alarm,
}

/// Wakes the worker, as soon as there is one.
pub type Alarm = Arc<OnceLock<Thread>>;

/// The other end of a [`Capture`].
pub struct Recorded {
    pub ring: Reader,
    pub format: Format,
    pub progress: Arc<Progress>,
}

/// Prepare for a stream in `format` whose sound is worked on by the thread behind `worker`.
pub fn capture(format: Format, worker: Alarm) -> (Capture, Recorded) {
    let (writer, reader) = ring((PATIENCE * format.rate as f64) as usize, format.channels);
    let progress = Arc::new(Progress::default());
    let capture = Capture {
        ring: writer,
        progress: progress.clone(),
        rate: format.rate,
        worker,
    };
    (
        capture,
        Recorded {
            ring: reader,
            format,
            progress,
        },
    )
}

impl Capture {
    /// Take in the interleaved samples of a block that has arrived at `now`. Never waits and never
    /// allocates.
    pub fn take(&mut self, now: f64, samples: impl ExactSizeIterator<Item = f32>) {
        // An effect that has gone wrong on the way delivers what is no number, or one out of all
        // proportion. Whatever remembers the loudness would never get over it.
        let sane = |sample: f32| match sample.abs() <= LOUDEST {
            true => sample,
            false => 0.0,
        };
        let frames = self.ring.write(samples.map(sane));
        self.progress.advance(now, frames, self.rate);
        if let Some(worker) = self.worker.get() {
            worker.unpark();
        }
    }
}

/// The sound of a pipe on both sides of an output.
pub struct Voice {
    pipe: Outflow,
    mono: Vec<f32>,
}

impl Voice {
    pub fn new(pipe: Outflow, rate: u32) -> Self {
        // More than any device asks for at once.
        Self {
            pipe,
            mono: vec![0.0; rate as usize],
        }
    }
}

impl Supply for Voice {
    fn fill(&mut self, now: f64, frames: &mut [[f32; 2]]) {
        for frames in frames.chunks_mut(self.mono.len()) {
            let mono = &mut self.mono[..frames.len()];
            self.pipe.fill(now, mono);
            for (frame, sample) in frames.iter_mut().zip(mono) {
                *frame = [*sample; 2];
            }
        }
    }

    fn broke(&mut self) {
        self.pipe.broke();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipe::pipe;

    #[test]
    fn what_is_no_sound_becomes_silence() {
        let format = Format {
            rate: 48_000,
            channels: 1,
        };
        let (mut capture, mut recorded) = capture(format, Alarm::default());
        let wrong = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e30, -9.0];
        let sound = [0.5, -1.5];
        capture.take(
            0.01,
            wrong
                .into_iter()
                .chain(sound)
                .collect::<Vec<_>>()
                .into_iter(),
        );
        let mut taken = [1.0; 7];
        assert_eq!(recorded.ring.read(&mut taken), 7);
        assert_eq!(taken, [0.0, 0.0, 0.0, 0.0, 0.0, 0.5, -1.5]);
    }

    #[test]
    fn a_hole_in_the_output_counts_like_one_in_the_pipe() {
        let (inflow, outflow) = pipe(48_000, 48_000, Arc::default());
        let mut voice = Voice::new(outflow, 48_000);
        for holes in 1..3 {
            voice.broke();
            assert_eq!(inflow.watch().gauge().gaps, holes);
        }
    }
}
