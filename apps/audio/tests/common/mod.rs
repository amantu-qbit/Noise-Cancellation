//! A private sound server with pretended devices, and a tour through all that the engine does with
//! it. Nothing of this touches the sound of the computer that it runs on.

use quell::synth::{mix_at_snr, rms, speech_like, white_noise, Rng};
use quell_audio::{Choices, Code, Device, Engine, MicrophoneState, State, Status};
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const RATE: usize = 48_000;

/// The longest that anything may take on a computer that has other things to do as well.
const LONG: Duration = Duration::from_secs(30);

/// The sound server that every program in this process uses.
struct Server {
    /// Starts it. It ends with the group of its processes.
    script: &'static str,
    folder: PathBuf,
    process: Child,
}

impl Server {
    /// None if a program is missing.
    fn new(name: &str, programs: &[&str], script: &'static str) -> Option<Self> {
        let paths = std::env::var_os("PATH").unwrap_or_default();
        for program in programs.iter().chain(&["pactl", "pacat"]) {
            if !std::env::split_paths(&paths).any(|folder| folder.join(program).exists()) {
                println!("skipped: there is no {program} on this computer");
                return None;
            }
        }
        let folder = std::env::temp_dir().join(format!("quell-test-{name}-{}", std::process::id()));
        let settings = folder.join("config/wireplumber/bluetooth.lua.d");
        std::fs::create_dir_all(folder.join("run/pulse")).unwrap();
        std::fs::create_dir_all(&settings).unwrap();
        // Without a session of systemd the part for Bluetooth does not start.
        std::fs::write(settings.join("90-enable-all.lua"), "-- nothing").unwrap();
        for (name, value) in [
            ("XDG_RUNTIME_DIR", "run"),
            ("XDG_CONFIG_HOME", "config"),
            ("XDG_STATE_HOME", "state"),
            ("XDG_CACHE_HOME", "cache"),
            ("HOME", "."),
        ] {
            std::env::set_var(name, folder.join(value));
        }
        for name in [
            "PULSE_SERVER",
            "DBUS_SESSION_BUS_ADDRESS",
            "PIPEWIRE_REMOTE",
        ] {
            std::env::remove_var(name);
        }
        let server = Self {
            script,
            process: start(script),
            folder,
        };
        server.furnish();
        Some(server)
    }

    /// Set up two outputs, and a microphone that hears what is played to one of them.
    fn furnish(&self) {
        let begun = Instant::now();
        while !Command::new("pactl")
            .arg("info")
            .stderr(Stdio::null())
            .output()
            .unwrap()
            .status
            .success()
        {
            assert!(begun.elapsed() < LONG, "the server does not start");
            thread::sleep(Duration::from_millis(100));
        }
        self.sink("speaker");
        self.sink("room");
        self.source("mic", "room");
        // The session manager of PipeWire takes a moment to choose.
        until("there is a default", || {
            self.defaults() == ["speaker", "mic"]
        });
    }

    fn sink(&self, name: &str) -> String {
        let name = format!("sink_name={name}");
        // Without rewinds a block is short, as with a real device, and does not take two seconds.
        let options = [&name, "rate=48000", "norewinds=1"];
        pactl(&[&["load-module", "module-null-sink"], &options[..]].concat())
    }

    /// A microphone that hears what is played to `sink`. Returns the number of the module.
    fn source(&self, name: &str, sink: &str) -> String {
        let device = format!(
            "source_properties=device.description={}",
            name.to_uppercase()
        );
        let (name, master) = (
            format!("source_name={name}"),
            format!("master={sink}.monitor"),
        );
        pactl(&[
            "load-module",
            "module-remap-source",
            &name,
            &master,
            &device,
        ])
    }

    fn defaults(&self) -> [String; 2] {
        let info = pactl(&["info"]);
        ["Default Sink: ", "Default Source: "].map(|name| {
            let line = info.lines().find_map(|line| line.strip_prefix(name));
            line.unwrap_or_default().into()
        })
    }

    /// How many of our modules the server has.
    fn ours(&self) -> usize {
        pactl(&["list", "short", "modules"])
            .lines()
            .filter(|line| line.contains("quell_"))
            .count()
    }

    fn stop(&mut self) {
        let group = -(self.process.id() as libc::pid_t);
        // SAFETY: the number is that of a group which was started here and has not been waited for.
        unsafe { libc::kill(group, libc::SIGTERM) };
        self.process.wait().unwrap();
    }

