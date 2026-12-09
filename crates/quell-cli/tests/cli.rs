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
    ok(&["denoise", "--quiet", &noisy, &out]);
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
