//! Windows and macOS, by way of cpal.

use super::{busy, denied, gone, mute, odd};
use super::{Begin, Capture, Format, Lost, Sound, Source, Stream, Supply};
use crate::everywhere::Defaults;
use crate::state::{Devices, Problem};
use crate::{clock, priority};
use ::cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use ::cpal::{BufferSize, StreamConfig, SupportedStreamConfig, I24};
use ::cpal::{Device, DeviceId, Error, ErrorKind, FromSample, Sample, SampleFormat, SizedSample};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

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
        run(record(&device, config, begin(format), lost))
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
    lost: Lost,
) -> Result<::cpal::Stream, Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let mut raise = first();
    let take = move |samples: &[T], _: &_| {
        raise();
        capture.take(
            clock::now(),
            samples.iter().map(|sample| f32::from_sample(*sample)),
        );
    };
    device.build_input_stream(roomy(&config, RECORDED), take, ended(lost), None)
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
    device.build_output_stream(roomy(&config, PLAYED), fill, ended(lost), None)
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

/// Tells `lost` that a stream has ended, and keeps to itself what a stream survives.
fn ended(lost: Lost) -> impl FnMut(Error) + Send + 'static {
    let mut lost = Some(lost);
    move |error| match error.kind() {
        ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied | ErrorKind::Xrun => {}
        _ => {
            if let Some(lost) = lost.take() {
                lost(told(error));
            }
        }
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
