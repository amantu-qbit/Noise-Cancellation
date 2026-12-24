//! What all tours through the engine have in common: a voice in noise goes into a microphone, and
//! another app listens to the Quell microphone.

#[cfg(not(target_os = "linux"))]
pub mod cables;
#[cfg(target_os = "linux")]
pub mod server;

#[cfg(not(target_os = "linux"))]
use cables::{Listener, Player};
use quell::synth::{mix_at_snr, rms, speech_like, white_noise, Rng};
use quell_audio::{Choices, Engine, State, Status};
#[cfg(target_os = "linux")]
use server::{Listener, Player};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

const RATE: usize = 48_000;

/// The longest that anything may take on a computer that has other things to do as well.
const LONG: Duration = Duration::from_secs(30);

fn until(what: &str, mut right: impl FnMut() -> bool) {
    let begun = Instant::now();
    while !right() {
        assert!(begun.elapsed() < LONG, "never: {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// What another app has recorded from a microphone.
#[derive(Clone)]
pub struct Heard {
    samples: Vec<f32>,
    /// When the first sample was recorded, as the quickest block of all tells.
    begun: f64,
    /// When each block came, and how many samples had come by then.
    blocks: Vec<(f64, usize)>,
}

impl Heard {
    fn nothing() -> Self {
        Self {
            samples: Vec::new(),
            begun: f64::MAX,
            blocks: Vec::new(),
        }
    }

    /// Add what has just arrived.
    fn extend(&mut self, now: f64, samples: impl Iterator<Item = f32>) {
        self.samples.extend(samples);
        let length = self.samples.len() as f64 / RATE as f64;
        self.begun = self.begun.min(now - length);
        self.blocks.push((now, self.samples.len()));
    }

    /// In what blocks the sound came.
    #[cfg(not(target_os = "linux"))]
    fn pace(&self) -> String {
        let pairs = self.blocks.windows(2);
        let (mut pauses, mut lengths): (Vec<f64>, Vec<f64>) = pairs
            .map(|pair| {
                let samples = pair[1].1 - pair[0].1;
                (pair[1].0 - pair[0].0, samples as f64 / RATE as f64)
            })
            .unzip();
        let spread = |list: &mut Vec<f64>| {
            list.sort_by(f64::total_cmp);
            let at = |part: f64| 1e3 * list[(part * (list.len() - 1) as f64) as usize];
            format!("{:.1} to {:.1} to {:.1} ms", at(0.01), at(0.5), at(1.0))
        };
        if pauses.is_empty() {
            return "nothing".into();
        }
        let late = |&(now, count): &(f64, usize)| now - self.begun - count as f64 / RATE as f64;
        format!(
            "blocks of {} every {}, first and last late by {:.1} and {:.1} ms",
            spread(&mut lengths),
            spread(&mut pauses),
            1e3 * late(&self.blocks[0]),
            1e3 * late(&self.blocks[self.blocks.len() - 1]),
        )
    }
}

/// By how many seconds `late` is behind `early`.
fn delay(early: &Heard, late: &Heard) -> f64 {
    // The same second of time in both, and enough of what comes after it in the later one.
    let begin = early.begun.max(late.begun) + 2.0;
    let place = |heard: &Heard| ((begin - heard.begun) * RATE as f64).round() as usize;
    let (early, late) = (&early.samples[place(early)..], &late.samples[place(late)..]);
    let count = 3 * RATE;
    let alike = |shift: usize| {
        early[..count]
            .iter()
            .zip(&late[shift..])
            .step_by(5)
            .map(|(a, b)| a * b)
            .sum::<f32>()
    };
    let shifts = 0..RATE / 4;
    shifts
        .max_by(|&a, &b| alike(a).total_cmp(&alike(b)))
        .unwrap() as f64
        / RATE as f64
}

/// Level of the quietest tenth of a second.
fn quietest(samples: &[f32]) -> f32 {
    samples
        .as_chunks::<{ RATE / 10 }>()
        .0
        .iter()
        .map(|tenth| rms(tenth))
        .fold(f32::MAX, f32::min)
}

/// The engine as an app has it.
struct App {
    engine: Engine,
}

impl App {
    /// One that leaves the default microphone alone.
    fn new() -> Self {
        Self::with(false)
    }

    fn with(every_app: bool) -> Self {
        let choices = Choices {
            every_app,
            ..Default::default()
        };
        let engine = Engine::new(choices, usual(), |_| {});
        Self { engine }
    }

    /// Wait for a state that is right.
    fn wait(&self, what: &str, right: impl Fn(&State) -> bool) -> State {
        let begun = Instant::now();
        loop {
            let state = self.engine.state();
            if right(&state) {
                return state;
            }
            assert!(begun.elapsed() < LONG, "never: {what}, but {state:?}");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

/// The file for what the default microphone was before.
fn usual() -> PathBuf {
    std::env::temp_dir().join(format!("quell-test-usual-{}.json", std::process::id()))
}

fn running(state: &State) -> bool {
    state.live.status == Status::Running
}

/// The real microphone is open only while somebody needs it, which `listens` tells.
fn nobody_is_recorded_without_a_reason(app: &App, ours: &str, listens: impl Fn() -> bool) {
    app.engine.set_watched(false);
    for (on, idle) in [(true, Status::Waiting), (false, Status::Off)] {
        app.engine.set_live(on);
        app.wait("nobody needs it", |state| state.live.status == idle);
        until("it is closed", || !listens());
        // What was played last fades out.
        thread::sleep(Duration::from_millis(300));
        let clock = Instant::now();
        let call = Listener::start(ours, clock);
        until("a call has sound", || rms(&call.heard().samples) > 1e-6);
        let time = 1e3 * clock.elapsed().as_secs_f64();
        println!("on: {on}, and a call has sound after {time:.0} ms");
        assert!(app.engine.state().microphone.in_use && listens());
        drop(call);
        app.wait("the call is over", |state| !state.microphone.in_use);
    }
    app.engine.set_watched(true);
}

/// Ten seconds of a voice, and one of nothing but the noise that is in all of it.
fn voice_in_noise() -> Vec<f32> {
    let mut rng = Rng::new(5);
    let voice = speech_like(&mut rng, RATE as u32, 10 * RATE);
    let mut sound = mix_at_snr(&voice, &white_noise(&mut rng, voice.len(), 0.1), 15.0);
    sound.extend(white_noise(&mut rng, RATE, quietest(&sound)));
    let loudest = sound
        .iter()
        .fold(0.0f32, |most, sample| most.max(sample.abs()));
    sound.iter_mut().for_each(|sample| *sample *= 0.5 / loudest);
    sound
}

/// Compare what others hear from the Quell microphone, `ours`, with what the real one hears.
fn others_hear_the_voice_without_the_noise(app: &App, real: &str, ours: &str) {
    let clock = Instant::now();
    app.engine.set_live(true);
    let state = app.wait("it runs", running);
    println!("runs after {:.0} ms", 1e3 * clock.elapsed().as_secs_f64());
    assert_eq!(state.live.error, None);
    let others = [real, ours].map(|name| Listener::start(name, clock));
    until("twelve seconds are heard", || {
        others
            .iter()
            .all(|other| other.heard().samples.len() > 12 * RATE)
    });
    let [before, after] = others.map(|other| other.heard());
    let quiet = [&before, &after].map(|heard| quietest(&heard.samples[2 * RATE..]));
    let loud = [&before, &after].map(|heard| rms(&heard.samples[2 * RATE..]));
    let decibels = |ratio: f32| 20.0 * ratio.log10();
    let delay = delay(&before, &after);
    println!(
        "pauses {:.0} dB lower, all of it {:.1} dB lower, {:.0} ms later than the microphone",
        decibels(quiet[0] / quiet[1]),
        decibels(loud[0] / loud[1]),
        1e3 * delay,
    );
    println!("{:?}", app.engine.figures().unwrap());
    assert!(quiet[1] < 0.03 * quiet[0], "{quiet:?}");
    assert!(loud[1] > 0.5 * loud[0], "{loud:?}");
    assert!((0.01..0.2).contains(&delay));
}

/// How much louder the pauses are for a program that has not been told what to record from than for
/// `real`, the microphone, while that hears a voice in noise.
fn noise_by_default(real: &str) -> f32 {
    let clock = Instant::now();
    let both = [Listener::to_default(clock), Listener::start(real, clock)];
    until("twelve seconds are heard", || {
        both.iter()
            .all(|listener| listener.heard().samples.len() > 12 * RATE)
    });
    let [default, real] = both.map(|listener| {
        let samples = listener.heard().samples;
        // Somebody speaks for most of the time. That is not to be missing.
        assert!(rms(&samples[RATE..]) > 1e-3, "nothing is heard");
        quietest(&samples[RATE..])
    });
    println!(
        "the pauses are {:.0} dB louder by default",
        20.0 * (default / real).log10()
    );
    default / real
}

/// Somebody at the other end of a call speaks. The loudspeakers play it, and `real`, the microphone
/// that hears what is played to `room`, hears it once more. From `ours` nobody shall.
fn the_echo_is_removed(app: &App, loudspeakers: &str, room: &str, real: &str, ours: &str) {
    let voice = speech_like(&mut Rng::new(11), RATE as u32, 11 * RATE);
    let mut players = vec![Player::start(loudspeakers, voice.clone())];
    if loudspeakers != room {
        // The way through the air, and what a wall sends back.
        let late = |i: usize, by: usize| voice[(i + voice.len() - by) % voice.len()];
        let echo = |i: usize| 0.4 * late(i, RATE / 20) - 0.2 * late(i, RATE / 16);
        players.push(Player::start(room, (0..voice.len()).map(echo).collect()));
    }
    let clock = Instant::now();
    let others = [real, ours].map(|name| Listener::start(name, clock));
    #[cfg(not(target_os = "linux"))]
    let played = Listener::to_output(loudspeakers, clock);
    // The canceller has to find out first how the sound gets from one to the other.
    until("fourteen seconds are heard", || {
        others
            .iter()
            .all(|other| other.heard().samples.len() > 14 * RATE)
    });
    let heard = others.map(|other| other.heard());
    // If something is wrong, this says where to look.
    #[cfg(not(target_os = "linux"))]
    {
        let (played, mut echo) = (played.heard(), heard[0].clone());
        println!(
            "loudspeakers: {}, microphone: {}",
            played.pace(),
            echo.pace()
        );
        if played.samples.len() > 8 * RATE {
            echo.begun += 0.1;
            let late = delay(&played, &echo) - 0.1;
            println!("the echo comes {:.0} ms after the sound", 1e3 * late);
        }
    }
    let seconds = heard.each_ref().map(|heard| heard.samples.chunks(RATE));
    let [before, after] = seconds;
    let lower = |(before, after)| 20.0 * (rms(before) / rms(after)).log10();
    let lower: Vec<f32> = before.zip(after).map(lower).collect();
    println!("the echo is lower second by second: {lower:.0?}");
    let [before, after] = heard.map(|heard| {
        let samples = heard.samples;
        rms(&samples[samples.len() - 6 * RATE..])
    });
    println!(
        "the echo is {:.0} dB lower, {:?}",
        20.0 * (before / after).log10(),
        app.engine.figures().unwrap()
    );
    assert!(before > 1e-3, "the microphone hears no echo: {before}");
    assert!(after < 0.03 * before, "{after} is left of {before}");
}
