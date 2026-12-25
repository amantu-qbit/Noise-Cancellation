//! The engine on a computer whose devices do whatever is bad.

use super::fake::{Computer, Quirks, Room, NOISE, OURS, SOFT};
use super::*;
use crate::clock;
use crate::sound::Own;
use crate::state::*;
use quell::synth::rms;
use quell::wav::{WavReader, WavSpec, WavWriter};
use std::ops::Range;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::channel;
use std::thread::sleep;

/// The longest that anything may take on a computer that has other things to do as well.
const LONG: f64 = 20.0;

/// Choices that leave the speakers and the default microphone alone.
fn quiet() -> Choices {
    Choices {
        echo: false,
        every_app: false,
        ..Default::default()
    }
}

/// An engine on a pretended computer, and everything that it has told.
struct Bench {
    engine: Option<Engine>,
    computer: Computer,
    told: Arc<Mutex<Vec<(f64, Event)>>>,
    folder: PathBuf,
}

impl std::ops::Deref for Bench {
    type Target = Engine;
    fn deref(&self) -> &Engine {
        self.engine.as_ref().unwrap()
    }
}

impl Bench {
    fn new() -> Self {
        Self::with(quiet(), |_| {})
    }

    fn with(choices: Choices, prepare: impl FnOnce(&mut Room)) -> Self {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Relaxed);
        let name = format!("quell-test-engine-{}-{number}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let computer = Computer::default();
        prepare(&mut computer.room());
        let told = Arc::new(Mutex::new(Vec::new()));
        let events = told.clone();
        let on_event = move |event| events.lock().unwrap().push((clock::now(), event));
        let (sound, microphone) = (Arc::new(computer.clone()), Arc::new(computer.clone()));
        let places = [folder.join("unsaved"), folder.join("usual.json")];
        let engine = Engine::with(sound, microphone, places, choices, on_event);
        let (sender, done) = channel();
        engine.microphone_check(move || sender.send(()).unwrap());
        done.recv_timeout(Duration::from_secs_f64(LONG))
            .expect("somebody looks for devices");
        Self {
            engine: Some(engine),
            computer,
            told,
            folder,
        }
    }

    /// Wait until the state is as it should be.
    fn until(&self, what: &str, right: impl Fn(&State) -> bool) -> State {
        let begun = clock::now();
        loop {
            let state = self.state();
            if right(&state) {
                return state;
            }
            let State {
                live,
                microphone,
                trial,
                playing,
                ..
            } = &state;
            let now = (live, microphone.state, trial.state, trial.position, playing);
            // A copy, since the devices cannot go on while somebody looks around in the room.
            let open = self.computer.room().open.clone();
            assert!(
                clock::now() - begun < LONG,
                "never: {what}, but {now:?} with {open:?} and {:?}",
                self.figures()
            );
            sleep(Duration::from_millis(2));
        }
    }

    fn until_running(&self) -> State {
        self.until("it runs", |state| state.live.status == Status::Running)
    }

    fn until_error(&self, code: Code) -> Problem {
        let state = self.until("there is an error", |state| {
            state
                .live
                .error
                .as_ref()
                .is_some_and(|error| error.code == code)
        });
        assert_eq!(state.live.status, Status::Error);
        state.live.error.unwrap()
    }

    /// Wait until the open streams are those to these devices.
    fn until_open(&self, expected: &[&str]) {
        let mut expected: Vec<_> = expected.iter().map(|id| id.to_string()).collect();
        expected.sort();
        self.until(&format!("{expected:?} are open"), |_| {
            let mut open = self.computer.room().open.clone();
            open.sort();
            open == expected
        });
    }

    /// Wait until an output plays without a hole what is quieter than the microphone by so many dB.
    fn until_quieter(&self, id: &str, wanted: Range<f32>) {
        let length = || self.computer.room().played.get(id).map_or(0, Vec::len);
        let begun = clock::now();
        loop {
            let end = length() + 9600;
            self.until("something is played", |_| length() >= end);
            let sound = self.computer.room().played[id][end - 9600..end].to_vec();
            let whole = sound.chunks(480).all(|block| rms(block) > 0.0);
            let removed = 20.0 * (NOISE / rms(&sound)).log10();
            if whole && wanted.contains(&removed) {
                return;
            }
            assert!(
                clock::now() - begun < LONG,
                "{removed} dB instead of {wanted:?}"
            );
        }
    }

    /// How much louder than a soft voice is what others hear of it in the next `seconds`, in dB.
    fn lift(&self, seconds: usize) -> f32 {
        let length = || self.computer.room().played.get(OURS[0]).map_or(0, Vec::len);
        let begin = length();
        let end = begin + seconds * 48_000;
        self.until("something is played", |_| length() >= end);
        20.0 * (rms(&self.computer.room().played[OURS[0]][begin..end]) / SOFT).log10()
    }

    /// Wait until the engine has done everything that it was told so far.
    fn until_done(&self) {
        let (sender, done) = channel();
        self.mail.send(move |_| sender.send(()).unwrap());
        done.recv_timeout(Duration::from_secs_f64(LONG))
            .expect("the engine works");
    }

    /// End the app, without waiting for anything that hangs.
    fn quit(&mut self) {
        let begun = clock::now();
        self.engine = None;
        let time = clock::now() - begun;
        assert!(time < 2.0, "it took {time} s to end");
    }

