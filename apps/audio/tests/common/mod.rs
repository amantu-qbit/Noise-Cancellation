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

    /// Seconds of sound that the system did not hand over in time, and then never did.
    fn lost(&self) -> f64 {
        let latest = self.blocks.iter().rev().take(100);
        let late = latest.map(|&(now, count)| now - self.begun - count as f64 / RATE as f64);
        late.fold(f64::MAX, f64::min)
    }

    /// When the first sample would have been recorded, going by the sound that came from `from` on
    /// for `seconds`, in seconds of the clock, or `None` if some was lost in between. All that was
    /// lost before makes this later than `begun`.
    fn origin(&self, from: f64, seconds: f64) -> Option<f64> {
        // The quickest block of half a second did not have to wait.
        let around = |from: f64| {
            let there = |&&(now, _): &&(f64, usize)| (from..from + 0.5).contains(&now);
            let blocks = self.blocks.iter().filter(there);
            let origins = blocks.map(|&(now, count)| now - count as f64 / RATE as f64);
            origins.fold(f64::MAX, f64::min)
        };
        let (first, last) = (around(from), around(from + seconds - 0.5));
        ((last - first).abs() < 0.005).then_some(first)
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
#[cfg(not(target_os = "linux"))]
fn delay(early: &Heard, late: &Heard) -> f64 {
    delay_from(early, late, 2.0, 3)
}

/// The same for some seconds only, which begin so long after both have.
#[cfg(not(target_os = "linux"))]
fn delay_from(early: &Heard, late: &Heard, from: f64, seconds: usize) -> f64 {
    // The same second of time in both, and enough of what comes after it in the later one.
    let begin = early.begun.max(late.begun) + from;
    let place = |heard: &Heard| ((begin - heard.begun) * RATE as f64).round() as usize;
    let (early, late) = (&early.samples[place(early)..], &late.samples[place(late)..]);
    let count = seconds * RATE;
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

/// By how many seconds `late` is behind `early` in each stretch of two seconds in which nothing of
/// either was lost, so that a busy computer does not matter. Where too little is alike to tell, as
/// where nobody speaks, there is no answer.
fn delays(early: &Heard, late: &Heard) -> Vec<f64> {
    const STRETCH: f64 = 2.0;
    const MOST: usize = RATE / 2;
    let begin = early.begun.max(late.begun) + 2.0;
    let mut delays = Vec::new();
    for step in 0..20 {
        let from = begin + 0.5 * step as f64;
        let part = |heard: &Heard, seconds: f64| {
            // What comes from now on was recorded a little earlier.
            let origin = heard.origin(from, seconds + 0.5)?;
            let first = ((from - origin) * RATE as f64).round() as usize;
            let count = (seconds * RATE as f64) as usize;
            Some(heard.samples.get(first..first + count)?.to_vec())
        };
        let longer = STRETCH + MOST as f64 / RATE as f64;
        let (Some(sound), Some(there)) = (part(early, STRETCH), part(late, longer)) else {
            continue;
        };
        // Every 11th sample is enough to tell, and is quick.
        let sound: Vec<f32> = sound.into_iter().step_by(11).collect();
        let power: f32 = sound.iter().map(|x| x * x).sum();
        let alike = |shift: usize| {
            let (mut both, mut other) = (0.0, 0.0);
            for (i, x) in sound.iter().enumerate() {
                let y = there[shift + 11 * i];
                both += x * y;
                other += y * y;
            }
            both / (power * other).sqrt().max(1e-9)
        };
        let shifts = (0..MOST).step_by(8).map(|shift| (shift, alike(shift)));
        let best = shifts.max_by(|(_, a), (_, b)| a.total_cmp(b)).unwrap();
        if best.1 > 0.5 {
            delays.push(best.0 as f64 / RATE as f64);
        }
    }
    delays
}

#[test]
fn a_delay_is_found_between_the_holes() {
    let sound = voice_in_noise();
    // The blocks of a recording that is late by so many seconds, and has lost the numbered ones.
    let record = |late: f64, lost: &[usize]| {
        let mut heard = Heard::nothing();
        for block in 0..1300 {
            if !lost.contains(&(block / 5)) {
                let at = |i: usize| (block * 480 + i) as f64 - late * RATE as f64;
                let samples = (0..480).map(|i| sound[at(i).max(0.0) as usize % sound.len()]);
                let jitter = 0.003 * (block % 4) as f64;
                heard.extend(100.0 + 0.01 * (block + 1) as f64 + jitter, samples);
            }
        }
        heard
    };
    let whole = record(0.0, &[]);
    let holes = [
        record(0.0, &[10, 11, 71, 130]),
        record(0.0, &[41, 42, 43, 190]),
    ];
    for early in [&whole, &holes[0], &holes[1]] {
        for lost in [&[][..], &[12, 13, 160, 161, 162]] {
            for late in [0.06, 0.3] {
                let found = delays(early, &record(late, lost));
                assert!(!found.is_empty());
                let right = |found: &f64| (found - late).abs() < 0.002;
                assert!(found.iter().all(right), "{late}: {found:?}");
            }
        }
    }
    // Something is lost all the time: then nobody can tell.
    let often: Vec<usize> = (0..260).step_by(12).collect();
    assert!(delays(&whole, &record(0.06, &often)).is_empty());
}

/// How many seconds later the sound of a second is found again in what a microphone hears, where it
/// may be from 0.3 s before to 1 s after it, and how much of what is there it explains, from 0 to 1.
#[cfg(not(target_os = "linux"))]
fn whereabouts(played: &Heard, heard: &Heard, from: usize) -> (f64, f32) {
    let begin = played.begun.max(heard.begun) + from as f64;
    let place = |heard: &Heard| ((begin - heard.begun) * RATE as f64).round() as usize;
    let sound = &played.samples[place(played)..][..RATE];
    let (mut best, mut most) = (0, 0.0);
    for shift in (0..13 * RATE / 10).step_by(8) {
        let first = place(heard) + shift;
        let Some(there) = first
            .checked_sub(3 * RATE / 10)
            .and_then(|first| heard.samples.get(first..first + RATE))
        else {
            continue;
        };
        let sum = |x: &[f32], y: &[f32]| -> f32 {
            let pairs = x.iter().zip(y).step_by(5);
            pairs.map(|(x, y)| x * y).sum()
        };
        let alike = sum(sound, there) / (sum(sound, sound) * sum(there, there)).sqrt().max(1e-9);
        if alike > most {
            (best, most) = (shift, alike);
        }
    }
    (best as f64 / RATE as f64 - 0.3, most)
}

/// What the microphone hears of what the loudspeakers play: the way through the air, and what a
/// wall sends back.
fn echo_of(sound: &[f32]) -> Vec<f32> {
    let late = |i: usize, by: usize| sound[(i + sound.len() - by) % sound.len()];
    let echo = |i| 0.4 * late(i, RATE / 20) - 0.2 * late(i, RATE / 16);
    (0..sound.len()).map(echo).collect()
}

/// How much of what a microphone hears second by second is the echo that the sound has in the
/// room, from 0 to 1, wherever it is from 0.3 s before that sound to 0.5 s after it. Less than 1 is
/// left if the computer mixes up the sound on its way, and nobody can remove such an echo.
fn sameness(played: &Heard, heard: &Heard, room: impl Fn(&[f32]) -> Vec<f32>) -> Vec<f32> {
    let begin = played.begun.max(heard.begun) + 0.4;
    let place = |heard: &Heard| ((begin - heard.begun) * RATE as f64).round() as usize;
    let (sound, there) = (room(&played.samples), &heard.samples[place(heard)..]);
    let sound = &sound[place(played)..];
    let alike = |sound: &[f32], first: usize, step: usize| {
        let (mut both, mut own, mut other) = (0.0, 0.0, 0.0);
        for (x, y) in sound.iter().zip(&heard.samples[first..]).step_by(step) {
            both += x * y;
            own += x * x;
            other += y * y;
        }
        both / (own * other).sqrt().max(1e-9)
    };
    let seconds = sound.len().min(there.len().saturating_sub(RATE / 2)) / RATE;
    let second = |second: usize| {
        let sound = &sound[second * RATE..][..RATE];
        let early = place(heard) + second * RATE - 3 * RATE / 10;
        let best = |shifts: &mut dyn Iterator<Item = usize>, step| {
            let all = shifts.map(|shift| (shift, alike(sound, early + shift, step)));
            all.max_by(|(_, a), (_, b)| a.total_cmp(b)).unwrap()
        };
        let rough = best(&mut (0..8 * RATE / 10).step_by(4), 23).0;
        best(&mut (rough.saturating_sub(6)..rough + 7), 1).1
    };
    (0..seconds).map(second).collect()
}

#[test]
fn only_a_whole_echo_can_be_removed() {
    let sound = speech_like(&mut Rng::new(11), RATE as u32, 11 * RATE);
    let record = |sound: Vec<f32>| {
        let mut heard = Heard::nothing();
        heard.extend(100.0 + sound.len() as f64 / RATE as f64, sound.into_iter());
        heard
    };
    let played = record(sound.clone());
    let echo = echo_of(&sound);
    let shifted = |by: usize| [vec![0.0; by], echo.clone()].concat();
    let end = |list: &[f32]| list[6..10].iter().sum::<f32>() / 4.0;
    for late in [0, 1800] {
        let sound = shifted(late);
        // From the fifth second on it comes a little later than before, which is no excuse.
        let slipped = |i: usize| sound[if i > 5 * RATE { i - 800 } else { i }];
        let slipped = record((0..sound.len()).map(slipped).collect());
        for whole in [&record(sound.clone()), &slipped] {
            let (same, removed) = (sameness(&played, whole, echo_of), alone(&played, whole));
            println!("{late}: {same:.2?}, {removed:.0?} dB");
            assert!(same[6..].iter().all(|same| *same > 0.99));
            assert!(end(&removed) > 50.0);
        }
        // Or two thirds of each block are what was there a round of a cable's buffer before. This
        // is what a Mac did after it had been held up, and it never stopped.
        let old = |i: usize| i > 5 * RATE && i % 512 < 340;
        let torn = |i: usize| sound[if old(i) { i - 65_536 } else { i }];
        let torn = record((0..sound.len()).map(torn).collect());
        let (same, removed) = (sameness(&played, &torn, echo_of), alone(&played, &torn));
        println!("{late}: {same:.2?}, {removed:.0?} dB");
        assert!(same[..4].iter().all(|same| *same > 0.99));
        assert!(same[5..].iter().all(|same| *same < WHOLE));
        assert!(end(&removed) < 30.0);
    }
}

/// How much of an echo has to be the same for it to be a whole one.
const WHOLE: f32 = 0.9;

/// By how much the engine alone lowers the echo, second by second.
fn alone(played: &Heard, heard: &Heard) -> Vec<f32> {
    let begin = played.begun.max(heard.begun) + 0.1;
    let from = |heard: &Heard, begin: f64| {
        let place = ((begin - heard.begun) * RATE as f64).round() as usize;
        heard.samples[place..].to_vec()
    };
    // The loudspeakers come a little earlier, as the app hands them over.
    let (far, near) = (from(played, begin - 0.015), from(heard, begin));
    let config = quell::Config::new(RATE as u32).echo_cancellation(true);
    let mut denoiser = quell::Denoiser::new(config).unwrap();
    let mut clean = Vec::new();
    let mut out = vec![0.0; RATE / 100];
    for (far, near) in far
        .chunks_exact(out.len())
        .zip(near.chunks_exact(out.len()))
    {
        denoiser.play(far);
        denoiser.process_frame(near, &mut out);
        clean.extend_from_slice(&out);
    }
    let seconds = near.chunks(RATE).zip(clean.chunks(RATE));
    let lower =
        seconds.map(|(near, clean): (&[f32], &[f32])| 20.0 * (rms(near) / rms(clean)).log10());
    lower.collect()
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
    let mut tries = (0..4).map(|_| hear_the_voice(app, real, ours));
    assert!(tries.any(|fair| fair), "there is never a fair trial");
}

/// Try that, and return whether it was a fair trial. A computer that is far too busy loses some of
/// what is recorded here as well. If that never stops for two seconds, nobody can tell how late
/// the clean voice is.
fn hear_the_voice(app: &App, real: &str, ours: &str) -> bool {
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
    let delays = delays(&before, &after);
    let lost = [&before, &after].map(Heard::lost);
    println!(
        "pauses {:.0} dB lower, all of it {:.1} dB lower, {:.0?} ms later than the microphone",
        decibels(quiet[0] / quiet[1]),
        decibels(loud[0] / loud[1]),
        delays.iter().map(|delay| 1e3 * delay).collect::<Vec<_>>(),
    );
    println!("{:?}", app.engine.figures().unwrap());
    println!("the test itself has lost {lost:.3?} s of both");
    assert!(quiet[1] < 0.03 * quiet[0], "{quiet:?}");
    assert!(loud[1] > 0.5 * loud[0], "{loud:?}");
    // A voice repeats itself, so a single stretch may be taken for a neighbour. The middle one of
    // all is not.
    let mut sorted = delays.clone();
    sorted.sort_by(f64::total_cmp);
    let Some(usual) = sorted.get(sorted.len() / 2) else {
        return false;
    };
    assert!((0.01..0.2).contains(usual), "{delays:?}");
    true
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
    let tries = 0..4;
    let mut tries = tries.map(|_| hear_the_echo(app, loudspeakers, room, real, ours));
    assert!(tries.any(|fair| fair), "there is never a fair trial");
}

/// Try that, and return whether it was a fair trial. On a busy computer one of the players may fall
/// so far behind the other that the echo comes before its sound, which it does in no room. And a Mac
/// that was held up may hand out silence from then on instead of what the loudspeakers play, to us
/// as well as to Quell, or mix old sound into what the microphone hears.
fn hear_the_echo(app: &App, loudspeakers: &str, room: &str, real: &str, ours: &str) -> bool {
    let voice = speech_like(&mut Rng::new(11), RATE as u32, 11 * RATE);
    let mut players = vec![Player::start(loudspeakers, voice.clone())];
    if loudspeakers != room {
        players.push(Player::start(room, echo_of(&voice)));
    }
    let clock = Instant::now();
    let others = [real, ours].map(|name| Listener::start(name, clock));
    #[cfg(not(target_os = "linux"))]
    let played = Listener::to_output(loudspeakers, clock);
    // The canceller has to find out first how the sound gets from one to the other. It has to do so
    // again when a busy computer loses some of the sound, so it is given time for that.
    let begun = Instant::now();
    let last = |heard: &Heard| rms(&heard.samples[heard.samples.len() - 6 * RATE..]);
    let gone = |heard: &[Heard; 2]| {
        let [before, after] = heard;
        before.samples.len().min(after.samples.len()) > 14 * RATE
            && last(after) < 0.03 * last(before)
    };
    // What is looked at below is what has been found good here. A moment later the computer may lose
    // some of the sound again, and then the echo is back until the canceller has found it anew.
    let heard = loop {
        let heard = others.each_ref().map(|other| other.heard());
        if gone(&heard) || begun.elapsed() > Duration::from_secs(40) {
            break heard;
        }
        thread::sleep(Duration::from_millis(500));
    };
    #[cfg(target_os = "linux")]
    let fair = true;
    // If something is wrong, this says where to look.
    #[cfg(not(target_os = "linux"))]
    let fair = {
        let mut fair = true;
        let (played, mut echo) = (played.heard(), heard[0].clone());
        println!(
            "loudspeakers: {}, microphone: {}",
            played.pace(),
            echo.pace()
        );
        // The voice never pauses for as long as that.
        let silent = |second: &[f32]| rms(second) < 1e-6;
        if played.samples.rchunks(RATE).take(6).any(silent) {
            let again = Listener::to_output(loudspeakers, clock);
            thread::sleep(Duration::from_secs(2));
            println!(
                "whoever records the loudspeakers hears silence, and whoever begins now {}; \
                 the player was asked for sound {:.2} s ago",
                rms(&again.heard().samples),
                players[0].asked().elapsed().as_secs_f64()
            );
            fair = false;
        }
        if played.samples.len() > 8 * RATE {
            echo.begun += 0.1;
            let late = delay(&played, &echo) - 0.1;
            println!("the echo comes {:.0} ms after the sound", 1e3 * late);
            let length = played.samples.len().min(echo.samples.len()) / RATE;
            for from in [1, 4, 8, length - 9, length - 5] {
                let (late, alike) = whereabouts(&played, &heard[0], from);
                println!(
                    "after {from} s the echo comes {:.1} ms after the sound, {alike:.2} alike",
                    1e3 * late
                );
                fair &= late > -0.04 || alike < 0.3;
            }
            // Old sound in the echo is an excuse for what is left of it, but only then.
            let whole = |sound: &[f32]| match loudspeakers == room {
                true => sound.to_vec(),
                false => echo_of(sound),
            };
            let same = sameness(&played, &heard[0], whole);
            println!("so much of the echo is whole second by second: {same:.2?}");
            let torn = same.iter().rev().take(6).any(|same| *same < WHOLE);
            fair &= gone(&heard) || !torn;
            // What the engine makes of the same sound without the app around it.
            println!("the engine alone: {:.0?} dB", alone(&played, &heard[0]));
        }
        fair
    };
    let seconds = heard.each_ref().map(|heard| heard.samples.chunks(RATE));
    let [before, after] = seconds;
    let lower = |(before, after)| 20.0 * (rms(before) / rms(after)).log10();
    let lower: Vec<f32> = before.zip(after).map(lower).collect();
    println!("the echo is lower second by second: {lower:.0?}");
    let [before, after] = heard.each_ref().map(last);
    println!(
        "the echo is {:.0} dB lower, {:?}",
        20.0 * (before / after).log10(),
        app.engine.figures().unwrap()
    );
    assert!(before > 1e-3, "the microphone hears no echo: {before}");
    assert!(
        after < 0.03 * before || !fair,
        "{after} is left of {before}"
    );
    fair
}
