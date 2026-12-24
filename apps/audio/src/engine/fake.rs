//! A computer that exists only in tests. Its devices run in real time and do whatever is bad.

use crate::clock;
use crate::microphone::VirtualMicrophone;
use crate::sound::{Begin, Capture, Format, Lost, Own, Sound, Source, Stream, Supply};
use crate::state::{Code, Device, Devices, Kind, Microphone, MicrophoneState, Problem};
use quell::synth::{white_noise, Rng};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// What Quell's own devices are called.
pub const OURS: [&str; 2] = ["quell_sink", "quell_microphone"];
/// Level of the noise that every microphone hears.
pub const NOISE: f32 = 0.03;

#[derive(Clone, Default)]
pub struct Computer(Arc<Mutex<Room>>);

pub struct Room {
    /// All devices, also Quell's own.
    pub devices: Devices,
    /// Why nobody can say which devices there are.
    pub silent: Option<Problem>,
    /// How long it takes to say it.
    pub pause: Duration,
    pub microphone: MicrophoneState,
    /// Why it cannot be installed.
    pub refuses: Option<Problem>,
    /// Whether an app records from Quell's microphone.
    pub used: bool,
    /// How the devices behave that do not behave well.
    pub quirks: HashMap<String, Quirks>,
    /// The devices that somebody has tried to open, one for each attempt.
    pub tried: Vec<String>,
    /// The devices of the streams that are open.
    pub open: Vec<String>,
    /// The number of all that ever were.
    pub opened: usize,
    /// The outputs of the streams that the person alone hears.
    pub own: Vec<(Own, String)>,
    /// What the outputs have played.
    pub played: HashMap<String, Vec<f32>>,
}

#[derive(Clone)]
pub struct Quirks {
    pub rate: u32,
    pub channels: usize,
    /// It cannot be opened, for this reason.
    pub refuses: Option<Problem>,
    /// Opening it takes for ever.
    pub hangs: bool,
    /// Whoever opens it runs into a mistake of its driver.
    pub breaks: bool,
    /// Its streams stand still.
    pub stands: bool,
    /// It records the same noise at the same time as all others that do, and none of its own.
    pub shares: bool,
}

impl Default for Quirks {
    fn default() -> Self {
        Self {
            rate: 48_000,
            channels: 1,
            refuses: None,
            hangs: false,
            breaks: false,
            stands: false,
            shares: false,
        }
    }
}

/// The noise that devices may share. It begins anew after ten seconds.
static SHARED: LazyLock<Vec<f32>> = LazyLock::new(|| white_noise(&mut Rng::new(2), 480_000, NOISE));

impl Default for Room {
    fn default() -> Self {
        let device = |id: &str, kind, default| Device {
            id: id.into(),
            name: id.to_uppercase(),
            default,
            kind,
        };
        Self {
            devices: Devices {
                inputs: vec![
                    device("mic", Kind::Builtin, true),
                    device("usb", Kind::Usb, false),
                    device(OURS[1], Kind::Virtual, false),
                ],
                outputs: vec![
                    device("speaker", Kind::Builtin, true),
                    device("headset", Kind::Headset, false),
                    device(OURS[0], Kind::Virtual, false),
                ],
            },
            silent: None,
            pause: Duration::ZERO,
            microphone: MicrophoneState::Ready,
            refuses: None,
            used: false,
            quirks: HashMap::new(),
            tried: Vec::new(),
            open: Vec::new(),
            opened: 0,
            own: Vec::new(),
            played: HashMap::new(),
        }
    }
}

impl Room {
    pub fn quirks(&mut self, id: &str) -> &mut Quirks {
        self.quirks.entry(id.into()).or_default()
    }

    /// Take a device away, and give it back.
    pub fn unplug(&mut self, id: &str) -> Device {
        let Devices { inputs, outputs } = &mut self.devices;
        let list = if inputs.iter().any(|device| device.id == id) {
            inputs
        } else {
            outputs
        };
        list.remove(list.iter().position(|device| device.id == id).unwrap())
    }

    pub fn set_default_input(&mut self, id: &str) {
        self.devices
            .inputs
            .iter_mut()
            .for_each(|device| device.default = device.id == id);
    }

    pub fn set_default_output(&mut self, id: &str) {
        self.devices
            .outputs
            .iter_mut()
            .for_each(|device| device.default = device.id == id);
    }

    fn there(&self, id: &str) -> bool {
        let Devices { inputs, outputs } = &self.devices;
        inputs.iter().chain(outputs).any(|device| device.id == id)
    }
}