    fn file(&self, name: &str, seconds: f64) -> PathBuf {
        let path = self.folder.join(name);
        std::fs::create_dir_all(&self.folder).unwrap();
        let file = std::fs::File::create(&path).unwrap();
        let mut writer = WavWriter::new(file, WavSpec::pcm16(48_000, 1)).unwrap();
        let mut rng = quell::synth::Rng::new(7);
        let count = (48_000.0 * seconds) as usize;
        writer
            .write_samples(&quell::synth::white_noise(&mut rng, count, NOISE))
            .unwrap();
        writer.finalize().unwrap();
        path
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        self.engine = None;
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

#[test]
fn it_runs_and_stops() {
    let mut bench = Bench::new();
    let state = bench.state();
    assert_eq!((state.live.on, state.live.status), (false, Status::Off));
    let ids = |list: &[Device]| list.iter().map(|d| d.id.clone()).collect::<Vec<_>>();
    assert_eq!(ids(&state.devices.inputs), ["mic", "usb"]);
    assert_eq!(ids(&state.devices.outputs), ["speaker", "headset"]);
    assert_eq!(state.microphone.state, MicrophoneState::Ready);
    assert!(
        bench.computer.room().open.is_empty(),
        "nobody is recorded without a reason"
    );
    assert!(bench.figures().is_none());

    bench.set_live(true);
    let state = bench.until_running();
    assert!(state.live.on && state.live.error.is_none() && !state.live.echo_active);
    bench.until_open(&["mic", OURS[0]]);
    bench.until_quieter(OURS[0], 20.0..f32::INFINITY);
    // They are renewed now and then, so the first may be from before anything was played.
    bench.until("the figures tell the delay", |_| {
        bench.figures().is_some_and(|figures| figures.delay > 0.0)
    });
    let figures = bench.figures().unwrap();
    assert_eq!(figures.rate, 48_000);
    assert_eq!(figures.engine_delay, 0.02);
    assert!(figures.delay < 0.2, "{figures:?}");

    bench.set_live(false);
    let state = bench.until("it is off", |state| state.live.status == Status::Off);
    assert!(!state.live.on);
    bench.until_open(&[]);
    // What it played last fades out.
    let end = bench.computer.room().played[OURS[0]].len() - 480;
    assert!(rms(&bench.computer.room().played[OURS[0]][end..]) < 1e-6);
    bench.quit();
    assert_eq!(
        bench.computer.room().microphone,
        MicrophoneState::Missing,
        "nothing is left"
    );
}

#[test]
fn the_microphone_is_open_only_while_somebody_needs_it() {
    let bench = Bench::new();
    let opened = || bench.computer.room().opened;
    let call = |begins: bool| bench.computer.room().used = begins;
    let waits = |state: &State| state.live.status == Status::Waiting;
    bench.set_watched(false);
    bench.set_live(true);
    let state = bench.until("it waits", waits);
    assert!(state.live.on && !state.microphone.in_use);
    bench.until_open(&[]);
    assert_eq!(opened(), 0);

    call(true);
    assert!(bench.until_running().microphone.in_use);
    bench.until_open(&["mic", OURS[0]]);
    bench.until_quieter(OURS[0], 20.0..f32::INFINITY);
    // The app closes the microphone and opens it again.
    let before = opened();
    call(false);
    let state = bench.until("nobody records", |state| !state.microphone.in_use);
    assert_eq!(state.live.status, Status::Running);
    call(true);
    bench.until("it is used again", |state| state.microphone.in_use);
    assert_eq!(opened(), before);
    call(false);
    bench.until("it waits again", waits);
    bench.until_open(&[]);

    // Whoever looks at the window wants to see what Quell hears.
    bench.set_watched(true);
    bench.until_running();
    // And whoever listens to it, or has it sent elsewhere, wants it whether anybody looks or not.
    bench.set_listening(true);
    bench.until("it is heard", |state| state.live.listening);
    bench.set_watched(false);
    bench.until_done();
    assert_eq!(bench.until_running().live.status, Status::Running);
    bench.set_listening(false);
    bench.until("it waits", waits);
    bench.choose_output(Some("headset".into()));
    bench.until_running();
    bench.until_open(&["mic", "headset"]);
    bench.choose_output(None);
    bench.until("it waits", waits);
    bench.until_open(&[]);
}

#[test]
fn trouble_is_told_when_it_matters() {
    let bench = Bench::new();
    let refuse = |problem| bench.computer.room().quirks("mic").refuses = problem;
    refuse(Some(Problem::new(Code::Permission, "No.")));
    bench.set_watched(false);
    bench.set_live(true);
    let state = bench.until("it waits", |state| state.live.status == Status::Waiting);
    assert_eq!(state.live.error, None);
    bench.computer.room().used = true;
    bench.until_error(Code::Permission);
    // Whoever switches Quell off is not heard any better.
    bench.set_live(false);
    let state = bench.until("it is off", |state| !state.live.on);
    assert_eq!(state.live.status, Status::Error);
    refuse(None);
    bench.until("all is well", |state| state.live.status == Status::Off);
    bench.until_open(&["mic", OURS[0]]);
    bench.computer.room().used = false;
    bench.until_open(&[]);
    assert_eq!(bench.state().live.error, None);
}

#[test]
fn switched_off_it_still_lets_people_be_heard() {
    let bench = Bench::new();
    bench.computer.room().used = true;
    bench.set_live(true);
    bench.until_running();
    bench.until_quieter(OURS[0], 20.0..f32::INFINITY);
    let opened = bench.computer.room().opened;
    bench.set_live(false);
    let state = bench.until("it is off", |state| state.live.status == Status::Off);
    assert!(!state.live.on && state.live.error.is_none());
    bench.until_quieter(OURS[0], -0.5..0.5);
    bench.set_live(true);
    bench.until_quieter(OURS[0], 20.0..f32::INFINITY);
    assert_eq!(bench.computer.room().opened, opened, "without a break");
    // Also when the call begins while Quell is off, and only as long as the call lasts.
    bench.computer.room().used = false;
    bench.set_live(false);
    bench.until_open(&[]);
    bench.computer.room().used = true;
    bench.until_open(&["mic", OURS[0]]);
    bench.until_quieter(OURS[0], -0.5..0.5);
    // Not to an output of the person's own choice.
    bench.choose_output(Some("headset".into()));
    bench.until_open(&[]);
}

#[test]
fn it_tells_what_is_new_and_nothing_else() {
    let bench = Bench::new();
    let count = |meter: bool| {
        let told = bench.told.lock().unwrap();
        told.iter()
            .filter(|(_, event)| matches!(event, Event::Meter(_)) == meter)
            .count()
    };
    bench.set_live(true);
    bench.until_running();
    // After the first word.
    sleep(Duration::from_millis(300));
    let before = [count(false), count(true)];
    let begun = clock::now();
    sleep(Duration::from_secs(2));
    // A computer that has other things to do draws fewer of them in a second, never more.
    bench.until("pictures go on", |_| count(true) >= before[1] + 20);
    assert_eq!(count(false), before[0], "nothing has changed");
    let pictures = count(true) - before[1];
    let seconds = clock::now() - begun;
    assert!(
        pictures as f64 <= 35.0 * seconds,
        "{pictures} pictures in {seconds} seconds"
    );
    bench.set_watched(false);
    bench.until_done();
    let before = count(true);
    sleep(Duration::from_millis(300));
    assert_eq!(count(true), before);
    // A slider that is moved quickly.
    for step in 0..200 {
        bench.set_limit(10.0 + step as f32 * 0.1);
        sleep(Duration::from_millis(5));
    }
    bench.until("the last value has arrived", |state| {
        state.live.limit_db == 29.9
    });
    let told = bench.told.lock().unwrap();
    let states = told
        .iter()
        .filter(|(_, event)| matches!(event, Event::State(_)));
    let times: Vec<f64> = states.map(|(time, _)| *time).collect();
    let most = (times[times.len() - 1] - times[0]) / 0.03 + 2.0;
    assert!(times.len() > 10 && times.len() as f64 <= most, "{times:?}");
    assert!(told.iter().all(|(_, event)| match event {
        Event::State(state) => state.live.limit_db >= 6.0,
        Event::Meter(meter) => meter.input < 0.0 && meter.before.len() == BANDS,
        Event::Playback(_) => false,
    }));
}

#[test]
fn without_a_microphone_it_waits_for_one() {
    let bench = Bench::with(quiet(), |room| {
        room.devices.inputs.retain(|device| device.id == OURS[1]);
        room.set_default_input(OURS[1]);
    });
    bench.set_live(true);
    let problem = bench.until_error(Code::NoMicrophone);
    assert_eq!(problem.message, "No microphone is connected.");
    assert!(bench.computer.room().open.is_empty());
    let usb = Room::default().devices.inputs.swap_remove(1);
    bench.computer.room().devices.inputs.push(usb);
    let state = bench.until_running();
    assert!(state.live.error.is_none() && state.devices.inputs[0].default);
    bench.until_open(&["usb", OURS[0]]);
}

#[test]
fn a_chosen_microphone_is_lost_and_comes_back() {
    let choices = Choices {
        input: Some("usb".into()),
        ..quiet()
    };
    let bench = Bench::with(choices, |_| {});
    bench.set_live(true);
    bench.until_running();
    bench.until_open(&["usb", OURS[0]]);
    let device = bench.computer.room().unplug("usb");
    let problem = bench.until_error(Code::MicrophoneLost);
    assert_eq!(problem.message, "The microphone “USB” was disconnected.");
    bench.until_open(&[]);
    assert_eq!(
        bench.state().live.input.as_deref(),
        Some("usb"),
        "it is still the chosen one"
    );
    bench.computer.room().devices.inputs.push(device);
    bench.until_running();
    bench.until_open(&["usb", OURS[0]]);
    // The person takes another one.
    bench.choose_input(None);
    bench.until_open(&["mic", OURS[0]]);
    bench.until_running();
}

#[test]
fn the_default_is_followed_but_never_to_our_own_microphone() {
    let bench = Bench::new();
    bench.set_live(true);
    bench.until_open(&["mic", OURS[0]]);
    bench.computer.room().set_default_input("usb");
    bench.until_open(&["usb", OURS[0]]);
    bench.until_running();
    bench.computer.room().set_default_input(OURS[1]);
    sleep(Duration::from_millis(2500));
    bench.until_running();
    bench.until_open(&["usb", OURS[0]]);
    let inputs = bench.state().devices.inputs;
    assert!(inputs
        .iter()
        .all(|device| device.default == (device.id == "usb")));
    // The one in use disappears, and there is another one.
    bench.computer.room().unplug("usb");
    bench.until_open(&["mic", OURS[0]]);
    bench.until_running();
}

/// Choices with which the Quell microphone is the default.
fn everywhere() -> Choices {
    Choices {
        every_app: true,
        ..quiet()
    }
}

fn default_input(bench: &Bench) -> String {
    let [inputs, _] = bench.computer.room().defaults();
    assert_eq!(inputs.general, inputs.calls);
    inputs.general.unwrap()
}

#[test]
fn every_app_hears_the_clean_voice_until_quell_ends() {
    let mut bench = Bench::with(everywhere(), |_| {});
    let state = bench.state();
    assert!(state.live.every_app && state.live.every_app_active);
    assert_eq!(default_input(&bench), OURS[1]);
    // Off or on, with an app that records from the default: never from ourselves.
    bench.computer.room().used = true;
    bench.until_open(&["mic", OURS[0]]);
    bench.set_live(true);
    bench.until_running();
    bench.until_quieter(OURS[0], 20.0..f32::INFINITY);
    let state = bench.state();
    let default = state.devices.inputs.iter().find(|device| device.default);
    assert_eq!(default.unwrap().id, "mic", "it is still the usual one");
    assert!(state.live.input.is_none() && state.live.every_app_active);

    // A headset is plugged in, and Windows turns to it.
    bench.computer.room().set_default_input("usb");
    bench.until_open(&["usb", OURS[0]]);
    bench.until("it is the default again", |state| {
        state.live.every_app_active
    });
    assert_eq!(default_input(&bench), OURS[1]);
    bench.quit();
    assert_eq!(default_input(&bench), "usb");
}

#[test]
fn ours_is_the_default_only_while_it_has_sound() {
    let bench = Bench::with(everywhere(), |room| {
        room.microphone = MicrophoneState::Missing;
    });
    let active = |on: bool| {
        bench.until(&format!("it is the default: {on}"), |state| {
            state.live.every_app_active == on
        });
        assert!(bench.state().live.every_app);
        assert_eq!(default_input(&bench), if on { OURS[1] } else { "mic" });
    };
    active(false);
    let (sender, done) = channel::<Result<(), Problem>>();
    let wait = || {
        let done = done.recv_timeout(Duration::from_secs_f64(LONG));
        done.unwrap().unwrap();
    };
    let installed = sender.clone();
    bench.microphone_install(move |result| installed.send(result).unwrap());
    wait();
    active(true);
    bench.choose_output(Some("headset".into()));
    active(false);
    bench.choose_output(None);
    active(true);
    bench.microphone_remove(move |result| sender.send(result).unwrap());
    wait();
    active(false);
}

#[test]
fn whoever_cannot_be_heard_gets_the_usual_microphone_back() {
    let bench = Bench::with(everywhere(), |_| {});
    let refuse = |id: &str, problem| bench.computer.room().quirks(id).refuses = problem;
    let silent = |code: Code| {
        bench.until("the usual one is the default", |state| {
            let error = state.live.error.as_ref().map(|error| error.code);
            !state.live.every_app_active && error == Some(code)
        });
        assert_eq!(default_input(&bench), "mic");
        assert!(bench.state().live.every_app, "nobody has insisted");
    };
    // An app wants to record while Quell itself is off, and stops when it hears nothing. So does
    // one after it.
    for (id, code) in [("mic", Code::Permission), (OURS[0], Code::Busy)] {
        bench.until("ours is the default", |state| state.live.every_app_active);
        refuse(id, Some(Problem::new(code, "No.")));
        bench.computer.room().used = true;
        silent(code);
        bench.computer.room().used = false;
        // Longer than an app counts as recording after it has stopped.
        sleep(Duration::from_secs(4));
        silent(code);
        refuse(id, None);
        bench.until("ours is the default again", |state| {
            state.live.every_app_active && state.live.error.is_none()
        });
        assert_eq!(default_input(&bench), OURS[1]);
        // The microphone was open only to see that it works.
        bench.until_open(&[]);
    }

    bench.set_live(true);
    bench.choose_input(Some("usb".into()));
    bench.until_open(&["usb", OURS[0]]);
    let usb = bench.computer.room().unplug("usb");
    silent(Code::MicrophoneLost);
    bench.computer.room().devices.inputs.push(usb);
    bench.until("it is all right", |state| {
        state.live.every_app_active && state.live.status == Status::Running
    });
}

#[test]
fn a_stream_that_breaks_off_for_a_moment_changes_no_default() {
    let bench = Bench::with(everywhere(), |_| {});
    bench.set_live(true);
    bench.until_running();
    let changes = bench.computer.room().changes;
    let mic = bench.computer.room().unplug("mic");
    bench.computer.room().devices.inputs.insert(0, mic);
    for rate in [44_100, 48_000] {
        bench.computer.room().quirks("mic").rate = rate;
        sleep(Duration::from_millis(500));
        bench.until_running();
    }
    sleep(Duration::from_secs_f64(3.5));
    assert!(bench.state().live.every_app_active);
    assert_eq!(bench.computer.room().changes, changes);
}

#[test]
fn the_choice_is_off_when_the_person_or_somebody_else_wants_so() {
    let bench = Bench::with(everywhere(), |_| {});
    bench.set_every_app(false);
    let off = |state: &State| !state.live.every_app_active;
    bench.until("it is off", off);
    assert_eq!(default_input(&bench), "mic");
    bench.set_every_app(true);
    bench.until("it is on", |state| state.live.every_app_active);

    bench.computer.room().insists = Some("usb".into());
    bench.computer.room().set_default_input("usb");
    let state = bench.until("Quell gives in", |state| !state.live.every_app);
    assert!(!state.live.every_app_active && !state.choices().every_app);
    assert_eq!(default_input(&bench), "usb");
    bench.computer.room().insists = None;
    bench.set_every_app(true);
    bench.until("it is on again", |state| state.live.every_app_active);
}

#[test]
fn the_usual_microphone_is_put_back_even_if_a_device_hangs() {
    let mut bench = Bench::with(everywhere(), |room| room.quirks("mic").hangs = true);
    bench.set_live(true);
    bench.until("it tries", |state| state.live.status == Status::Starting);
    let begun = clock::now();
    bench.engine = None;
    assert!(clock::now() - begun < 3.0);
    assert_eq!(default_input(&bench), "mic");
}

#[test]
fn streams_that_stand_still_or_change_are_opened_again() {
    let bench = Bench::new();
    bench.set_live(true);
    bench.until_running();
    let opened = || bench.computer.room().opened;
    let before = opened();
    // Another app has changed the rate.
    bench.computer.room().quirks("mic").rate = 44_100;
    bench.until("it goes on at another rate", |_| {
        bench
            .figures()
            .is_some_and(|figures| figures.rate == 44_100)
    });
    bench.until_running();
    bench.until_open(&["mic", OURS[0]]);
    assert_eq!(opened(), before + 2);

    // The computer has slept, and the device does not wake up.
    let before = opened();
    bench.computer.room().quirks("mic").stands = true;
    bench.until("the microphone is opened again", |_| opened() >= before + 2);
    bench.computer.room().quirks("mic").stands = false;
    bench.until_running();
    let before = opened();
    bench.computer.room().quirks(OURS[0]).stands = true;
    bench.until("the output is opened again", |_| opened() > before);
    bench.computer.room().quirks(OURS[0]).stands = false;
    bench.until_running();
    bench.until_open(&["mic", OURS[0]]);
    bench.until_quieter(OURS[0], 20.0..f32::INFINITY);
}

#[test]
fn the_reason_is_told_when_a_device_cannot_be_opened() {
    let bench = Bench::new();
    let refuse = |code, message: &str| {
        bench.computer.room().quirks("mic").refuses = Some(Problem::new(code, message));
    };
    refuse(
        Code::Permission,
        "Quell is not allowed to use the microphone.",
    );
    bench.set_live(true);
    let problem = bench.until_error(Code::Permission);
    assert_eq!(
        problem.message,
        "Quell is not allowed to use the microphone."
    );
    refuse(
        Code::Busy,
        "Another app is using this microphone exclusively.",
    );
    bench.until_error(Code::Busy);
    // It tries again by itself.
    bench.computer.room().quirks("mic").refuses = None;
    bench.until_running();
    // An error does not outlive the wish.
    refuse(Code::Permission, "Not allowed.");
    bench.set_live(false);
    bench.until("it is off", |state| state.live.status == Status::Off);
    bench.set_live(true);
    bench.until_error(Code::Permission);
    bench.set_live(false);
    let state = bench.until("it is off", |state| state.live.status == Status::Off);
    assert_eq!(state.live.error, None);
}

#[test]
fn it_needs_a_place_for_the_clean_sound() {
    let bench = Bench::with(quiet(), |room| {
        room.microphone = MicrophoneState::Missing;
    });
    bench.set_live(true);
    let problem = bench.until_error(Code::NoOutput);
    assert_eq!(problem.message, "The Quell microphone is not set up yet.");
    // Whoever sets the app up can see that the microphone works.
    bench.until_open(&["mic"]);
    bench.until("a picture is told", |_| {
        let told = bench.told.lock().unwrap();
        told.iter().any(|(_, event)| event.name() == "meter")
    });
    // An output of the person's choice will do.
    bench.choose_output(Some("headset".into()));
    bench.until_running();
    bench.until_open(&["mic", "headset"]);
    let device = bench.computer.room().unplug("headset");
    let problem = bench.until_error(Code::NoOutput);
    assert_eq!(problem.message, "The output “HEADSET” was disconnected.");
    bench.computer.room().devices.outputs.push(device);
    bench.until_running();

    bench.choose_output(None);
    bench.until_error(Code::NoOutput);
    // Nobody types the password.
    let refused = Problem::new(Code::Other, "Nothing was changed.");
    bench.computer.room().refuses = Some(refused.clone());
    let (sender, done) = channel();
    bench.microphone_install(move |result| sender.send(result).unwrap());
    let result = done.recv_timeout(Duration::from_secs_f64(LONG)).unwrap();
    assert_eq!(result, Err(refused));
    assert_eq!(bench.state().microphone.state, MicrophoneState::Missing);
    bench.computer.room().refuses = None;

    let (sender, done) = channel();
    let again = sender.clone();
    bench.microphone_install(move |result| sender.send(result).unwrap());
    bench.microphone_install(move |result| again.send(result).unwrap());
    let busy = done.recv_timeout(Duration::from_secs_f64(LONG)).unwrap();
    assert_eq!(busy.unwrap_err().code, Code::Busy);
    bench.until("it is being installed", |state| {
        state.microphone.state == MicrophoneState::Installing
    });
    done.recv_timeout(Duration::from_secs_f64(LONG))
        .unwrap()
        .unwrap();
    assert_eq!(bench.state().microphone.state, MicrophoneState::Ready);
    bench.until_running();
    bench.until_open(&["mic", OURS[0]]);
    let (sender, done) = channel();
    bench.microphone_remove(move |result| sender.send(result).unwrap());
    done.recv_timeout(Duration::from_secs_f64(LONG))
        .unwrap()
        .unwrap();
    bench.until_error(Code::NoOutput);
}

#[test]
fn the_sound_system_itself_may_be_missing() {
    let problem = Problem::new(Code::Other, "No sound server is running.");
    let bench = Bench::with(quiet(), |room| room.silent = Some(problem.clone()));
    bench.set_live(true);
    assert_eq!(bench.until_error(Code::Other), problem);
    bench.computer.room().silent = None;
    bench.until_running();
    bench.computer.room().silent = Some(problem);
    let state = bench.until("all is lost", |state| state.live.status == Status::Error);
    assert!(state.devices.inputs.is_empty());
    assert_eq!(state.microphone.state, MicrophoneState::Missing);
}

#[test]
fn the_person_can_listen_and_what_the_speakers_play_is_heard() {
    let bench = Bench::new();
    bench.set_listening(true);
    bench.set_echo(true);
    bench.set_live(true);
    let state = bench.until("the speakers are heard", |state| state.live.echo_active);
    assert!(
        state.live.echo && !state.live.listening,
        "off means that nobody listens"
    );
    bench.until_open(&["mic", OURS[0], "speaker"]);
    bench.set_listening(true);
    bench.until("it is heard", |state| state.live.listening);
    bench.until_open(&["mic", OURS[0], "speaker", "speaker"]);
    bench.until_running();
    bench.until_quieter("speaker", 20.0..f32::INFINITY);
    // The default output changes: both go along.
    bench.computer.room().set_default_output("headset");
    bench.until_open(&["mic", OURS[0], "headset", "headset"]);
    // The system is told what a call has nothing to do with.
    let own = std::mem::take(&mut bench.computer.room().own);
    assert_eq!(
        own,
        ["speaker", "headset"].map(|id| (Own::Voice, id.into()))
    );
    // Who hears it already does not hear it twice.
    bench.choose_output(Some("headset".into()));
    bench.until_open(&["mic", "headset", "headset"]);
    bench.until_running();
    assert_eq!(bench.computer.room().own, [], "it is for others now");
    bench.set_live(false);
    let state = bench.until("it is off", |state| state.live.status == Status::Off);
    assert!(!state.live.listening && !state.live.echo_active && state.live.echo);
    bench.until_open(&[]);
}

#[test]
fn how_early_an_echo_comes_is_remembered_for_each_pair_of_devices() {
    let bench = Bench::with(Choices::default(), |room| {
        // The microphone hears the speakers at once, but what they play is known a little later.
        for id in ["mic", "speaker"] {
            room.quirks(id).shares = true;
        }
    });
    let until_held = |what, seconds| {
        let held = |_: &State| {
            bench
                .figures()
                .is_some_and(|figures| figures.held == seconds)
        };
        bench.until(what, held);
    };
    bench.set_live(true);
    until_held("the microphone waits for the speakers", 0.02);
    // What the headset plays, no microphone hears.
    bench.computer.room().set_default_output("headset");
    bench.until_open(&["mic", OURS[0], "headset"]);
    until_held("nothing has to be waited for", 0.0);
    // The microphone hears no echo any more, but it had one with the speakers.
    bench.computer.room().quirks("mic").shares = false;
    sleep(Duration::from_millis(300));
    bench.computer.room().set_default_output("speaker");
    bench.until_open(&["mic", OURS[0], "speaker"]);
    until_held("it is known that the echo comes early", 0.02);
}

#[test]
fn whether_there_is_an_echo_is_remembered_for_each_pair_of_devices() {
    let bench = Bench::with(Choices::default(), |room| {
        // The microphone does not hear what they play: they are headphones, but do not say so.
        room.quirks("speaker").shares = true;
    });
    let echo = || bench.figures().is_some_and(|figures| figures.echo);
    let never = |output| {
        bench.until_open(&["mic", OURS[0], output]);
        bench.until_running();
        for _ in 0..100 {
            assert!(!echo(), "{output}: nobody should have expected an echo");
            sleep(Duration::from_millis(10));
        }
    };
    bench.set_live(true);
    bench.until("there might be an echo", |_| echo());
    bench.until("there is none", |_| !echo());
    // A headset need not be listened to for that, and what is known is not found out again.
    for output in ["headset", "speaker"] {
        bench.computer.room().set_default_output(output);
        never(output);
    }
    // Now they are pulled out.
    bench.computer.room().quirks("mic").shares = true;
    bench.until("the microphone hears the speakers", |_| echo());
}

#[test]
fn headphones_that_share_a_name_with_loudspeakers_are_told_apart() {
    let set_kind = |room: &mut Room, kind| {
        let mut outputs = room.devices.outputs.iter_mut();
        outputs.find(|device| device.id == "speaker").unwrap().kind = kind;
    };
    let bench = Bench::with(Choices::default(), |room| {
        // The microphone does not hear what they play, so only the kind tells of an echo.
        room.quirks("speaker").shares = true;
        set_kind(room, Kind::Headset);
    });
    let echo = || bench.figures().is_some_and(|figures| figures.echo);
    bench.set_live(true);
    bench.until_running();
    for _ in 0..50 {
        assert!(!echo(), "they are headphones");
        sleep(Duration::from_millis(10));
    }
    set_kind(&mut bench.computer.room(), Kind::Builtin);
    bench.until("the loudspeakers may be heard", |_| echo());
    set_kind(&mut bench.computer.room(), Kind::Headset);
    bench.until("the headphones are back", |_| !echo());
}

#[test]
#[cfg(target_os = "linux")]
fn speakers_that_say_nothing_are_noticed() {
    let bench = Bench::with(Choices::default(), |_| {});
    bench.set_live(true);
    let active = |state: &State| state.live.echo_active;
    bench.until("the echo is removed", active);
    bench.computer.room().quirks("speaker").stands = true;
    let state = bench.until("nothing comes from them", |state| !active(state));
    assert_eq!(state.live.status, Status::Running);
    bench.computer.room().quirks("speaker").stands = false;
    bench.until("they are heard again", active);
}

#[test]
fn with_nothing_to_play_the_sound_with_it_runs_and_says_so() {
    let bench = Bench::with(quiet(), |room| {
        room.unplug("speaker");
        room.unplug("headset");
    });
    let complaint = |what: &str| {
        let state = bench.until(what, |state| state.live.error.is_some());
        let error = state.live.error.clone().unwrap();
        assert_eq!(error.message, "There is nothing to play the sound with.");
        assert_eq!(error.code, Code::NoOutput);
        state
    };
    let silence = |what: &str| bench.until(what, |state| state.live.error.is_none());
    bench.set_live(true);
    bench.until_running();
    let begun = clock::now();
    bench.set_listening(true);
    assert!(!complaint("nobody can listen").live.listening);
    // Whatever the person does next takes the complaint away.
    bench.set_limit(20.0);
    silence("the limit is changed");

    bench
        .mail
        .send(|controller| controller.state.trial.seconds = 0.2);
    bench.trial_record();
    bench.until("the trial is ready", |state| {
        state.trial.state == TrialState::Ready
    });
    bench.trial_play(Side::After, 0.0);
    let state = complaint("the trial is not heard");
    assert_eq!(state.trial.state, TrialState::Ready);
    bench.trial_clear();
    silence("the trial is gone");

    bench.files_add(vec![bench.file("a.wav", 1.0)]);
    bench.until("the file is done", |state| {
        let mut files = state.files.iter();
        files.any(|file| file.state == FileState::Done)
    });
    bench.file_play(1, Side::After, 0.0);
    assert_eq!(complaint("the file is not heard").playing, None);
    bench.file_remove(1);
    silence("the file is gone");

    // Nobody in the call has noticed any of it.
    bench.until_quieter(OURS[0], 15.0..f32::INFINITY);
    for (at, event) in bench.told.lock().unwrap().iter() {
        if let (true, Event::State(state)) = (*at > begun, event) {
            assert_eq!(state.live.status, Status::Running);
        }
    }
}

#[test]
fn listening_goes_on_when_the_sound_system_starts_anew() {
    let bench = Bench::new();
    bench.set_live(true);
    bench.set_listening(true);
    bench.until_open(&["mic", OURS[0], "speaker"]);
    bench.until_quieter("speaker", 15.0..f32::INFINITY);
    let mut room = bench.computer.room();
    let there = room.devices.clone();
    (room.devices.inputs, room.devices.outputs) = Default::default();
    room.silent = Some(Problem::new(Code::Other, "Nobody answers."));
    drop(room);
    bench.until_open(&[]);
    bench.until_error(Code::Other);
    // How long that takes does not matter.
    sleep(Duration::from_secs_f64(5.2));
    // The devices appear one after the other, and the outputs are the last.
    let mut room = bench.computer.room();
    room.silent = None;
    room.devices.inputs = there.inputs;
    drop(room);
    bench.microphone_check(|| {});
    bench.until("the microphone is back", |state| {
        !state.devices.inputs.is_empty()
    });
    sleep(Duration::from_millis(700));
    assert!(bench.state().live.listening && bench.state().devices.outputs.is_empty());
    bench.computer.room().devices.outputs = there.outputs;
    bench.microphone_check(|| {});
    bench.until_open(&["mic", OURS[0], "speaker"]);
    let state = bench.until_running();
    assert_eq!((state.live.listening, state.live.error), (true, None));
}

#[test]
fn listening_moves_to_another_output_even_if_a_look_takes_long() {
    let bench = Bench::new();
    bench.set_live(true);
    bench.set_listening(true);
    bench.until_open(&["mic", OURS[0], "speaker"]);
    bench.until_quieter("speaker", 15.0..f32::INFINITY);
    let mut room = bench.computer.room();
    room.pause = Duration::from_millis(500);
    room.unplug("speaker");
    drop(room);
    // Until then, nothing but the old one is known, and all attempts to open that fail.
    bench.until_open(&["mic", OURS[0], "headset"]);
    let state = bench.state();
    assert_eq!((state.live.listening, state.live.error), (true, None));
}

#[test]
fn listening_ends_with_its_output_but_trouble_in_the_call_matters_more() {
    let bench = Bench::new();
    // Let a stream end that cannot be opened again.
    let refuse = |id: &str, problem: &Problem| {
        let refuses = Some(problem.clone());
        let rate = 44_100;
        *bench.computer.room().quirks(id) = Quirks {
            refuses,
            rate,
            ..Default::default()
        };
    };
    bench.set_live(true);
    bench.until_running();
    bench.set_listening(true);
    bench.until_open(&["mic", OURS[0], "speaker"]);
    bench.until_quieter("speaker", 15.0..f32::INFINITY);
    let taken = Problem::new(Code::Busy, "Taken.");
    refuse("speaker", &taken);
    let state = bench.until("nobody can listen", |state| state.live.error.is_some());
    assert_eq!(state.live.error.as_ref(), Some(&taken));
    assert_eq!(state.live.status, Status::Running);
    assert!(!state.live.listening);

    // The microphone fails: that is what the person has to know.
    let denied = Problem::new(Code::Permission, "No.");
    refuse("mic", &denied);
    assert_eq!(bench.until_error(Code::Permission), denied);
    // Who tries to listen all the same is answered, but nobody is to believe that it runs.
    bench.computer.room().unplug("speaker");
    bench.computer.room().unplug("headset");
    bench.until("the outputs are gone", |state| {
        state.devices.outputs.is_empty()
    });
    bench.set_listening(true);
    bench.until_error(Code::NoOutput);
    bench.set_listening(false);
    assert_eq!(bench.until_error(Code::Permission), denied);
}

#[test]
fn it_runs_without_what_the_speakers_play() {
    let choices = Choices {
        echo: true,
        ..Default::default()
    };
    let bench = Bench::with(choices, |room| {
        room.quirks("speaker").refuses = Some(Problem::new(Code::Other, "No."));
    });
    bench.set_live(true);
    bench.until_running();
    sleep(Duration::from_millis(500));
    let state = bench.state();
    assert!(state.live.echo && !state.live.echo_active);
    assert_eq!(
        (state.live.status, state.live.error),
        (Status::Running, None)
    );
}

#[test]
fn the_model_changes_without_a_new_stream() {
    let bench = Bench::new();
    bench.set_live(true);
    bench.until_running();
    let opened = bench.computer.room().opened;
    assert_eq!(bench.figures().unwrap().engine_delay, 0.02);
    bench.set_model(Model::Statistical);
    bench.until("the other one works", |_| {
        bench.figures().unwrap().engine_delay == 0.01
    });
    bench.until_quieter(OURS[0], 15.0..28.0);
    bench.set_limit(6.0);
    bench.until_quieter(OURS[0], 4.0..8.0);
    assert_eq!(bench.computer.room().opened, opened);
    assert_eq!(bench.state().choices().model, Model::Statistical);
}

#[test]
fn a_soft_voice_is_brought_to_a_good_level_also_in_the_next_call() {
    let bench = Bench::with(quiet(), |room| {
        room.quirks("mic").speaks = true;
        room.used = true;
    });
    bench.set_live(true);
    assert!(bench.until_running().live.voice, "it is on at first");
    bench.until("it is heard", |_| !bench.computer.room().played.is_empty());
    let unknown = bench.lift(1);
    // It takes about four seconds, and longer on a computer that loses some of the sound.
    let lifts: Vec<f32> = (0..5).map(|_| bench.lift(3)).collect();
    println!("{unknown:.1} dB, {lifts:.1?} dB");
    let known = lifts[4];
    assert!(known > 7.0, "{lifts:.1?} dB");
    // Another model goes on with the same voice.
    bench.set_model(Model::Statistical);
    sleep(Duration::from_secs(2));
    let other = bench.lift(3);
    println!("another model: {other:.1} dB");
    assert!(other > known - 3.0, "{other:.1} dB");
    bench.set_model(Model::Neural);
    sleep(Duration::from_secs(2));

    // The call ends, and the microphone is closed.
    bench.set_watched(false);
    bench.computer.room().used = false;
    bench.until_open(&[]);
    bench.computer.room().played.clear();
    bench.computer.room().used = true;
    bench.until("it is heard again", |_| {
        !bench.computer.room().played.is_empty()
    });
    // The beginning is softer in any case, but by less if the voice is known.
    let lift = bench.lift(1);
    println!("in the next call: {lift:.1} dB");
    assert!(lift > unknown + 3.0, "{lift:.1} dB, {unknown:.1} dB before");

    bench.set_voice(false);
    let state = bench.until("it is off", |state| !state.live.voice);
    assert!(!state.choices().voice);
    bench.set_only_mine(true);
    let state = bench.until("it is on", |state| state.live.only_mine);
    assert!(state.choices().only_mine);
    bench.set_only_mine(false);
    sleep(Duration::from_secs(1));
    let lift = bench.lift(3);
    println!("as it is: {lift:.1} dB");
    assert!(lift < 3.0, "{lift:.1} dB");
}

#[test]
fn a_trial_is_recorded_and_played() {
    let bench = Bench::new();
    bench
        .mail
        .send(|controller| controller.state.trial.seconds = 1.0);
    // Nothing is there to be played yet.
    bench.trial_play(Side::After, 0.0);
    bench.trial_record();
    let state = bench.until("something is recorded", |state| state.trial.position > 0.3);
    assert_eq!(
        (state.trial.state, state.live.on),
        (TrialState::Recording, false)
    );
    assert_eq!(state.live.status, Status::Off);
    assert!(state.trial.before.len() > 100 && state.trial.before.len() < 400);
    let state = bench.until("it is ready", |state| {
        state.trial.state == TrialState::Ready
    });
    assert_eq!(state.trial.position, 0.0);
    assert_eq!(
        [state.trial.before.len(), state.trial.after.len()],
        [PEAKS; 2]
    );
    let mean = |peaks: &[f32]| peaks.iter().sum::<f32>() / peaks.len() as f32;
    let peaks = [mean(&state.trial.before), mean(&state.trial.after)];
    assert!(peaks[0] > NOISE && peaks[1] < 0.2 * peaks[0], "{peaks:?}");
    bench.until_open(&[]);

    bench.trial_play(Side::Before, 0.25);
    let state = bench.until("it plays", |state| state.trial.position > 0.5);
    assert_eq!(
        (state.trial.state, state.trial.side),
        (TrialState::Playing, Side::Before)
    );
    assert_eq!(bench.computer.room().open, ["speaker"]);
    let own = bench.computer.room().own.clone();
    assert_eq!(own, [(Own::Recording, "speaker".into())]);
    bench.trial_side(Side::After);
    let state = bench.until("it is over", |state| state.trial.state == TrialState::Ready);
    assert_eq!((state.trial.position, state.trial.side), (0.0, Side::After));
    bench.until_open(&[]);
    let played = bench.computer.room().played.remove("speaker").unwrap();
    let sound: Vec<_> = played
        .iter()
        .copied()
        .filter(|sample| sample.abs() > 1e-7)
        .collect();
    let share = sound.len() as f32 / 48_000.0;
    assert!((share - 0.75).abs() < 0.05, "{share} of it was played");
    let levels = [
        rms(&sound[2_000..10_000]),
        rms(&sound[sound.len() - 8_000..]),
    ];
    assert!(
        (levels[0] / NOISE - 1.0).abs() < 0.1 && levels[1] < 0.1 * NOISE,
        "{levels:?}"
    );

    // To stop keeps the place, and to go on takes up from there.
    bench.trial_play(Side::After, 0.0);
    bench.until("it plays", |state| state.trial.position > 0.2);
    bench.trial_stop();
    let state = bench.until("it stops", |state| state.trial.state == TrialState::Ready);
    assert!(state.trial.position > 0.2);
    bench.trial_clear();
    let state = bench.until("it is gone", |state| state.trial.state == TrialState::Idle);
    assert!(state.trial.before.is_empty() && state.trial.position == 0.0);
    bench.trial_record();
    bench.until("it is recorded", |state| {
        state.trial.state == TrialState::Recording
    });
    bench.trial_stop();
    let state = bench.until("there is none", |state| {
        state.trial.state == TrialState::Idle
    });
    assert!(state.trial.before.is_empty());
    bench.until_open(&[]);
}

#[test]
fn both_sides_of_a_trial_are_in_step_even_if_the_model_has_just_changed() {
    // With little to remove, the sound after is much like the sound before.
    let choices = Choices {
        limit_db: LIMITS[0],
        ..quiet()
    };
    let bench = Bench::with(choices, |_| {});
    bench
        .mail
        .send(|controller| controller.state.trial.seconds = 1.0);
    bench.set_live(true);
    bench.until_running();
    bench.set_model(Model::Statistical);
    bench.until("the model changes", |state| {
        state.live.model == Model::Statistical
    });
    bench.trial_record();
    let ready = |state: &State| state.trial.state == TrialState::Ready;
    bench.until("it is ready", ready);
    let likeness = || {
        let [before, after] = [Side::Before, Side::After].map(|side| {
            bench.trial_play(side, 0.0);
            bench.until("it plays", |state| state.trial.position > 0.0);
            bench.until("it is over", ready);
            bench.until_open(&["mic", OURS[0]]);
            let played = bench.computer.room().played.remove("speaker").unwrap();
            let begin = played.iter().position(|sample| sample.abs() > 1e-7);
            played[begin.unwrap()..][..48_000].to_vec()
        });
        let parts = before.chunks(6000).zip(after.chunks(6000));
        let alike = parts.map(|(before, after)| {
            let product: f32 = before.iter().zip(after).map(|(a, b)| a * b).sum();
            product / (6000.0 * rms(before) * rms(after))
        });
        alike.fold(1.0, f32::min)
    };
    // It is close to one if they are in step, and close to zero if not. A computer that has too
    // much to do may leave a gap in what it plays, but not every time.
    assert!((0..5).any(|_| likeness() > 0.5));
}

#[test]
fn a_trial_without_a_microphone_says_so() {
    let bench = Bench::with(quiet(), |room| {
        room.quirks("mic").refuses = Some(Problem::new(Code::Permission, "No."));
    });
    bench.trial_record();
    let problem = bench.until_error(Code::Permission);
    assert_eq!(problem.message, "No.");
    let state = bench.state();
    assert_eq!(
        (state.trial.state, state.live.on),
        (TrialState::Idle, false)
    );
    // It works while the engine is on, too, and starts again when the microphone changes.
    bench.computer.room().quirks("mic").refuses = None;
    bench
        .mail
        .send(|controller| controller.state.trial.seconds = 1.0);
    bench.set_live(true);
    bench.until_running();
    bench.trial_record();
    bench.until("something is recorded", |state| state.trial.position > 0.5);
    bench.choose_input(Some("usb".into()));
    bench.until("it begins again", |state| state.trial.position < 0.2);
    let state = bench.until("it is ready", |state| {
        state.trial.state == TrialState::Ready
    });
    assert_eq!(state.trial.after.len(), PEAKS);
    assert_eq!(state.live.status, Status::Running);
}

#[test]
fn files_are_cleaned_one_after_another() {
    let mut bench = Bench::new();
    let files = [bench.file("one.wav", 30.0), bench.file("two.wav", 5.0)];
    let text = bench.folder.join("notes.txt");
    std::fs::write(&text, "no sound at all, only words. ".repeat(100)).unwrap();
    let gone = bench.folder.join("gone.wav");
    bench.files_add(vec![files[0].clone(), text, files[1].clone(), gone]);
    let state = bench.until("one is worked on", |state| {
        state.files.first().is_some_and(|file| file.progress > 0.0)
    });
    assert_eq!(state.files.len(), 4);
    let working = |state: &State| {
        state
            .files
            .iter()
            .filter(|file| file.state == FileState::Working)
            .count()
    };
    let state = bench.until("all are done", |state| {
        assert!(working(state) <= 1);
        state
            .files
            .iter()
            .all(|file| matches!(file.state, FileState::Done | FileState::Failed))
    });
    let [one, notes, two, gone] = &state.files[..] else {
        panic!()
    };
    for (file, seconds) in [(one, 30.0), (two, 5.0)] {
        assert_eq!((file.state, file.progress), (FileState::Done, 1.0));
        assert_eq!(file.duration, Some(seconds));
        assert!(file.removed_db.unwrap() > 20.0);
        assert_eq!([file.before.len(), file.after.len()], [PEAKS; 2]);
    }
    let message = |file: &File| file.error.clone().unwrap();
    assert_eq!(notes.state, FileState::Failed);
    assert_eq!(message(notes), "This is not an audio file Quell can read.");
    assert_eq!(message(gone), "The file is not there any more.");
    assert_eq!((one.name.as_str(), notes.duration), ("one.wav", None));

    // The clean version is played and saved.
    let path = bench.file_path(two.id).unwrap();
    assert_eq!(path.file_name().unwrap(), "two (clean).wav");
    bench.file_play(two.id, Side::After, 0.9);
    bench.until("it plays", |state| state.playing.is_some());
    bench.file_side(Side::Before);
    bench.until("the other side", |state| {
        state
            .playing
            .is_some_and(|playing| playing.side == Side::Before)
    });
    bench.until("it is over", |state| state.playing.is_none());
    let positions: Vec<f32> = {
        let told = bench.told.lock().unwrap();
        let of = |event: &Event| match event {
            Event::Playback(Playback { id, position }) if *id == two.id => Some(*position),
            _ => None,
        };
        told.iter().filter_map(|(_, event)| of(event)).collect()
    };
    assert!(
        positions.len() > 3 && positions.is_sorted(),
        "{positions:?}"
    );
    assert!(
        positions[0] > 0.899 && *positions.last().unwrap() == 1.0,
        "{positions:?}"
    );

    let saved = bench.folder.join("saved.wav");
    let save = |id, path: &std::path::Path| {
        let (sender, done) = channel();
        bench.file_save(id, path.into(), move |result| sender.send(result).unwrap());
        done.recv_timeout(Duration::from_secs_f64(LONG)).unwrap()
    };
    std::fs::write(&saved, "older").unwrap();
    save(two.id, &saved).unwrap();
    assert_eq!(bench.file_path(two.id).unwrap(), saved);
    let state = bench.state();
    assert!(state
        .files
        .iter()
        .all(|file| file.saved == (file.id == two.id)));
    let reader = WavReader::new(std::fs::File::open(&saved).unwrap()).unwrap();
    assert_eq!(
        (reader.spec().sample_rate, reader.spec().bits_per_sample),
        (48_000, 16)
    );
    let error = save(one.id, &bench.folder.join("no such folder/one.wav")).unwrap_err();
    assert_eq!(error.message, "The clean file could not be written.");
    assert!(save(gone.id, &saved).is_err());

    // One that is removed leaves nothing, and the end of the app leaves only what was saved.
    let (first, second) = (bench.file_path(one.id).unwrap(), path);
    assert!(first.exists() && second.exists());
    bench.file_remove(one.id);
    bench.until("it is gone", |state| {
        state.files.len() == 3 && !first.exists()
    });
    assert!(second.exists() && bench.file_path(one.id).is_none());
    bench.quit();
    assert!(saved.exists());
    assert_eq!(
        std::fs::read_dir(bench.folder.join("unsaved"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn a_damaged_file_is_done_and_tells_what_is_missing() {
    let bench = Bench::new();
    let whole = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/sounds/tones.flac");
    let mut bytes = std::fs::read(whole).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle..middle + 100].fill(0);
    std::fs::create_dir_all(&bench.folder).unwrap();
    let damaged = bench.folder.join("damaged.flac");
    std::fs::write(&damaged, bytes).unwrap();
    bench.files_add(vec![whole.into(), damaged]);
    let state = bench.until("both are done", |state| {
        let done = |file: &File| file.state == FileState::Done;
        state.files.len() == 2 && state.files.iter().all(done)
    });
    let [whole, damaged] = &state.files[..] else {
        panic!()
    };
    assert_eq!(whole.error, None);
    let error = damaged.error.as_deref();
    let sentence = "Some parts of this file were damaged and are silent.";
    assert_eq!(error, Some(sentence));
    assert_eq!((whole.duration, damaged.duration), (Some(1.0), Some(1.0)));
    // Apart from that it is like any other.
    bench.file_play(2, Side::After, 0.9);
    let is_end = |event: &Event| match event {
        Event::Playback(Playback { id: 2, position }) => *position == 1.0,
        _ => false,
    };
    let state = bench.until("it is played to the end", |state| {
        let told = bench.told.lock().unwrap();
        state.playing.is_none() && told.iter().any(|(_, event)| is_end(event))
    });
    assert_eq!(state.live.error, None);
}

#[test]
fn work_on_files_stops_with_the_file_and_with_the_app() {
    let mut bench = Bench::new();
    let files = vec![bench.file("a.wav", 300.0), bench.file("b.wav", 300.0)];
    bench.files_add(files.clone());
    let working = |state: &State, id| {
        state
            .files
            .iter()
            .any(|file| file.id == id && file.progress > 0.0)
    };
    bench.until("the first is worked on", |state| working(state, 1));
    bench.file_remove(1);
    bench.until("the second is worked on", |state| working(state, 2));
    // Nobody gets the number of one that was removed.
    bench.file_remove(2);
    bench.files_add(files);
    let state = bench.until("they are there again", |state| state.files.len() == 2);
    assert_eq!(
        state.files.iter().map(|file| file.id).collect::<Vec<_>>(),
        [3, 4]
    );
    bench.until("the first is worked on", |state| working(state, 3));
    let unsaved = bench.folder.join("unsaved");
    assert!(unsaved.read_dir().unwrap().count() == 1);
    bench.quit();
    assert_eq!(unsaved.read_dir().unwrap().count(), 0);
}

#[test]
fn a_device_that_hangs_holds_up_nobody() {
    let mut bench = Bench::with(quiet(), |room| room.quirks("mic").hangs = true);
    bench.set_live(true);
    let state = bench.until("it begins", |state| state.live.status == Status::Starting);
    assert!(state.live.on);
    // Everything else works.
    bench.set_limit(20.0);
    bench.until("the limit is taken", |state| state.live.limit_db == 20.0);
    bench.choose_input(Some("usb".into()));
    bench.until_running();
    bench.until_open(&["usb", OURS[0]]);
    // Where one attempt hangs, the next would hang as well. It is made when the first is over.
    let tried = |bench: &Bench| {
        let room = bench.computer.room();
        room.tried.iter().filter(|id| *id == "mic").count()
    };
    bench.choose_input(None);
    bench.until("it waits", |state| state.live.status == Status::Starting);
    sleep(Duration::from_millis(100));
    assert_eq!(tried(&bench), 1);
    bench.computer.room().quirks("mic").hangs = false;
    bench.until_running();
    assert_eq!(tried(&bench), 2);
    // Nor does it hold up the end of the app.
    let hangs = Quirks {
        hangs: true,
        rate: 44_100,
        ..Default::default()
    };
    *bench.computer.room().quirks("mic") = hangs;
    bench.until("it hangs again", |state| {
        state.live.status == Status::Starting
    });
    bench.quit();
    // Let the thread go that is still waiting.
    bench.computer.room().quirks("mic").hangs = false;
}

#[test]
fn an_opening_that_breaks_off_is_not_waited_for() {
    let bench = Bench::with(quiet(), |room| room.quirks("mic").breaks = true);
    bench.set_live(true);
    let problem = bench.until_error(Code::Other);
    assert_eq!(problem.message, "The device could not be used.");
    bench.computer.room().quirks("mic").breaks = false;
    bench.until_running();
}

/// What the window hears is what the contract says.
#[test]
fn events_are_told_in_the_form_of_the_contract() {
    let bench = Bench::new();
    bench.set_live(true);
    bench.until_running();
    bench.until("a picture is told", |_| {
        bench
            .told
            .lock()
            .unwrap()
            .iter()
            .any(|(_, event)| event.name() == "meter")
    });
    let told = bench.told.lock().unwrap();
    let json = |name: &str| {
        let event = told
            .iter()
            .rev()
            .map(|(_, event)| event)
            .find(|event| event.name() == name);
        serde_json::to_value(event.unwrap()).unwrap()
    };
    let state = json("state");
    assert_eq!(state["live"]["status"], "running");
    assert_eq!(state["devices"]["inputs"][0]["kind"], "builtin");
    assert_eq!(state["trial"]["seconds"], 6.0);
    assert_eq!(json("meter")["before"].as_array().unwrap().len(), 48);
}
