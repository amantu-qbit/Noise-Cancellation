//! A tour on a real Windows or macOS with two virtual cables. One of them is the Quell microphone.
//! The other stands in for the microphone of a person: what is played into it is what that hears.
//! Both have to be installed already, as CI does.

use super::*;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleFormat, Stream, SupportedStreamConfig};
use quell_audio::{MicrophoneState, Side, TrialState};
use std::sync::{Arc, Mutex};

/// Plays a sound to an output, again and again, until it is dropped.
struct Player {
    _stream: Stream,
}

impl Player {
    fn start(output: &str, sound: Vec<f32>) -> Self {
        let device = find(output, Device::supports_output);
        let config = device.default_output_config().unwrap();
        let (step, channels) = shape(&config);
        let mut place = 0.0;
        let fill = move |samples: &mut [f32], _: &_| {
            for frame in samples.chunks_exact_mut(channels) {
                let next = (place as usize + 1) % sound.len();
                frame.fill(between(sound[place as usize], sound[next], place));
                place = (place + step) % sound.len() as f64;
            }
        };
        let config = config.config();
        let stream = device.build_output_stream(config, fill, complain, None);
        Self {
            _stream: run(stream),
        }
    }
}

/// What another app records from a microphone.
pub struct Listener {
    _stream: Stream,
    heard: Arc<Mutex<Heard>>,
}

impl Listener {
    pub fn start(input: &str, clock: Instant) -> Self {
        let device = find(input, Device::supports_input);
        let config = device.default_input_config().unwrap();
        let (step, channels) = shape(&config);
        let heard = Arc::new(Mutex::new(Heard::nothing()));
        let shared = heard.clone();
        // The next sample of ours lies between the last one of the device and that after it.
        let (mut last, mut place) = (0.0, 0.0);
        let mut ours = Vec::new();
        let take = move |samples: &[f32], _: &_| {
            let now = clock.elapsed().as_secs_f64();
            for sample in samples.iter().copied().step_by(channels) {
                while place < 1.0 {
                    ours.push(between(last, sample, place));
                    place += 1.0 / step;
                }
                place -= 1.0;
                last = sample;
            }
            shared.lock().unwrap().extend(now, ours.drain(..));
        };
        let config = config.config();
        let stream = device.build_input_stream(config, take, complain, None);
        Self {
            _stream: run(stream),
            heard,
        }
    }

    pub fn heard(&self) -> Heard {
        self.heard.lock().unwrap().clone()
    }
}

/// How many samples of ours are one of the device, and how many channels that has.
fn shape(config: &SupportedStreamConfig) -> (f64, usize) {
    assert_eq!(config.sample_format(), SampleFormat::F32);
    let step = RATE as f64 / f64::from(config.sample_rate());
    (step, config.channels() as usize)
}

/// The value at `place` on the straight line between two samples.
fn between(one: f32, next: f32, place: f64) -> f32 {
    one + (next - one) * place.fract() as f32
}

fn find(name: &str, fits: impl Fn(&Device) -> bool) -> Device {
    let is_it = |device: &Device| {
        let description = device.description();
        fits(device) && description.is_ok_and(|description| description.name() == name)
    };
    let mut devices = cpal::default_host().devices().unwrap();
    devices.find(is_it).expect(name)
}

fn run(stream: Result<Stream, cpal::Error>) -> Stream {
    let stream = stream.unwrap();
    stream.play().unwrap();
    stream
}

fn complain(error: cpal::Error) {
    println!("a device says: {error}");
}

/// Try everything with the microphone whose name contains that in `QUELL_ROOM`.
pub fn tour() {
    let Ok(room) = std::env::var("QUELL_ROOM") else {
        println!("skipped: QUELL_ROOM does not say which cable stands in for a microphone");
        return;
    };
    let app = App::new();
    let state = app.wait("the devices are known", |state| {
        !state.devices.inputs.is_empty()
    });
    println!("{:#?}\n{:?}", state.devices, state.microphone);
    assert_eq!(state.microphone.state, MicrophoneState::Ready);
    let ours = state.microphone.name.as_str();
    let [input, output] = [&state.devices.inputs, &state.devices.outputs].map(|devices| {
        assert!(devices.iter().all(|device| device.name != ours));
        let device = devices.iter().find(|device| device.name.contains(&room));
        device.expect(&room)
    });
    app.engine.choose_input(Some(input.id.clone()));

    let player = Player::start(&output.name, voice_in_noise());
    let listens = || app.engine.figures().is_some();
    nobody_is_recorded_without_a_reason(&app, ours, listens);
    others_hear_the_voice_without_the_noise(&app, &input.name, ours);
    let live = app.engine.state().live;
    println!("the loudspeakers are heard: {}", live.echo_active);
    if state.devices.outputs.iter().any(|device| device.default) {
        a_trial_is_recorded_and_played(&app);
    }
    drop(player);

    let begun = Instant::now();
    drop(app);
    println!("ended within {:.0} ms", 1e3 * begun.elapsed().as_secs_f64());
}

/// Temporary: what comes of recording each output.
pub fn probe() {
    let host = cpal::default_host();
    for device in host.devices().unwrap() {
        let name = device.description().unwrap().name().to_string();
        if !device.supports_output() || device.supports_input() {
            println!("{name}: not only an output");
            continue;
        }
        let (sender, answer) = std::sync::mpsc::channel();
        let inside = name.clone();
        thread::spawn(move || {
            let device = find(&inside, |device| {
                device.supports_output() && !device.supports_input()
            });
            let config = device.default_output_config().unwrap();
            println!("{inside}: {config:?}");
            let clock = Instant::now();
            let level = Arc::new(Mutex::new((0usize, 0.0f32)));
            let shared = level.clone();
            let take = move |samples: &[f32], _: &_| {
                let mut level = shared.lock().unwrap();
                level.0 += samples.len();
                level.1 = samples
                    .iter()
                    .fold(level.1, |most, sample| most.max(sample.abs()));
            };
            let stream = device.build_input_stream(config.config(), take, complain, None);
            println!(
                "{inside}: built after {:?}: {:?}",
                clock.elapsed(),
                stream.as_ref().err()
            );
            if let Ok(stream) = stream {
                println!(
                    "{inside}: play {:?} after {:?}",
                    stream.play(),
                    clock.elapsed()
                );
                let _player = Player::start(&inside, voice_in_noise());
                thread::sleep(Duration::from_secs(4));
                println!("{inside}: samples and loudest {:?}", level.lock().unwrap());
            }
            let _ = sender.send(());
        });
        let answer = answer.recv_timeout(Duration::from_secs(40));
        println!("{name}: {answer:?}");
    }
}

fn a_trial_is_recorded_and_played(app: &App) {
    app.engine.trial_record();
    let ready = |state: &State| state.trial.state == TrialState::Ready;
    app.wait("the trial is recorded", ready);
    app.engine.trial_play(Side::After, 0.8);
    app.wait("it plays", |state| state.trial.state == TrialState::Playing);
    app.wait("it has been played", ready);
    println!("a trial was recorded and played");
}
