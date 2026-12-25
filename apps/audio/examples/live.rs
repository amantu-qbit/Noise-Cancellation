//! Runs the engine from the command line and prints what it says.
//!
//! ```text
//! live [seconds] [option=value ...]
//! ```
//!
//! Without a number it runs until the input ends (Ctrl-D). The options:
//! `input=ID` and `output=ID` choose devices, `limit=DB`, `model=neural|statistical`,
//! `echo=on|off`, `voice=on|off`, `mine=on|off`, `every=on` (make the microphone of Quell the default),
//! `listen=on`, `trial=on` records and plays a trial first. With `meter=off` it is as if the window
//! were closed: the microphone is open only while an app uses the one of Quell.

use quell_audio::{Choices, Engine, Event, Meter, Model, Side, State, Status, TrialState};
use std::io::Read;
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::{Duration, Instant};

fn main() {
    let mut choices = Choices {
        every_app: false,
        ..Default::default()
    };
    let (mut seconds, mut listen, mut meter, mut trial) = (None, false, true, false);
    for argument in std::env::args().skip(1) {
        let (name, value) = argument.split_once('=').unwrap_or(("seconds", &argument));
        match (name, value) {
            ("seconds", value) => seconds = Some(value.parse().expect("a number of seconds")),
            ("input", id) => choices.input = Some(id.into()),
            ("output", id) => choices.output = Some(id.into()),
            ("limit", db) => choices.limit_db = db.parse().expect("a number of dB"),
            ("model", "neural") => choices.model = Model::Neural,
            ("model", "statistical") => choices.model = Model::Statistical,
            ("echo", value) => choices.echo = value == "on",
            ("voice", value) => choices.voice = value == "on",
            ("mine", value) => choices.only_mine = value == "on",
            ("every", value) => choices.every_app = value == "on",
            ("listen", value) => listen = value == "on",
            ("meter", value) => meter = value == "on",
            ("trial", value) => trial = value == "on",
            _ => panic!("what is {argument}?"),
        }
    }

    let (sender, events) = channel();
    let ended = sender.clone();
    let usual = std::env::temp_dir().join("quell-usual-microphone.json");
    let engine = Engine::new(choices, usual, move |event| {
        let _ = sender.send(Some(event));
    });
    engine.set_watched(meter);
    if trial {
        engine.trial_record();
    } else {
        engine.set_live(true);
        engine.set_listening(listen);
    }
    if seconds.is_none() {
        std::thread::spawn(move || {
            let _ = std::io::stdin().read_to_end(&mut Vec::new());
            let _ = ended.send(None);
        });
    }

    let begun = Instant::now();
    let mut last = engine.state();
    print(&last);
    let mut picture = None;
    let mut told = begun;
    while seconds.is_none_or(|seconds| begun.elapsed().as_secs_f64() < seconds) {
        match events.recv_timeout(Duration::from_millis(100)) {
            Ok(Some(Event::State(state))) => {
                if state.trial.state != last.trial.state {
                    println!("trial: {:?}", state.trial.state);
                    match (last.trial.state, state.trial.state) {
                        (TrialState::Recording, TrialState::Ready) => {
                            engine.trial_play(Side::Before, 0.0);
                        }
                        (TrialState::Playing, TrialState::Ready) => {
                            engine.trial_clear();
                            engine.set_live(true);
                            engine.set_listening(listen);
                        }
                        _ => {}
                    }
                }
                if state.trial.position > 0.5 && state.trial.side == Side::Before {
                    engine.trial_side(Side::After);
                }
                if state.devices != last.devices || state.live != last.live {
                    print(&state);
                }
                last = state;
            }
            Ok(Some(Event::Meter(meter))) => picture = Some(meter),
            Ok(Some(Event::Playback(_))) | Err(RecvTimeoutError::Timeout) => {}
            Ok(None) | Err(RecvTimeoutError::Disconnected) => break,
        }
        if told.elapsed() >= Duration::from_secs(1) {
            told = Instant::now();
            if let Some(figures) = engine.figures() {
                if let Some(Meter {
                    input,
                    output,
                    speech,
                    ..
                }) = &picture
                {
                    print!("{input:5.0} dB in, {output:5.0} dB out, speech {speech:.2} | ");
                }
                println!(
                    "{} Hz, {:.1} + {:.0} ms, {:.0} of them held back, {} echo, {:+.0} ppm, \
                     {} gaps, {:.2} % of a core",
                    figures.rate,
                    1e3 * figures.delay,
                    1e3 * figures.engine_delay,
                    1e3 * figures.held,
                    if figures.echo { "an" } else { "no" },
                    1e6 * figures.drift,
                    figures.gaps,
                    1e2 * figures.load,
                );
            }
        }
    }
    let begun = Instant::now();
    drop(engine);
    println!("ended within {:.0} ms", 1e3 * begun.elapsed().as_secs_f64());
}

fn print(state: &State) {
    for (what, devices) in [
        ("in", &state.devices.inputs),
        ("out", &state.devices.outputs),
    ] {
        for device in devices {
            let default = if device.default { " (default)" } else { "" };
            println!(
                "{what:>4}: {} [{:?}] {}{default}",
                device.name, device.kind, device.id
            );
        }
    }
    let live = &state.live;
    println!(
        "{:?}, microphone {:?}, listening {}, echo {}",
        live.status, state.microphone.state, live.listening, live.echo_active
    );
    if let (Status::Error, Some(error)) = (live.status, &live.error) {
        println!("{:?}: {}", error.code, error.message);
    }
}
