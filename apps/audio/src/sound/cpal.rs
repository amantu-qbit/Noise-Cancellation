//! Windows and macOS, by way of cpal.

use super::{busy, denied, gone, mute, odd};
use super::{Begin, Capture, Format, Lost, Sound, Source, Stream, Supply};
use crate::everywhere::Defaults;
use crate::state::{Devices, Problem};
use crate::{clock, priority};
use ::cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use ::cpal::{BufferSize, StreamConfig, SupportedStreamConfig, I24};
use ::cpal::{Device, DeviceId, Error, ErrorKind, FromSample, Sample, SampleFormat, SizedSample};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

#[cfg(target_os = "macos")]
#[path = "cpal/macos.rs"]
mod system;
#[cfg(target_os = "windows")]
#[path = "cpal/windows.rs"]
mod system;

/// What Windows returns to those who may not use the microphone. There is no kind of error for it.
const DENIED: &str = "-2147024891";

/// Milliseconds of sound that the buffer of a stream on Windows has room for.
///
/// If nobody asks for more, Windows makes it as short as it can: 22 ms. When a busy computer holds
/// up our thread for longer than 20 ms, a piece of what is recorded is lost then, and what is
/// played has a hole. What is recorded is fetched as soon as it is there, so that room to spare
/// delays nothing.
const RECORDED: u32 = 100;
/// What is played always fills its buffer, and is heard later by as much as that is longer. So
/// there is one block of 10 ms more in it than Windows would have, and no more than that.
const PLAYED: u32 = 32;

/// Whether the last attempt to open a stream has failed for no reason that is known. It may have
/// been the buffer: by the book, Windows chooses that for streams like ours. The next attempt,
/// which is made in a moment, leaves the choice to it.
static DECLINED: AtomicBool = AtomicBool::new(false);

pub struct Host;

impl Sound for Host {
    fn scan(&self) -> Result<Devices, Problem> {
        system::scan()
    }

    fn default_inputs(&self) -> Result<Defaults, Problem> {
        system::default_inputs()
    }

    #[cfg(target_os = "windows")]
    fn default_outputs(&self) -> Result<Defaults, Problem> {
        system::default_outputs()
    }

    fn set_defaults(&self, defaults: &Defaults) -> Result<(), Problem> {
        system::set_defaults(defaults)
    }

    #[cfg(target_os = "windows")]
    fn is_recorded(&self, input: &str) -> bool {
        system::is_recorded(input).unwrap_or(true)
    }

    fn record(
        &self,
        source: &Source,
        begin: Begin<Format, Capture>,
        lost: Lost,
    ) -> Result<Stream, Problem> {
        let (device, config) = match source {
            Source::Microphone(id) => {
                system::ask_for_microphone()?;
                let device = find(id)?;
                let config = device.default_input_config();
                (device, config)
            }
            Source::Speakers(id) => {
                let device = find(id)?;
                // Of a device that is both, cpal would record the microphone.
                if device.supports_input() || !system::outputs_can_be_recorded() {
                    return Err(mute());
                }
                let config = device.default_output_config();
                (device, config)
            }
        };
        let config = config.map_err(told)?;
        let deaf = match source {
            Source::Speakers(_) if cfg!(target_os = "macos") => Some(Deaf::new(clock::now())),
            _ => None,
        };
        let record = match config.sample_format() {
            SampleFormat::F32 => record::<f32>,
            SampleFormat::I32 => record::<i32>,
            SampleFormat::I24 => record::<I24>,
            SampleFormat::I16 => record::<i16>,
            _ => return Err(odd()),
        };
        let format = Format {
            rate: config.sample_rate(),
            channels: config.channels() as usize,
        };
        run(record(&device, config, begin(format), deaf, lost))
    }

    fn play(
        &self,
        output: &str,
        begin: Begin<u32, Box<dyn Supply>>,
        lost: Lost,
    ) -> Result<Stream, Problem> {
        let device = find(output)?;
        let config = device.default_output_config().map_err(told)?;
        let play = match config.sample_format() {
            SampleFormat::F32 => play::<f32>,
            SampleFormat::I32 => play::<i32>,
            SampleFormat::I24 => play::<I24>,
            SampleFormat::I16 => play::<i16>,
            _ => return Err(odd()),
        };
        let supply = begin(config.sample_rate());
        run(play(&device, config, supply, lost))
    }
}

/// The device with this id. The default is never asked for as such, since a stream to it would
/// end or move in a way of its own when another one becomes the default.
fn find(id: &str) -> Result<Device, Problem> {
    let host = ::cpal::default_host();
    host.device_by_id(&DeviceId::new(host.id(), id))
        .ok_or_else(gone)
}

fn run(stream: Result<::cpal::Stream, Error>) -> Result<Stream, Problem> {
    let stream = stream.map_err(|error| {
        let problem = told(error);
        DECLINED.store(problem == odd(), Relaxed);
        problem
    })?;
    stream.play().map_err(told)?;
    Ok(Box::new(stream))
}

