//! Runs the `quell` program itself, as a user would.

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

const QUELL: &str = env!("CARGO_BIN_EXE_quell");

/// A directory of its own for one test, removed when the test ends.
struct Workspace(PathBuf);

impl Workspace {
    fn new(test: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("quell-cli-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("cannot create a directory for the test");
        Self(dir)
    }

    fn path(&self, name: &str) -> String {
        self.0
            .join(name)
            .to_str()
            .expect("the path is not UTF-8")
            .to_string()
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn quell(args: &[&str]) -> Output {
    Command::new(QUELL)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("cannot run quell")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Runs `quell` and insists that it succeeds; returns its standard output.
fn ok(args: &[&str]) -> String {
    let output = quell(args);
    assert!(
        output.status.success(),
        "quell {args:?} failed with {}: {}",
        output.status,
        text(&output.stderr)
    );
    text(&output.stdout)
}

/// The samples of a WAV file.
fn samples(path: &str) -> Vec<f32> {
    quell::wav::read_file(path)
        .expect("cannot read the WAV file")
        .1
}

/// Sample rate, channels and samples per channel of a WAV file.
fn layout(path: &str) -> (u32, u16, usize) {
    let (spec, samples) = quell::wav::read_file(path).expect("cannot read the WAV file");
    (
        spec.sample_rate,
        spec.channels,
        samples.len() / spec.channels as usize,
    )
}

#[test]
fn info_and_help_describe_the_program() {
    let info = ok(&["info"]);
    assert!(
        info.starts_with(&format!("quell {}\n", quell::VERSION)),
        "{info}"
    );
    assert!(info.contains(quell::simd_backend()), "{info}");
    assert!(info.contains("48000"), "{info}");

    let help = ok(&["--help"]);
    for command in ["denoise", "stream", "bench", "eval", "mix", "synth", "info"] {
        assert!(
            help.contains(command),
            "the help does not mention '{command}'"
        );
    }
    assert_eq!(ok(&[]), help, "no arguments at all should print the help");
    assert_eq!(ok(&["--version"]), format!("quell {}\n", quell::VERSION));
}

#[test]
fn mistakes_are_reported_on_standard_error_with_a_failure_status() {
    for args in [
        &["frobnicate"][..],
        &["denoise"],
        &["denoise", "/nonexistent/input.wav"],
        &["denoise", "--no-such-option", "x.wav"],
        &["stream"],
        &["stream", "--rate", "11025"],
        &["bench", "--rate", "seven"],
    ] {
        let output = quell(args);
        assert_eq!(output.status.code(), Some(1), "quell {args:?}");
        assert!(
            output.stdout.is_empty(),
            "quell {args:?} wrote to standard output"
        );
        let message = text(&output.stderr);
        assert!(
            message.starts_with("quell: "),
            "quell {args:?} said: {message}"
        );
        assert_eq!(message.lines().count(), 1, "quell {args:?} said: {message}");
    }
}

#[test]
fn a_noisy_file_is_cleaned_and_scores_better_than_before() {
    let dir = Workspace::new("denoise");
    let (noisy, clean, out) = (
        dir.path("noisy.wav"),
        dir.path("clean.wav"),
        dir.path("out.wav"),
    );
    ok(&[
        "synth",
        "--kind",
        "noisy",
        "--seconds",
        "6",
        "--snr",
        "5",
        "-o",
        &noisy,
        "--clean",
        &clean,
    ]);
    assert_eq!(layout(&noisy), (16000, 1, 96000));

    let before = ok(&[
        "eval",
        "--clean",
        &clean,
        "--noisy",
        &noisy,
        "--enhanced",
        &noisy,
    ]);
    ok(&["denoise", "--quiet", "--model", "statistical", &noisy, &out]);
    assert_eq!(layout(&out), layout(&noisy), "the length or layout changed");
    let after = ok(&[
        "eval",
        "--clean",
        &clean,
        "--noisy",
        &noisy,
        "--enhanced",
        &out,
    ]);

    let reduction = |report: &str| -> f32 {
        let line = report
            .lines()
            .find(|line| line.starts_with("noise reduction in speech pauses"))
            .unwrap_or_else(|| panic!("no noise reduction in:\n{report}"));
        let value = line
            .rsplit(':')
            .next()
            .unwrap()
            .trim()
            .trim_end_matches(" dB");
        value
            .parse()
            .unwrap_or_else(|_| panic!("cannot read '{value}'"))
    };
    assert!(
        reduction(&before).abs() < 0.1,
        "the input against itself:\n{before}"
    );
    assert!(
        reduction(&after) > 10.0,
        "too little noise was removed:\n{after}"
    );
}

#[test]
fn the_model_can_be_chosen_by_name() {
    let dir = Workspace::new("model");
    let noisy = dir.path("noisy.wav");
    ok(&["synth", "--seconds", "2", "-o", &noisy]);
    let clean = |name: &str, model: &[&str]| {
        let out = dir.path(name);
        ok(&[&["denoise", "-q", &noisy, &out], model].concat());
        assert_eq!(layout(&out), layout(&noisy));
        samples(&out)
    };
    let neural = clean("a.wav", &["--model", "neural"]);
    assert!(clean("b.wav", &[]) == neural, "neural is the default");
    let statistical = clean("c.wav", &["-m", "statistical"]);
    assert!(statistical != neural, "the models must differ");

    let info = ok(&["info"]);
    assert!(info.contains("neural (latency 20 ms)"), "{info}");
    assert!(info.contains("statistical (latency 10 ms)"), "{info}");
    let bench = ok(&["bench", "-m", "statistical", "--seconds", "0.1"]);
    assert!(bench.contains("statistical model"), "{bench}");

    let wrong = quell(&["denoise", "--model", "magic", &noisy]);
    assert_eq!(wrong.status.code(), Some(1));
    let message = text(&wrong.stderr);
    assert!(message.contains("invalid value 'magic'"), "{message}");
}

#[test]
fn the_default_output_name_is_derived_from_the_input() {
    let dir = Workspace::new("default-name");
    let noisy = dir.path("call.wav");
    ok(&["synth", "--seconds", "1", "--rate", "8000", "-o", &noisy]);
    let summary = quell(&["denoise", &noisy]);
    assert!(summary.status.success(), "{}", text(&summary.stderr));
    assert!(
        summary.stdout.is_empty(),
        "the summary belongs on standard error"
    );
    assert!(
        text(&summary.stderr).contains("8000 Hz"),
        "{}",
        text(&summary.stderr)
    );
    assert_eq!(layout(&dir.path("call.denoised.wav")), (8000, 1, 8000));
}

#[test]
fn a_pipe_carries_the_same_audio_as_a_file() {
    let dir = Workspace::new("pipe");
    let (noisy, by_name, by_pipe) = (dir.path("n.wav"), dir.path("a.wav"), dir.path("b.wav"));
    ok(&["synth", "--seconds", "3", "-o", &noisy]);
    ok(&["denoise", "-q", "--prime", "0", &noisy, &by_name]);

    let piped = Command::new(QUELL)
        .args(["denoise", "-q", "-", "-o", "-"])
        .stdin(std::fs::File::open(&noisy).unwrap())
        .output()
        .expect("cannot run quell");
    assert!(piped.status.success(), "{}", text(&piped.stderr));
    std::fs::write(&by_pipe, &piped.stdout).unwrap();

    assert_eq!(samples(&by_name), samples(&by_pipe));
}

/// `quell info | head -1` used to abort: printing to a pipe whose reader has
/// gone is an error that `println!` turns into a panic.
#[cfg(unix)]
#[test]
fn a_reader_that_goes_away_ends_the_program_quietly() {
    let dir = Workspace::new("closed-pipe");
    let noisy = dir.path("noisy.wav");
    ok(&["synth", "--seconds", "2", "-o", &noisy]);

    for args in [
        &["info"][..],
        &["--help"],
        &["--version"],
        &["denoise", "--help"],
        &["bench", "--rate", "8000", "--seconds", "0.2"],
        &["eval", "--clean", &noisy, "--noisy", &noisy],
        &["denoise", "-q", &noisy, "-o", "-"],
    ] {
        // A pipe that nobody reads: the first write to it fails.
        let (reader, writer) = std::io::pipe().expect("cannot create a pipe");
        drop(reader);
        let output = Command::new(QUELL)
            .args(args)
            .stdin(Stdio::null())
            .stdout(writer)
            .stderr(Stdio::piped())
            .output()
            .expect("cannot run quell");
        assert_eq!(
            output.status.code(),
            Some(0),
            "quell {args:?} ended with {}: {}",
            output.status,
            text(&output.stderr)
        );
        assert!(
            output.stderr.is_empty(),
            "quell {args:?} said: {}",
            text(&output.stderr)
        );
    }

    // Nobody listening for the complaint either: the status still tells.
    let (reader, writer) = std::io::pipe().expect("cannot create a pipe");
    drop(reader);
    let status = Command::new(QUELL)
        .args(["denoise", "/nonexistent/input.wav"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(writer)
        .status()
        .expect("cannot run quell");
    assert_eq!(status.code(), Some(1), "ended with {status}");
}

/// Interleaved 16-bit silence with a little noise, as raw bytes.
fn raw_stereo(sample_frames: usize) -> Vec<u8> {
    (0..sample_frames * 2)
        .flat_map(|n| (((n * 7919) % 2001) as i16 - 1000).to_le_bytes())
        .collect()
}

fn with_input(args: &[&str], input: &[u8]) -> Output {
    use std::io::Write;
    let mut child = Command::new(QUELL)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("cannot run quell");
    let mut stdin = child.stdin.take().unwrap();
    let input = input.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let output = child.wait_with_output().unwrap();
    writer.join().unwrap();
    output
}

#[test]
fn stereo_input_that_ends_inside_a_sample_frame_is_not_fatal() {
    // One byte beyond whole frames: the stray byte is dropped.
    let whole = raw_stereo(1600);
    let mut ragged = whole.clone();
    ragged.push(0x55);
    let clean = with_input(&["stream", "-r", "16000", "-c", "2"], &whole);
    let odd = with_input(&["stream", "-r", "16000", "-c", "2"], &ragged);
    assert!(odd.status.success(), "{}", text(&odd.stderr));
    assert_eq!(odd.stdout, clean.stdout);
    // A single stray byte and nothing else.
    let lone = with_input(&["stream", "-r", "16000", "-c", "2"], &[1]);
    assert!(lone.status.success(), "{}", text(&lone.stderr));

    let dir = Workspace::new("ragged");
    let (input, output) = (dir.path("in.wav"), dir.path("out.wav"));
    let spec = quell::wav::WavSpec::pcm16(16000, 2);
    let samples: Vec<f32> = (0..6401).map(|n| (n as f32 * 0.37).sin() * 0.1).collect();
    let mut file = quell::wav::encode(spec, &samples[..6400]).unwrap();
    // One more sample than whole frames, declared in the header.
    file.extend_from_slice(&[0, 1]);
    let data = (file.len() - 44) as u32;
    file[40..44].copy_from_slice(&data.to_le_bytes());
    file[4..8].copy_from_slice(&(data + 36).to_le_bytes());
    std::fs::write(&input, &file).unwrap();
    ok(&["denoise", "-q", &input, &output]);
    assert_eq!(layout(&output), (16000, 2, 3200));
}

#[test]
fn the_echo_of_a_loudspeaker_is_removed() {
    use quell::synth::{rms, speech_like, Rng};
    use quell::wav::{encode, WavSpec};
    let dir = Workspace::new("echo");
    let rate = 16000;
    let len = 5 * rate as usize;
    let played = speech_like(&mut Rng::new(3), rate, len);
    let echo: Vec<f32> = std::iter::repeat_n(0.0, 1600)
        .chain(played.iter().map(|x| 0.4 * x))
        .take(len)
        .collect();
    let both: Vec<f32> = echo
        .iter()
        .zip(&played)
        .flat_map(|(e, p)| [*e, *p])
        .collect();
    // The recording of the loudspeaker is in stereo and ends early.
    let twice: Vec<f32> = played.iter().flat_map(|p| [*p, *p]).collect();
    let write = |name: &str, channels, samples: &[f32]| {
        let path = dir.path(name);
        let file = encode(WavSpec::float32(rate, channels), samples).unwrap();
        std::fs::write(&path, file).unwrap();
        path
    };
    let microphone = write("microphone.wav", 1, &echo);
    let loudspeaker = write("loudspeaker.wav", 2, &twice[..2 * (len - 1600)]);
    let call = write("call.wav", 2, &both);
    let (apart, together) = (dir.path("apart.wav"), dir.path("together.wav"));
    ok(&["denoise", "-q", "-l", &loudspeaker, &microphone, &apart]);
    ok(&["denoise", "-q", "--echo", &call, &together]);
    assert_eq!(layout(&apart), (rate, 1, len));
    assert_eq!(layout(&together), (rate, 1, len));
    // The noise and the way of the echo are learned from the opening, so it
    // is quiet from the first word on.
    assert!(rms(&samples(&apart)) < 0.02 * rms(&echo));
    assert!(rms(&samples(&together)) < 0.02 * rms(&echo));

    // The same through a pipe.
    let raw: Vec<u8> = both.iter().flat_map(|x| x.to_le_bytes()).collect();
    let args = ["stream", "-r", "16000", "-c", "2", "-f", "f32le", "-e"];
    let piped = with_input(&args, &raw);
    assert!(piped.status.success(), "{}", text(&piped.stderr));
    // One channel less, and 20 ms more.
    assert_eq!(piped.stdout.len(), raw.len() / 2 + 320 * 4);

    // The recording of the loudspeaker may begin late, and it may end early,
    // but if much is missing that is said.
    let late = |by: usize| {
        let late: Vec<f32> = std::iter::repeat_n(0.0, by)
            .chain(played.iter().copied())
            .take(len)
            .collect();
        let late = write("late.wav", 1, &late);
        let result = quell(&["denoise", "-l", &late, &microphone, &apart]);
        assert!(result.status.success());
        text(&result.stderr)
    };
    // The echo comes 100 ms after what is played.
    let said = late(1600 + 2400);
    assert_eq!(said.lines().count(), 1, "only the summary: {said}");
    assert!(rms(&samples(&apart)[..4 * len / 5]) < 0.02 * rms(&echo));
    let said = late(1600 + 3600);
    assert!(said.contains("too early to be removed"), "{said}");
    let short = write("short.wav", 1, &played[..3 * len / 5]);
    let empty = write("empty.wav", 1, &[]);
    for (file, remark) in [(&short, "ends 2.0 s before"), (&empty, "is empty")] {
        let result = quell(&["denoise", "-l", file, &microphone, &apart]);
        assert!(result.status.success());
        let said = text(&result.stderr);
        assert!(said.contains(remark), "{said}");
        let result = quell(&["denoise", "-q", "-l", file, &microphone, &apart]);
        assert!(result.status.success() && result.stderr.is_empty());
    }

    // In a stream the loudspeaker must come first.
    let swapped: Vec<u8> = echo[1600..]
        .iter()
        .zip(std::iter::repeat_n(&0.0, 400).chain(&played))
        .flat_map(|(e, p)| [*e, *p])
        .flat_map(f32::to_le_bytes)
        .collect();
    let warned = with_input(&args, &swapped);
    assert!(warned.status.success());
    let said = text(&warned.stderr);
    assert!(
        said.contains("hold the microphone back") && said.lines().count() == 1,
        "{said}"
    );

    // What does not go together is refused.
    let wide = dir.path("wide.wav");
    ok(&["synth", "--rate", "48000", "--seconds", "1", "-o", &wide]);
    for args in [
        &["denoise", "-l", &wide, &microphone, &apart][..],
        &["denoise", "-l", &loudspeaker, "-e", &call, &apart],
        &["denoise", "-e", &microphone, &apart],
        &["denoise", "-l", &microphone, &microphone, &apart],
        &["stream", "-r", "16000", "-e"],
    ] {
        let refused = quell(args);
        assert_eq!(refused.status.code(), Some(1), "{args:?}");
        assert!(!refused.stderr.is_empty());
    }
    assert_eq!(layout(&apart), (rate, 1, len));
}

#[test]
fn somebody_far_away_is_held_back_if_that_is_wanted() {
    use quell::synth::rms;

    let dir = Workspace::new("near");
    let rate = 16000;
    let mut rng = quell::synth::Rng::new(4);
    let voice = quell::synth::speech_like(&mut rng, rate, 6 * rate as usize);
    let sound: Vec<f32> = [0.5, 0.03]
        .iter()
        .flat_map(|gain| voice.iter().map(move |x| gain * x))
        .collect();
    let [both, plain, near] = ["both.wav", "plain.wav", "near.wav"].map(|name| dir.path(name));
    let file = quell::wav::encode(quell::wav::WavSpec::float32(rate, 1), &sound).unwrap();
    std::fs::write(&both, file).unwrap();
    ok(&["denoise", "-q", &both, &plain]);
    ok(&["denoise", "-q", "--only-near", &both, &near]);
    let (plain, near) = (samples(&plain), samples(&near));
    let (first, late) = (..6 * rate as usize, 7 * rate as usize..);
    assert!(rms(&near[first]) > 0.95 * rms(&plain[first]));
    assert!(rms(&near[late.clone()]) < 0.3 * rms(&plain[late]));
}

#[test]
fn a_quiet_voice_becomes_louder_in_files_and_pipes() {
    use quell::synth::rms;

    let dir = Workspace::new("voice");
    let rate = 16000;
    let mut rng = quell::synth::Rng::new(4);
    let voice = quell::synth::speech_like(&mut rng, rate, 5 * rate as usize);
    // In stereo, and further to the left.
    let both: Vec<f32> = voice.iter().flat_map(|x| [0.03 * x, 0.01 * x]).collect();
    let (quiet, plain, better) = (
        dir.path("quiet.wav"),
        dir.path("plain.wav"),
        dir.path("better.wav"),
    );
    let file = quell::wav::encode(quell::wav::WavSpec::float32(rate, 2), &both).unwrap();
    std::fs::write(&quiet, file).unwrap();
    ok(&["denoise", "-q", &quiet, &plain]);
    ok(&["denoise", "-q", "--voice", &quiet, &better]);
    assert_eq!(layout(&better), (rate, 2, voice.len()));
    let sides = |x: &[f32]| {
        [0, 1].map(|side| rms(&x.iter().skip(side).step_by(2).copied().collect::<Vec<_>>()))
    };
    let (before, after) = (sides(&samples(&plain)), sides(&samples(&better)));
    assert!(after[0] > 3.0 * before[0], "{before:?} -> {after:?}");
    let moved = (after[0] / after[1]) / (before[0] / before[1]);
    assert!((0.95..1.05).contains(&moved), "moved by {moved}");

    let raw: Vec<u8> = both.iter().flat_map(|x| x.to_le_bytes()).collect();
    let args = ["stream", "-r", "16000", "-c", "2", "-f", "f32le", "--voice"];
    let piped = with_input(&args, &raw);
    assert!(piped.status.success(), "{}", text(&piped.stderr));
    let out: Vec<f32> = piped
        .stdout
        .as_chunks()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    assert_eq!(out.len(), both.len() + 2 * 320);
    let late = 3 * 2 * rate as usize..;
    assert!(rms(&out[late.clone()]) > 3.0 * rms(&samples(&plain)[late]));
}

#[test]
fn a_run_that_is_refused_leaves_the_output_alone() {
    let dir = Workspace::new("refused");
    let (input, output) = (dir.path("in.wav"), dir.path("precious.wav"));
    // 11.025 kHz is not a rate the engine takes.
    let spec = quell::wav::WavSpec::pcm16(11025, 1);
    std::fs::write(&input, quell::wav::encode(spec, &[0.0; 1000]).unwrap()).unwrap();
    std::fs::write(&output, b"do not lose me").unwrap();
    let refused = quell(&["denoise", &input, &output]);
    assert_eq!(refused.status.code(), Some(1));
    assert_eq!(std::fs::read(&output).unwrap(), b"do not lose me");

    // Two names for one file are the same file.
    #[cfg(unix)]
    {
        let (noisy, link) = (dir.path("noisy.wav"), dir.path("link.wav"));
        ok(&["synth", "--seconds", "1", "-o", &noisy]);
        std::fs::hard_link(&noisy, &link).unwrap();
        let before = std::fs::read(&noisy).unwrap();
        let same = quell(&["denoise", &noisy, &link]);
        assert_eq!(same.status.code(), Some(1));
        assert!(
            text(&same.stderr).contains("same file"),
            "{}",
            text(&same.stderr)
        );
        assert_eq!(std::fs::read(&noisy).unwrap(), before);
    }
}

#[test]
fn nothing_that_is_read_is_written_over() {
    let dir = Workspace::new("spared");
    let make = |name: &str, seed: &str| {
        let path = dir.path(name);
        ok(&["synth", "--seconds", "1", "--seed", seed, "-o", &path]);
        path
    };
    let (near, far) = (make("near.wav", "1"), make("far.wav", "2"));
    let before = [&near, &far].map(|path| std::fs::read(path).unwrap());
    let names = vec![far.clone(), dir.path("./far.wav")];
    // Windows does not tell that two names are one file, and lets few people make links.
    #[cfg(unix)]
    let names = {
        let (hard, soft) = (dir.path("hard.wav"), dir.path("soft.wav"));
        std::fs::hard_link(&far, &hard).unwrap();
        std::os::unix::fs::symlink(&far, &soft).unwrap();
        [names, vec![hard, soft]].concat()
    };
    for name in &names {
        for args in [
            &["denoise", "-l", &far, &near, name][..],
            &["denoise", "-l", name, &near, "-o", &far],
            &["denoise", "-l", &far, "-", name],
            &["mix", "--speech", &near, "--noise", &far, "-o", name],
            &["mix", "--speech", name, "--noise", &near, "-o", &far],
            &[
                "mix",
                "--speech",
                &near,
                "--noise",
                &far,
                "-o",
                &dir.path("new.wav"),
                "--clean",
                name,
            ],
        ] {
            let refused = with_input(args, &before[0]);
            assert_eq!(refused.status.code(), Some(1), "{args:?}");
            let said = text(&refused.stderr);
            assert!(said.contains("same file"), "{args:?}: {said}");
        }
    }
    // The name that is made up when none is given counts as well.
    let made_up = dir.path("near.denoised.wav");
    std::fs::copy(&far, &made_up).unwrap();
    let refused = quell(&["denoise", "-l", &made_up, &near]);
    assert_eq!(refused.status.code(), Some(1));
    assert_eq!(std::fs::read(&made_up).unwrap(), before[1]);
    let after = [&near, &far].map(|path| std::fs::read(path).unwrap());
    assert!(before == after);
    assert!(!std::path::Path::new(&dir.path("new.wav")).exists());
}

#[test]
fn scores_that_do_not_exist_are_null_in_json() {
    let dir = Workspace::new("eval-json");
    let (flat, noisy) = (dir.path("flat.wav"), dir.path("noisy.wav"));
    ok(&["synth", "--kind", "white", "--seconds", "1", "-o", &flat]);
    ok(&[
        "synth",
        "--kind",
        "white",
        "--seconds",
        "1",
        "--seed",
        "2",
        "-o",
        &noisy,
    ]);
    // Steady noise as the reference has no pauses to measure.
    let report = ok(&["eval", "--json", "--clean", &flat, "--noisy", &noisy]);
    assert!(
        !report.contains("NaN") && !report.contains("inf"),
        "{report}"
    );
    assert!(
        report.contains("\"pause_noise_reduction\":null"),
        "{report}"
    );
}

#[test]
fn absurd_benchmark_sizes_are_refused() {
    for args in [
        &["bench", "--seconds", "1e18"][..],
        &["bench", "--streams", "99999999999"],
    ] {
        let output = quell(args);
        assert_eq!(
            output.status.code(),
            Some(1),
            "quell {args:?}: {}",
            output.status
        );
    }
}

#[cfg(unix)]
#[test]
fn an_argument_that_is_not_text_is_reported() {
    use std::os::unix::ffi::OsStrExt;
    let odd = std::ffi::OsStr::from_bytes(b"caf\xe9.wav");
    let output = Command::new(QUELL)
        .arg("denoise")
        .arg(odd)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(1),
        "ended with {}",
        output.status
    );
    assert!(
        text(&output.stderr).contains("not valid UTF-8"),
        "{}",
        text(&output.stderr)
    );
}
