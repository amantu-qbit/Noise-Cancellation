//! A tour on a real Windows or macOS with two virtual cables. One of them is the Quell microphone.
//! The other stands in for the microphone of a person: what is played into it is what that hears.
//! Both have to be installed already, as CI does.

use super::*;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleFormat, Stream, SupportedStreamConfig};
use quell_audio::{MicrophoneState, Side, TrialState};
use std::sync::{Arc, Mutex};

/// Plays a sound to an output, again and again, until it is dropped.
pub struct Player {
    _stream: Stream,
    /// When the first sample was handed over, as the earliest block of all tells.
    begun: Arc<Mutex<Instant>>,
}

impl Player {
    pub fn start(output: &str, sound: Vec<f32>) -> Self {
        let device = find(output, Device::supports_output);
        let config = device.default_output_config().unwrap();
        let (step, channels) = shape(&config);
        let begun = Arc::new(Mutex::new(Instant::now() + LONG));
        let shared = begun.clone();
        let mut given = 0.0;
        let fill = move |samples: &mut [f32], _: &_| {
            let first = Instant::now() - Duration::from_secs_f64(given / RATE as f64);
            let mut begun = shared.lock().unwrap();
            *begun = first.min(*begun);
            for frame in samples.chunks_exact_mut(channels) {
                let place = given % sound.len() as f64;
                let next = (place as usize + 1) % sound.len();
                frame.fill(between(sound[place as usize], sound[next], place));
                given += step;
            }
        };
        let config = config.config();
        let stream = device.build_output_stream(config, fill, complain, None);
        Self {
            _stream: run(stream),
            begun,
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
        fits(device) && description.is_ok_and(|description| description.name().contains(name))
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

/// How long a cable takes by itself, from the program that plays to the one that records, and
/// whether it matters which of them comes first.
fn measure(cable: &str) {
    let clock = Instant::now();
    let sound = voice_in_noise();
    let listen = || Listener::start(cable, clock);
    let a_moment = || thread::sleep(Duration::from_secs(1));
    let print = |what: &str, player: &Player, listener: &Listener| {
        let enough = listener.heard().samples.len() + 6 * RATE;
        until("six seconds are heard", || {
            listener.heard().samples.len() > enough
        });
        let begun = player.begun.lock().unwrap().duration_since(clock);
        let played = Heard {
            samples: sound.repeat(3),
            begun: begun.as_secs_f64(),
        };
        let time = 1e3 * delay(&played, &listener.heard());
        println!("{cable} alone takes {time:.0} ms, {what}");
    };

    let player = Player::start(cable, sound.clone());
    a_moment();
    let listener = listen();
    print("if the player comes first", &player, &listener);
    drop(player);
    a_moment();
    let player = Player::start(cable, sound.clone());
    print("with a new player", &player, &listener);
    drop(listener);
    a_moment();
    let listener = listen();
    print("with a new listener", &player, &listener);
    drop((player, listener));
    a_moment();
    let listener = listen();
    a_moment();
    let player = Player::start(cable, sound.clone());
    print("if the listener comes first", &player, &listener);

    // A cable keeps what nobody has heard for whoever listens next.
    drop(player);
    let _silence = Player::start(cable, vec![0.0; RATE]);
    a_moment();
}

/// Try everything with the microphone whose name contains that in `QUELL_ROOM`.
pub fn tour() {
    let Ok(room) = std::env::var("QUELL_ROOM") else {
        println!("skipped: QUELL_ROOM does not say which cable stands in for a microphone");
        return;
    };
    measure(&room);
    if cfg!(windows) {
        measure("VB-Audio Virtual Cable");
    }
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
    the_loudspeakers_are_heard(&app);
    if state.devices.outputs.iter().any(|device| device.default) {
        a_trial_is_recorded_and_played(&app);
    }
    drop(player);

    let begun = Instant::now();
    drop(app);
    println!("ended within {:.0} ms", 1e3 * begun.elapsed().as_secs_f64());
}

/// Unless they are our own cable, or on a Mac in one device with a microphone. A Mac asks somebody
/// first whether it may.
fn the_loudspeakers_are_heard(app: &App) {
    let device = cpal::default_host().default_output_device();
    let apart = device.is_some_and(|device| cfg!(windows) || !device.supports_input());
    let possible = apart && !app.engine.state().microphone.plays_system;
    app.wait("the loudspeakers are heard if that is possible", |state| {
        state.live.echo_active == possible
    });
    println!("the loudspeakers are heard: {possible}");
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