/// `config` with a buffer that has room for so many milliseconds, if it is ours. On a Mac it is that
/// of the device, and would change for every program.
fn roomy(config: &SupportedStreamConfig, milliseconds: u32) -> StreamConfig {
    let mut config = config.config();
    if cfg!(target_os = "windows") && !DECLINED.swap(false, Relaxed) {
        config.buffer_size = BufferSize::Fixed(config.sample_rate * milliseconds / 1000);
    }
    config
}

fn record<T>(
    device: &Device,
    config: SupportedStreamConfig,
    mut capture: Capture,
    mut deaf: Option<Deaf>,
    lost: Lost,
) -> Result<::cpal::Stream, Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let mut raise = first();
    let end = End::new(lost);
    let told = end.clone();
    let take = move |samples: &[T], _: &_| {
        raise();
        let now = clock::now();
        let sound = samples.iter().map(|sample| f32::from_sample(*sample));
        if let Some(deaf) = &mut deaf {
            let silent = sound.clone().all(|sample| sample == 0.0);
            if deaf.is(now, told.overloads.load(Relaxed), silent) {
                told.tell(odd());
            }
        }
        capture.take(now, sound);
    };
    device.build_input_stream(roomy(&config, RECORDED), take, end.ears(), None)
}

fn play<T>(
    device: &Device,
    config: SupportedStreamConfig,
    mut supply: Box<dyn Supply>,
    lost: Lost,
) -> Result<::cpal::Stream, Error>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels() as usize;
    // More than any device asks for at once.
    let mut frames = vec![[0.0; 2]; config.sample_rate() as usize];
    let (mut raise, mut dry, mut heard) = (first(), dry(), false);
    let fill = move |samples: &mut [T], _: &_| {
        let now = clock::now();
        raise();
        if dry(samples.len()) && heard {
            supply.broke();
        }
        for samples in samples.chunks_mut(channels * frames.len()) {
            let frames = &mut frames[..samples.len() / channels];
            supply.fill(now, frames);
            heard = frames.iter().any(|frame| *frame != [0.0; 2]);
            for (samples, [left, right]) in samples.chunks_exact_mut(channels).zip(frames) {
                match samples {
                    [front_left, front_right, others @ ..] => {
                        *front_left = T::from_sample(*left);
                        *front_right = T::from_sample(*right);
                        others.fill(T::EQUILIBRIUM);
                    }
                    all => all.fill(T::from_sample(0.5 * (*left + *right))),
                }
            }
        }
    };
    device.build_output_stream(roomy(&config, PLAYED), fill, End::new(lost).ears(), None)
}

/// Raises the priority of the thread that calls it first. On Windows cpal leaves the thread of a
/// stream where all others are.
fn first() -> impl FnMut() + Send {
    let mut done = cfg!(not(target_os = "windows"));
    move || {
        if !std::mem::replace(&mut done, true) {
            priority::raise();
        }
    }
}

/// Tells whether an output has run dry, by how many samples it asks for. On Windows every block
/// fills the buffer up, so all of it is asked for at first, and never again while anything is left.
fn dry() -> impl FnMut(usize) -> bool + Send {
    let mut room = None;
    move |asked| match room {
        Some(room) => cfg!(target_os = "windows") && asked >= room,
        None => {
            room = Some(asked);
            false
        }
    }
}

/// Tells whoever has opened a stream that it has ended, but only once.
#[derive(Clone)]
struct End {
    lost: Arc<Mutex<Option<Lost>>>,
    /// How many times the device could not keep up.
    overloads: Arc<AtomicU32>,
}

impl End {
    fn new(lost: Lost) -> Self {
        Self {
            lost: Arc::new(Mutex::new(Some(lost))),
            overloads: Arc::default(),
        }
    }

    fn tell(&self, problem: Problem) {
        let lost = self.lost.lock().ok().and_then(|mut lost| lost.take());
        if let Some(lost) = lost {
            lost(problem);
        }
    }

    /// What listens to the errors of the stream, and keeps to itself what a stream survives.
    fn ears(self) -> impl FnMut(Error) + Send + 'static {
        move |error| match error.kind() {
            ErrorKind::Xrun => {
                self.overloads.fetch_add(1, Relaxed);
            }
            ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied => {}
            _ => self.tell(told(error)),
        }
    }
}

/// Finds out that a recording of the loudspeakers has gone deaf.
///
/// That happens on a Mac that could not keep up for a moment: the loudspeakers play on and the
/// blocks go on coming, but there is nothing in them any more. Only a new recording hears something
/// again. While nothing is played there is silence as well, so it counts only after an overload.
struct Deaf {
    opened: f64,
    /// When there was a sound in it for the last time.
    heard: f64,
    /// When the device could not keep up for the last time, and how often it has been so by then.
    overload: f64,
    overloads: u32,
}