    fn restart(&mut self) {
        self.process = start(self.script);
        self.furnish();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn start(script: &str) -> Child {
    let mut shell = Command::new("sh");
    // A group of its own, so that all of it can be stopped.
    shell
        .args(["-c", script])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    shell.spawn().unwrap()
}

fn pactl(arguments: &[&str]) -> String {
    let output = Command::new("pactl").args(arguments).output().unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "pactl {arguments:?} says: {error}");
    String::from_utf8_lossy(&output.stdout).trim().into()
}

fn until(what: &str, mut right: impl FnMut() -> bool) {
    let begun = Instant::now();
    while !right() {
        assert!(begun.elapsed() < LONG, "never: {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// Plays a sound to an output, again and again, until it is dropped.
struct Player(Child);

impl Player {
    fn start(output: &str, sound: Vec<f32>) -> Self {
        let mut player = pacat("--playback", output)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut pipe = player.stdin.take().unwrap();
        let bytes: Vec<u8> = sound
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        thread::spawn(move || while pipe.write_all(&bytes).is_ok() {});
        Self(player)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// What another app records from a microphone.
struct Listener {
    program: Child,
    heard: Arc<Mutex<Heard>>,
}

#[derive(Clone, Default)]
struct Heard {
    samples: Vec<f32>,
    /// When the first sample was recorded, as the quickest block of all tells.
    begun: f64,
}

impl Listener {
    fn start(input: &str, clock: Instant) -> Self {
        let mut program = pacat("--record", input)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut pipe = program.stdout.take().unwrap();
        let heard = Arc::new(Mutex::new(Heard {
            samples: Vec::new(),
            begun: f64::MAX,
        }));
        let shared = heard.clone();
        thread::spawn(move || {
            let mut bytes = [0; 4 * RATE / 100];
            while pipe.read_exact(&mut bytes).is_ok() {
                let now = clock.elapsed().as_secs_f64();
                let mut heard = shared.lock().unwrap();
                let samples = bytes.as_chunks().0.iter().copied();
                heard.samples.extend(samples.map(f32::from_le_bytes));
                heard.begun = heard
                    .begun
                    .min(now - heard.samples.len() as f64 / RATE as f64);
            }
        });
        Self { program, heard }
    }

    fn heard(&self) -> Heard {
        self.heard.lock().unwrap().clone()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.program.kill();
        let _ = self.program.wait();
    }
}

fn pacat(way: &str, device: &str) -> Command {
    let mut pacat = Command::new("pacat");
    let format = [
        "--raw",
        "--format=float32le",
        "--rate=48000",
        "--channels=1",
    ];
    pacat
        .arg(way)
        .args(format)
        .args([&format!("--device={device}"), "--latency-msec=20"]);
    pacat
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

fn running(state: &State) -> bool {
    state.live.status == Status::Running
}

fn failed(state: &State) -> Option<Code> {
    state.live.error.as_ref().map(|error| error.code)
}

/// The microphone that is the default as far as the app is concerned.
fn default(state: &State) -> Option<&str> {
    let default = state.devices.inputs.iter().find(|device| device.default);
    default.map(|device| device.id.as_str())
}

/// Start the server that `script` starts with these programs, and try everything with it.
pub fn tour(name: &str, programs: &[&str], script: &'static str) {
    let Some(mut server) = Server::new(name, programs, script) else {
        return;
    };
    // Whatever another version may have left behind.
    server.sink("quell_sink");
    server.source("quell_microphone", "quell_sink");
    let defaults = server.defaults();

    let app = App {
        engine: Engine::new(Choices::default(), |_| {}),
    };
    the_microphone_is_there(&server, &app);
    assert_eq!(server.defaults(), defaults, "the defaults are left alone");
    let player = Player::start("room", voice_in_noise());
    nobody_is_recorded_without_a_reason(&app);
    others_hear_the_voice_without_the_noise(&app);
    a_browser_can_record_it();
    drop(player);
    assert_eq!(server.defaults(), defaults);
    the_server_is_started_anew(&mut server, &app);
    assert_eq!(server.defaults(), defaults);
    a_microphone_comes_and_goes(&server, &app);
    the_default_is_followed_but_never_to_ourselves(&server, &app);

    let begun = Instant::now();
    drop(app);
    println!("ended within {:.0} ms", 1e3 * begun.elapsed().as_secs_f64());
    assert_eq!(server.ours(), 0, "nothing is left when the app ends");
}

fn the_microphone_is_there(server: &Server, app: &App) {
    let state = app.wait("the devices are known", |state| {
        !state.devices.inputs.is_empty()
    });
    assert_eq!(state.microphone.state, MicrophoneState::Ready);
    let ids = |devices: &[Device]| {
        devices
            .iter()
            .map(|device| device.id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&state.devices.inputs), ["mic"]);
    assert_eq!(ids(&state.devices.outputs), ["speaker", "room"]);
    assert_eq!(state.devices.inputs[0].name, "MIC");
    assert_eq!(server.ours(), 2, "what was left behind is replaced");
    // As a microphone, and not as what an output plays: many apps hide those.
    let sources = pactl(&["list", "sources"]);
    let ours = sources
        .split("\n\n")
        .find(|source| source.contains("Name: quell_microphone\n"));
    let ours = ours.expect("other apps see the microphone");
    assert!(ours.contains("Description: Quell Microphone\n"), "{ours}");
    assert!(ours.contains("Monitor of Sink: n/a"), "{ours}");
}

/// The names under which the programs that record do so, and where from.
fn recordings() -> Vec<String> {
    let list = pactl(&["list", "source-outputs"]);
    let names = list
        .lines()
        .filter_map(|line| line.trim().strip_prefix("application.name = "));
    names.map(|name| name.trim_matches('"').into()).collect()
}

fn nobody_is_recorded_without_a_reason(app: &App) {
    let listens = || recordings().iter().any(|name| name == "Quell");
    app.engine.set_watched(false);
    for (on, idle) in [(true, Status::Waiting), (false, Status::Off)] {
        app.engine.set_live(on);
        app.wait("nobody needs it", |state| state.live.status == idle);
        until("it is closed", || !listens());
        // What was played last fades out.
        thread::sleep(Duration::from_millis(300));
        let clock = Instant::now();
        let call = Listener::start("quell_microphone", clock);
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

fn others_hear_the_voice_without_the_noise(app: &App) {
    let clock = Instant::now();
    app.engine.set_live(true);
    let state = app.wait("it runs", running);
    println!("runs after {:.0} ms", 1e3 * clock.elapsed().as_secs_f64());
    assert_eq!(state.live.error, None);
    let others = ["mic", "quell_microphone"].map(|name| Listener::start(name, clock));
    app.wait("the loudspeakers are heard", |state| state.live.echo_active);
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
    assert!((0.03..0.2).contains(&delay));
}

/// Chromium shows it as a microphone and gets the voice from it, if there is a Chromium here.
fn a_browser_can_record_it() {
    let node = |arguments: &[&str]| Command::new("node").args(arguments).output();
    if !node(&["-e", "require('playwright')"]).is_ok_and(|output| output.status.success()) {
        println!("skipped: there is no Playwright on this computer");
        return;
    }
    #[derive(Debug, serde::Deserialize)]
    struct Found {
        names: Vec<String>,
        /// The loudest and the quietest moment, without and with the processing of the browser.
        levels: Vec<[f32; 2]>,
    }
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/common/browser.js");
    let output = node(&[script]).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let found: Found = serde_json::from_slice(&output.stdout).unwrap();
    println!("a browser finds {found:?}");
    let ours: Vec<_> = found
        .names
        .iter()
        .filter(|name| name.contains("uell"))
        .collect();
    assert_eq!(ours, ["Quell Microphone"]);
    for [loudest, quietest] in found.levels {
        assert!(loudest > -30.0 && quietest < -70.0);
    }
}

fn the_server_is_started_anew(server: &mut Server, app: &App) {
    server.stop();
    app.wait("the server is missed", |state| {
        failed(state) == Some(Code::Other)
    });
    server.restart();
    let state = app.wait("it runs again", running);
    assert_eq!(state.microphone.state, MicrophoneState::Ready);
    assert_eq!(server.ours(), 2);
}

fn a_microphone_comes_and_goes(server: &Server, app: &App) {
    server.sink("booth");
    let module = server.source("usb", "booth");
    app.wait("there are two microphones", |state| {
        state.devices.inputs.len() == 2
    });
    app.engine.choose_input(Some("usb".into()));
    app.wait("the other one is used", |state| {
        running(state) && state.live.input.is_some()
    });
    pactl(&["unload-module", &module]);
    app.wait("it is missed", |state| {
        failed(state) == Some(Code::MicrophoneLost)
    });
    server.source("usb", "booth");
    app.wait("it is taken up again", running);
}

fn the_default_is_followed_but_never_to_ourselves(server: &Server, app: &App) {
    app.engine.choose_input(None);
    app.wait("the default is used", |state| {
        running(state) && default(state) == Some("mic")
    });
    pactl(&["set-default-source", "usb"]);
    app.wait("the default is followed", |state| {
        running(state) && default(state) == Some("usb")
    });
    pactl(&["set-default-source", "quell_microphone"]);
    until("the server has done so", || {
        server.defaults()[1] == "quell_microphone"
    });
    // Longer than the time between two looks at the devices.
    thread::sleep(Duration::from_millis(2500));
    let state = app.engine.state();
    assert!(
        running(&state) && default(&state) == Some("usb"),
        "{state:?}"
    );
}