impl Computer {
    pub fn room(&self) -> MutexGuard<'_, Room> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wait until a stream to `id` can run, and tell how.
    fn admit(&self, id: &str) -> Result<Quirks, Problem> {
        self.room().tried.push(id.into());
        loop {
            let mut room = self.room();
            if !room.there(id) {
                return Err(Problem::new(Code::Other, "The device is not there."));
            }
            let quirks = room.quirks(id).clone();
            assert!(!quirks.breaks, "a mistake of the driver");
            if let Some(problem) = quirks.refuses {
                return Err(problem);
            }
            if !quirks.hangs {
                room.opened += 1;
                room.open.push(id.into());
                return Ok(quirks);
            }
            drop(room);
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Call `block` every 10 ms as long as the device is there and behaves the same.
    fn run(
        &self,
        id: &str,
        quirks: Quirks,
        lost: Lost,
        mut block: impl FnMut(f64, &Computer) + Send + 'static,
    ) -> Stream {
        let (computer, id) = (self.clone(), id.to_string());
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let run = move || {
            let mut next = clock::now();
            let ended = loop {
                next += 0.01;
                let pause = next - clock::now();
                // If the tests keep the real computer busy, everything happens late, but all of it.
                if pause > 0.0 {
                    if stopped.load(Relaxed) {
                        break false;
                    }
                    thread::sleep(Duration::from_secs_f64(pause));
                }
                let mut room = computer.room();
                if !room.there(&id) || room.quirks(&id).rate != quirks.rate {
                    break true;
                }
                let stands = room.quirks(&id).stands;
                drop(room);
                if !stands {
                    block(next, &computer);
                }
            };
            let mut room = computer.room();
            let place = room.open.iter().position(|open| *open == id).unwrap();
            room.open.remove(place);
            drop(room);
            if ended {
                lost(Problem::new(
                    Code::Other,
                    "The device has ended the stream.",
                ));
            }
        };
        Box::new(Running {
            stop,
            thread: Some(thread::spawn(run)),
        })
    }
}

/// A stream that ends when it is dropped.
struct Running {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        let _ = self.thread.take().map(JoinHandle::join);
    }
}

impl Sound for Computer {
    fn scan(&self) -> Result<Devices, Problem> {
        let room = self.room();
        let (silent, devices, pause) = (room.silent.clone(), room.devices.clone(), room.pause);
        drop(room);
        thread::sleep(pause);
        silent.map_or(Ok(devices), Err)
    }

    fn record(
        &self,
        source: &Source,
        begin: Begin<Format, Capture>,
        lost: Lost,
    ) -> Result<Stream, Problem> {
        let (Source::Microphone(id) | Source::Speakers(id)) = source;
        let quirks = self.admit(id)?;
        let Quirks { rate, channels, .. } = quirks;
        let mut capture = begin(Format { rate, channels });
        let mut rng = Rng::new(1);
        let name = id.clone();
        Ok(self.run(id, quirks, lost, move |now, computer| {
            let shares = computer.room().quirks(&name).shares;
            let count = rate as usize / 100;
            let first = (now * rate as f64).round() as usize - count;
            let sample = |i: usize| match shares {
                true => SHARED[(first + i / channels) % SHARED.len()],
                false => NOISE * rng.gaussian(),
            };
            let block: Vec<f32> = (0..count * channels).map(sample).collect();
            capture.take(now, block.into_iter());
        }))
    }

    fn play(
        &self,
        output: &str,
        begin: Begin<u32, Box<dyn Supply>>,
        lost: Lost,
    ) -> Result<Stream, Problem> {
        let quirks = self.admit(output)?;
        let mut supply = begin(quirks.rate);
        let mut frames = vec![[0.0; 2]; quirks.rate as usize / 100];
        let id = output.to_string();
        Ok(self.run(output, quirks, lost, move |now, computer| {
            supply.fill(now, &mut frames);
            let mut room = computer.room();
            let played = room.played.entry(id.clone()).or_default();
            played.extend(frames.iter().map(|[left, _]| *left));
        }))
    }

    fn play_own(
        &self,
        own: Own,
        output: &str,
        begin: Begin<u32, Box<dyn Supply>>,
        lost: Lost,
    ) -> Result<Stream, Problem> {
        self.room().own.push((own, output.into()));
        Sound::play(self, output, begin, lost)
    }
}

impl VirtualMicrophone for Computer {
    fn check(&self, devices: &mut Devices) -> Microphone {
        devices.inputs.retain(|device| device.id != OURS[1]);
        devices.outputs.retain(|device| device.id != OURS[0]);
        Microphone {
            state: self.room().microphone,
            ..Default::default()
        }
    }

    fn is_used(&self) -> bool {
        self.room().used
    }

    fn play(&self, begin: Begin<u32, Box<dyn Supply>>, lost: Lost) -> Result<Stream, Problem> {
        Sound::play(self, OURS[0], begin, lost)
    }

    fn install(&self) -> Result<(), Problem> {
        thread::sleep(Duration::from_millis(200));
        let mut room = self.room();
        if let Some(problem) = &room.refuses {
            return Err(problem.clone());
        }
        room.microphone = MicrophoneState::Ready;
        Ok(())
    }

    fn remove(&self) -> Result<(), Problem> {
        self.room().microphone = MicrophoneState::Missing;
        Ok(())
    }

    fn close(&self) {
        self.room().microphone = MicrophoneState::Missing;
    }
}
