//! A private sound server with pretended devices, and a tour through all that the engine does with
//! it. Nothing of this touches the sound of the computer that it runs on.

use super::*;
use quell_audio::{Code, Device, MicrophoneState};
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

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
            let [output, input] = self.defaults();
            output == "speaker" && ["mic", "quell_microphone"].contains(&input.as_str())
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

    /// Take away every output and microphone that is not ours and has `name` in its name, as when
    /// somebody pulls out headphones.
    fn unplug(&self, name: &str) {
        let modules = pactl(&["list", "short", "modules"]);
        let devices = modules
            .lines()
            .filter(|line| line.contains(&format!("_name={name}")) && !line.contains("quell_"));
        // The microphones first: some servers take them away together with their outputs.
        for device in devices.rev() {
            pactl(&["unload-module", device.split('\t').next().unwrap()]);
        }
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

/// Plays a sound to an output, again and again, until it is dropped.
pub struct Player(Child);

impl Player {
    pub fn start(output: &str, sound: Vec<f32>) -> Self {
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
pub struct Listener {
    program: Child,
    heard: Arc<Mutex<Heard>>,
}

impl Listener {
    pub fn start(input: &str, clock: Instant) -> Self {
        Self::run(pacat("--record", input), clock)
    }

    /// Records from whatever is the default.
    pub fn to_default(clock: Instant) -> Self {
        Self::run(pacat("--record", ""), clock)
    }

    fn run(mut program: Command, clock: Instant) -> Self {
        let mut program = program.stdout(Stdio::piped()).spawn().unwrap();
        let mut pipe = program.stdout.take().unwrap();
        let heard = Arc::new(Mutex::new(Heard::nothing()));
        let shared = heard.clone();
        thread::spawn(move || {
            let mut bytes = [0; 4 * RATE / 100];
            while pipe.read_exact(&mut bytes).is_ok() {
                let now = clock.elapsed().as_secs_f64();
                let samples = bytes.as_chunks().0.iter().copied();
                let samples = samples.map(f32::from_le_bytes);
                shared.lock().unwrap().extend(now, samples);
            }
        });
        Self { program, heard }
    }

    pub fn heard(&self) -> Heard {
        self.heard.lock().unwrap().clone()
    }

    /// Whether there is something in the last half second that is as loud as it was played.
    fn hears(&self) -> bool {
        let samples = &self.heard.lock().unwrap().samples;
        samples.len() > RATE / 2 && rms(&samples[samples.len() - RATE / 2..]) > 0.01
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
    pacat.arg(way).args(format).arg("--latency-msec=20");
    if !device.is_empty() {
        pacat.arg(format!("--device={device}"));
    }
    pacat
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
    // Some computers make whatever is new the default.
    let eager = "module-switch-on-connect";
    pactl(&["load-module", eager, "ignore_virtual=no"]);

    let app = App::new();
    the_microphone_is_there(&server, &app);
    assert_eq!(server.defaults(), defaults, "the defaults are left alone");
    pactl(&["unload-module", eager]);
    let player = Player::start("room", voice_in_noise());
    let listens = || recordings().iter().any(|name| name == "Quell");
    nobody_is_recorded_without_a_reason(&app, "quell_microphone", listens);
    others_hear_the_voice_without_the_noise(&app, "mic", "quell_microphone");
    a_browser_can_record_it();
    let app = what_was_muted_once_is_heard_the_next_time(&server, app);
    drop(player);
    app.wait("the loudspeakers are heard", |state| state.live.echo_active);
    the_echo_is_removed(&app, "speaker", "room", "mic", "quell_microphone");
    assert_eq!(server.defaults(), defaults);
    let app = every_program_hears_the_clean_voice(&mut server, app);
    assert_eq!(server.defaults(), defaults);
    the_server_is_started_anew(&mut server, &app);
    assert_eq!(server.defaults(), defaults);
    what_the_computer_plays_is_not_heard_in_calls(&server);
    let app = the_only_output_is_unplugged(&server, app);
    a_microphone_comes_and_goes(&server, &app);
    the_default_is_followed_but_never_to_ourselves(&server, &app);
    let app = the_choice_of_the_person_lasts(&mut server, app);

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
    assert_eq!(server.ours(), 3, "what was left behind is replaced");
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

/// A real headset, which servers take by themselves as soon as it is plugged in, comes and goes
/// while Quell runs and while it does not. All is as if Quell had never been there.
fn the_server_goes_on_choosing_as_before(server: &Server) {
    let plug = || {
        pactl(&[
            "load-module",
            "module-remap-source",
            "source_name=headset",
            "master=room.monitor",
            "source_properties='device.class=sound device.bus=usb priority.session=3000'",
        ])
    };
    let is = |input: &str| {
        let what = format!("{input} is the default");
        until(&what, || server.defaults()[1] == input);
    };
    let uses = |app: &App, input: &str| {
        app.wait(&format!("{input} is used"), |state| {
            state.live.every_app_active && default(state) == Some(input)
        });
        is("quell_microphone");
    };
    // PulseAudio takes five seconds until it writes down who was chosen.
    let written = || thread::sleep(Duration::from_secs(6));

    // Nobody has chosen any so far.
    let app = App::with(true);
    uses(&app, "mic");
    let headset = plug();
    uses(&app, "headset");
    drop(app);
    is("headset");
    pactl(&["unload-module", &headset]);
    is("mic");
    let headset = plug();
    is("headset");

    // The one that somebody has chosen is away when Quell starts, and when it ends.
    pactl(&["set-default-source", "headset"]);
    written();
    pactl(&["unload-module", &headset]);
    is("mic");
    let app = App::with(true);
    uses(&app, "mic");
    let headset = plug();
    uses(&app, "headset");
    pactl(&["unload-module", &headset]);
    uses(&app, "mic");
    app.engine.set_every_app(false);
    is("mic");
    let headset = plug();
    is("headset");
    app.engine.set_every_app(true);
    uses(&app, "headset");
    pactl(&["unload-module", &headset]);
    uses(&app, "mic");
    drop(app);
    is("mic");
    let headset = plug();
    is("headset");

    // Somebody likes another one better than the server does.
    pactl(&["set-default-source", "mic"]);
    let app = App::with(true);
    uses(&app, "mic");
    pactl(&["unload-module", &headset]);
    let headset = plug();
    // Longer than the time between two looks at the devices.
    thread::sleep(Duration::from_millis(2500));
    uses(&app, "mic");
    drop(app);
    is("mic");
    pactl(&["unload-module", &headset]);
    written();
    println!("the server goes on choosing the microphone as before");
}

/// With the Quell microphone as the default, until the app ends.
fn every_program_hears_the_clean_voice(server: &mut Server, app: App) -> App {
    drop(app);
    the_server_goes_on_choosing_as_before(server);
    let ours = |server: &Server| server.defaults()[1] == "quell_microphone";
    let active = |app: &App| app.wait("ours is the default", |state| state.live.every_app_active);
    let player = Player::start("room", voice_in_noise());
    // It does not have to be started anew, neither at the beginning nor at the end.
    let before = Listener::to_default(Instant::now());
    let hears = |noise: bool| {
        let begin = before.heard().samples.len();
        until("twelve more seconds are heard", || {
            before.heard().samples.len() > begin + 12 * RATE
        });
        let level = quietest(&before.heard().samples[begin + RATE..]);
        assert_eq!(level > 1e-3, noise, "{level}");
    };
    hears(true);
    let app = App::with(true);
    app.engine.set_echo(false);
    app.engine.set_live(true);
    let state = active(&app);
    assert!(ours(server) && default(&state) == Some("mic"));
    app.wait("it runs", running);
    assert!(noise_by_default("mic") < 0.03);
    hears(false);

    // Somebody chooses another one, as desktops do when a headset is plugged in.
    let module = server.source("usb", "room");
    app.wait("there are two microphones", |state| {
        state.devices.inputs.len() == 2
    });
    pactl(&["set-default-source", "usb"]);
    app.wait("it is taken up", |state| {
        running(state) && default(state) == Some("usb")
    });
    until("ours is the default again", || ours(server));
    drop(app);
    assert_eq!(server.defaults()[1], "usb");
    assert!(noise_by_default("usb") > 0.5);

    // Somebody insists.
    let app = App::with(true);
    active(&app);
    pactl(&["set-default-source", "mic"]);
    until("ours is the default once more", || ours(server));
    pactl(&["set-default-source", "mic"]);
    app.wait("Quell gives in", |state| {
        !state.live.every_app && !state.live.every_app_active
    });
    thread::sleep(Duration::from_secs(3));
    assert_eq!(server.defaults()[1], "mic");
    pactl(&["unload-module", &module]);

    // The server is started anew, and has another idea of what the usual one is.
    app.engine.set_every_app(true);
    active(&app);
    drop(player);
    server.stop();
    app.wait("the server is missed", |state| {
        failed(state) == Some(Code::Other) && !state.live.every_app_active
    });
    server.restart();
    let state = active(&app);
    assert!(ours(server) && state.live.every_app && default(&state) == Some("mic"));
    drop(app);
    assert_eq!(server.defaults()[1], "mic");
    let _player = Player::start("room", voice_in_noise());
    assert!(noise_by_default("mic") > 0.5);
    println!("every program hears the clean voice by default, and the usual one afterwards");
    let app = App::new();
    app.engine.set_live(true);
    app.wait("it runs without that as well", running);
    app
}

fn the_server_is_started_anew(server: &mut Server, app: &App) {
    pactl(&["set-sink-mute", "quell_sink", "1"]);
    // PipeWire takes a second until it writes down what it remembers.
    thread::sleep(Duration::from_secs(2));
    server.stop();
    app.wait("the server is missed", |state| {
        failed(state) == Some(Code::Other)
    });
    server.restart();
    let state = app.wait("it runs again", running);
    assert_eq!(state.microphone.state, MicrophoneState::Ready);
    assert_eq!(server.ours(), 3);
    let _player = Player::start("room", voice_in_noise());
    let call = Listener::start("quell_microphone", Instant::now());
    until("the call hears him although it was muted", || call.hears());
}

/// The numbers of whatever `pactl` lists as `kind` and has `line` in its description.
fn numbers(kind: &str, line: &str) -> Vec<String> {
    let list = pactl(&["list", kind]);
    let found = list
        .split("\n\n")
        .filter(|part| part.lines().any(|is| is.trim() == line));
    let number = |part: &str| Some(part.lines().next()?.split_once('#')?.1.into());
    found.filter_map(number).collect()
}

/// Somebody has once muted and turned down in the mixer all that has to do with the app.
fn what_was_muted_once_is_heard_the_next_time(server: &Server, app: App) -> App {
    let ours = "application.name = \"Quell\"";
    let check = "media.name = \"Clean sound\"";
    let begin = |app: &App| {
        app.engine.set_listening(true);
        until("the person hears himself", || {
            !numbers("sink-inputs", check).is_empty()
        });
        let call = Listener::start("quell_microphone", Instant::now());
        until("the call hears him", || call.hears());
        call
    };
    let hush = |kind: &str, name: &str| {
        pactl(&[&format!("set-{kind}-mute"), name, "1"]);
        pactl(&[&format!("set-{kind}-volume"), name, "30%"]);
    };
    let call = begin(&app);
    hush("sink", "quell_sink");
    hush("source", "quell_sink.monitor");
    for stream in numbers("sink-inputs", ours) {
        hush("sink-input", &stream);
    }
    // The module of the microphone has a recording as well.
    let monitor = numbers("sources", "Name: quell_sink.monitor").remove(0);
    let inner = numbers("source-outputs", &format!("Source: {monitor}"));
    for stream in [numbers("source-outputs", ours), inner].concat() {
        hush("source-output", &stream);
    }
    until("the call hears nothing", || !call.hears());
    drop(call);
    drop(app);

    let app = App::new();
    app.engine.set_live(true);
    app.wait("it runs again", running);
    drop(begin(&app));
    // An app that has no microphone to choose may listen to an output instead.
    let cable = server.sink("cable");
    app.wait("there is another output", |state| {
        state
            .devices
            .outputs
            .iter()
            .any(|output| output.id == "cable")
    });
    app.engine.choose_output(Some("cable".into()));
    let call = Listener::start("cable.monitor", Instant::now());
    until("a call hears him there as well", || call.hears());
    drop(call);
    app.engine.choose_output(None);
    let streams = pactl(&["list", "sink-inputs"]);
    let check = streams.split("\n\n").find(|part| part.contains(check));
    let check = check.unwrap();
    assert!(
        check.contains(" 30% "),
        "it is as loud as he likes: {check}"
    );
    app.engine.set_listening(false);
    pactl(&["unload-module", &cable]);
    app
}

/// Something loud that never pauses.
fn music() -> Vec<f32> {
    white_noise(&mut Rng::new(6), RATE, 0.1)
}

fn the_speaker_plays() {
    let speaker = Listener::start("speaker.monitor", Instant::now());
    until("the speaker plays", || speaker.hears());
}

/// Somebody has picked the output that the microphone listens to by hand.
fn what_the_computer_plays_is_not_heard_in_calls(server: &Server) {
    let call = Listener::start("quell_microphone", Instant::now());
    let _player = Player::start("quell_sink", music());
    the_speaker_plays();
    until("the call does not hear it", || !call.hears());
    pactl(&["set-default-sink", "quell_sink"]);
    let default = |name| {
        let begun = Instant::now();
        until("another output is the default", || {
            server.defaults()[0] == name
        });
        println!(
            "{name} is the default after {:.1} s",
            begun.elapsed().as_secs_f64()
        );
    };
    default("speaker");
    the_speaker_plays();
    // PipeWire remembers what was picked, but others come first.
    server.unplug("speaker");
    default("room");
    server.sink("speaker");
    default("speaker");
    the_speaker_plays();
}

/// Music plays meanwhile, and the app is started once without any output.
fn the_only_output_is_unplugged(server: &Server, app: App) -> App {
    let _player = Player::start("speaker", music());
    the_speaker_plays();
    let call = Listener::start("quell_microphone", Instant::now());
    server.unplug("");
    app.wait("there is no output", |state| {
        state.devices.outputs.is_empty()
    });
    until("the server has turned to one of ours", || {
        server.defaults()[0].starts_with("quell_")
    });
    thread::sleep(Duration::from_secs(1));
    let level = rms(&call.heard().samples);
    assert!(level < 1e-3, "the call hears the music: {level}");
    drop(call);
    drop(app);

    let app = App::new();
    app.engine.set_live(true);
    let state = app.wait("there is no microphone either", |state| {
        failed(state) == Some(Code::NoMicrophone)
    });
    assert_eq!(state.microphone.state, MicrophoneState::Ready);
    server.furnish();
    app.wait("all is there again", running);
    the_speaker_plays();
    app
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
    // As long as nobody chooses, the server may take either of the two.
    pactl(&["set-default-source", "mic"]);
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

/// Ours has been made the microphone of the whole system, and still is when the app or the computer
/// is started anew.
fn the_choice_of_the_person_lasts(server: &mut Server, mut app: App) -> App {
    for computer in [false, true] {
        drop(app);
        assert_eq!(server.ours(), 0, "nothing is left when the app ends");
        if computer {
            server.stop();
            server.restart();
        }
        app = App::new();
        app.wait("the microphone is there", |state| {
            state.microphone.state == MicrophoneState::Ready
        });
        until("it is the one that the person has chosen", || {
            server.defaults()[1] == "quell_microphone"
        });
    }
    app
}