impl Deaf {
    /// Seconds of silence that are too many.
    const SILENT: f64 = 2.0;
    /// What still sounds for a moment after an overload was on its way before it.
    const REST: f64 = 0.2;
    /// Seconds that a stream has to have run. Otherwise its slot would take it for one that cannot
    /// be opened, and a Mac that is always too busy would open one after the other.
    const RUN: f64 = 10.0;

    fn new(now: f64) -> Self {
        Self {
            opened: now,
            heard: now,
            overload: f64::MIN,
            overloads: 0,
        }
    }

    /// Another block has come at `now`, after so many `overloads` in all.
    fn is(&mut self, now: f64, overloads: u32, silent: bool) -> bool {
        if overloads != self.overloads {
            (self.overload, self.overloads) = (now, overloads);
        }
        if !silent {
            self.heard = now;
        }
        now - self.heard > Self::SILENT
            && self.overload > self.heard - Self::REST
            && now - self.opened > Self::RUN
    }
}

fn told(error: Error) -> Problem {
    match error.kind() {
        ErrorKind::PermissionDenied => denied(),
        _ if error
            .message()
            .is_some_and(|message| message.contains(DENIED)) =>
        {
            denied()
        }
        ErrorKind::DeviceBusy => busy(),
        ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated => gone(),
        ErrorKind::HostUnavailable => mute(),
        _ => odd(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::cpal::SupportedBufferSize;

    /// When a recording is found to be deaf that is opened at 0 s, if there are overloads at those
    /// times and it is `silent` at others.
    fn deaf(overloads: &[f64], silent: impl Fn(f64) -> bool) -> Option<f64> {
        let mut deaf = Deaf::new(0.0);
        let mut times = (0..6000).map(|i| 0.01 * i as f64);
        times.find(|&now| {
            let count = overloads.iter().filter(|time| **time <= now).count();
            deaf.is(now, count as u32, silent(now))
        })
    }

    #[test]
    fn a_recording_is_deaf_if_it_is_silent_since_an_overload() {
        let about = |found: Option<f64>, time: f64| {
            assert!(
                found.is_some_and(|found| (found - time).abs() < 0.1),
                "{found:?}, {time}"
            );
        };
        about(deaf(&[20.0], |now| now > 20.1), 22.1);
        // However many there are.
        let many: Vec<f64> = (0..50).map(|i| 20.0 + 0.5 * i as f64).collect();
        about(deaf(&many, |now| now > 20.0), 22.0);
        // It may never have heard anything.
        about(deaf(&[0.1], |_| true), 10.0);

        // Nothing is wrong if sound goes on, if it goes on soon, or if it just ends.
        assert_eq!(deaf(&many, |_| false), None);
        assert_eq!(deaf(&[20.0], |now| (20.0..21.5).contains(&now)), None);
        assert_eq!(deaf(&[20.0], |now| now > 30.0), None);
        assert_eq!(deaf(&[], |_| true), None);
    }

    #[test]
    fn the_end_of_a_stream_is_told_once_and_an_overload_is_none() {
        let count = Arc::new(AtomicU32::new(0));
        let told = count.clone();
        let end = End::new(Box::new(move |_| {
            told.fetch_add(1, Relaxed);
        }));
        let mut ears = end.clone().ears();
        ears(Error::new(ErrorKind::Xrun));
        assert_eq!((end.overloads.load(Relaxed), count.load(Relaxed)), (1, 0));
        ears(Error::new(ErrorKind::DeviceNotAvailable));
        end.tell(odd());
        assert_eq!(count.load(Relaxed), 1);
    }

    #[test]
    fn windows_gives_more_room_than_it_must_unless_it_declines() {
        let blocks = SupportedBufferSize::Range { min: 480, max: 480 };
        let config = SupportedStreamConfig::new(2, 48_000, blocks, SampleFormat::F32);
        let asks = |milliseconds| roomy(&config, milliseconds).buffer_size;
        let room = |frames| match cfg!(target_os = "windows") {
            true => BufferSize::Fixed(frames),
            false => BufferSize::Default,
        };
        let fails = |kind| assert!(run(Err(Error::new(kind))).is_err());
        assert_eq!(asks(RECORDED), room(4800));
        assert_eq!(asks(PLAYED), room(1536));
        // What Windows says to a buffer that it does not want is no kind of its own.
        for kind in [ErrorKind::UnsupportedConfig, ErrorKind::BackendError] {
            fails(kind);
            assert_eq!(asks(RECORDED), BufferSize::Default);
            assert_eq!(asks(RECORDED), room(4800), "only once");
        }
        // Another buffer would not help here.
        fails(ErrorKind::DeviceBusy);
        assert_eq!(asks(PLAYED), room(1536));
    }

    #[test]
    fn an_output_of_windows_has_run_dry_when_it_asks_for_everything_again() {
        let mut dry = dry();
        for (asked, empty) in [
            (3072, false),
            (960, false),
            // Two blocks late, and there is still a little left.
            (2880, false),
            (3072, true),
            (960, false),
        ] {
            assert_eq!(dry(asked), empty && cfg!(target_os = "windows"), "{asked}");
        }
    }
}
