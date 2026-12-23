//! Runs the `quelld` and `quell-loadtest` programs themselves, as an
//! operator would.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, ChildStderr, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

const QUELLD: &str = env!("CARGO_BIN_EXE_quelld");
const LOADTEST: &str = env!("CARGO_BIN_EXE_quell-loadtest");

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn run(program: &str, args: &[&str]) -> Output {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .env_remove("QUELL_API_KEYS")
        .env_remove("QUELL_API_KEY_FILE")
        .output()
        .unwrap_or_else(|e| panic!("cannot run {program}: {e}"))
}

/// A `quelld` on a port of its own, stopped when the test ends.
struct Server {
    child: Child,
    log: Option<BufReader<ChildStderr>>,
    address: String,
}

impl Server {
    fn start(args: &[&str]) -> Self {
        let mut child = Command::new(QUELLD)
            .args(["--listen", "127.0.0.1:0", "--threads", "2"])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .env_remove("QUELL_API_KEYS")
            .env_remove("QUELL_API_KEY_FILE")
            .spawn()
            .expect("cannot start quelld");
        let mut log = BufReader::new(child.stderr.take().unwrap());
        let mut line = String::new();
        log.read_line(&mut line)
            .expect("cannot read the log of quelld");
        // "quelld 0.1.0 listening on 127.0.0.1:38981 (2 threads, ...)"
        let address = line
            .split("listening on ")
            .nth(1)
            .and_then(|rest| rest.split(' ').next())
            .unwrap_or_else(|| panic!("quelld did not say where it listens: '{line}'"))
            .to_string();
        assert!(
            line.starts_with(&format!("quelld {} ", quell::VERSION)),
            "{line}"
        );
        Self {
            child,
            log: Some(log),
            address,
        }
    }

    /// Asks the server to stop, as `docker stop` or systemd would.
    fn terminate(&self) {
        let status = Command::new("sh")
            .arg("-c")
            .arg(format!("kill -TERM {}", self.child.id()))
            .status()
            .expect("cannot run sh");
        assert!(status.success(), "the server could not be signalled");
    }

    /// Waits for the server to end by itself.
    fn wait(&mut self) -> ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(status) = self.child.try_wait().expect("cannot wait for quelld") {
                return status;
            }
            assert!(Instant::now() < deadline, "quelld did not stop");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The rest of what the server logged.
    fn rest_of_log(&mut self) -> String {
        let mut rest = String::new();
        if let Some(mut log) = self.log.take() {
            log.read_to_string(&mut rest)
                .expect("cannot read the log of quelld");
        }
        rest
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn help_and_version_are_printed() {
    let help = run(QUELLD, &["--help"]);
    assert!(help.status.success());
    let help = text(&help.stdout);
    for word in [
        "--listen",
        "--api-key-file",
        "--check",
        "/v1/stream",
        "/v1/denoise",
        "/metrics",
    ] {
        assert!(
            help.contains(word),
            "the help of quelld does not mention {word}"
        );
    }
    let version = run(QUELLD, &["--version"]);
    assert_eq!(
        text(&version.stdout),
        format!("quelld {}\n", quell::VERSION)
    );

    let help = run(LOADTEST, &["--help"]);
    assert!(help.status.success());
    for word in ["--connections", "--duration", "--flood", "--json"] {
        assert!(
            text(&help.stdout).contains(word),
            "the help does not mention {word}"
        );
    }
}

#[test]
fn mistakes_on_the_command_line_end_with_status_2() {
    for (program, name, args) in [
        (QUELLD, "quelld", &["--no-such-option"][..]),
        (QUELLD, "quelld", &["--threads", "many"]),
        (QUELLD, "quelld", &["--listen"]),
        (LOADTEST, "quell-loadtest", &["--no-such-option"]),
        (LOADTEST, "quell-loadtest", &["--connections", "few"]),
    ] {
        let output = run(program, args);
        assert_eq!(output.status.code(), Some(2), "{name} {args:?}");
        assert!(
            output.stdout.is_empty(),
            "{name} {args:?} wrote to standard output"
        );
        let message = text(&output.stderr);
        assert!(
            message.starts_with(&format!("{name}: ")),
            "{name} {args:?} said: {message}"
        );
    }
}

#[test]
fn an_address_in_use_is_reported() {
    let server = Server::start(&[]);
    let second = run(QUELLD, &["--listen", &server.address]);
    assert_eq!(second.status.code(), Some(1));
    let message = text(&second.stderr);
    assert!(
        message.starts_with("quelld: cannot listen on "),
        "{message}"
    );
}

#[test]
fn the_load_tester_drives_a_server_that_then_stops_cleanly() {
    let mut server = Server::start(&[]);

    // The probe that the container image uses as its health check.
    let probe = run(QUELLD, &["--check", "--listen", &server.address]);
    assert!(probe.status.success(), "{}", text(&probe.stderr));

    let report = run(
        LOADTEST,
        &[
            "--connections",
            "4",
            "--duration",
            "1",
            "--json",
            &server.address,
        ],
    );
    assert!(report.status.success(), "{}", text(&report.stderr));
    let report: Value = serde_json::from_slice(&report.stdout)
        .unwrap_or_else(|e| panic!("not JSON ({e}): {}", text(&report.stdout)));
    assert_eq!(report["connections"], 4);
    assert_eq!(report["completed"], 4);
    assert_eq!(report["failed"], 0);
    // One second on each stream, and the 20 ms that the engine holds back.
    let audio = report["audio_seconds"].as_f64().unwrap();
    assert!((3.9..=4.1).contains(&audio), "{audio} s of audio came back");
    assert!(report["round_trip_ms"]["p50"].as_f64().unwrap() > 0.0);
    let cost = &report["server"];
    if cfg!(target_os = "linux") {
        assert!(cost["idle_bytes"].is_u64(), "{cost}");
        assert!(
            (3.9..=4.1).contains(&cost["audio_seconds"].as_f64().unwrap()),
            "{cost}"
        );
    } else {
        // The server knows what it uses from /proc.
        assert!(cost.is_null(), "{cost}");
    }

    let table = run(
        LOADTEST,
        &["-c", "2", "-d", "1", "--flood", &server.address],
    );
    assert!(table.status.success(), "{}", text(&table.stderr));
    let table = text(&table.stdout);
    assert!(table.contains("2 completed, 0 failed"), "{table}");

    server.terminate();
    let status = server.wait();
    assert_eq!(status.code(), Some(0), "quelld ended with {status}");
    assert_eq!(server.rest_of_log(), "quelld: shutting down\n");

    let probe = run(QUELLD, &["--check", "--listen", &server.address]);
    assert_eq!(probe.status.code(), Some(1), "nothing listens any more");
    let failed = run(LOADTEST, &["-c", "2", "-d", "1", "--json", &server.address]);
    assert_eq!(
        failed.status.code(),
        Some(1),
        "a test without a server must fail"
    );
    let failed: Value = serde_json::from_slice(&failed.stdout).unwrap();
    assert_eq!(failed["failed"], 2);
}

/// With its log piped into a program that has ended (`quelld 2>&1 | tee log`
/// and Ctrl-C reaches `tee` first), the server used to abort while announcing
/// its shutdown, cutting every stream off without the grace period.
#[test]
fn the_server_stops_cleanly_after_its_log_reader_has_gone() {
    let mut server = Server::start(&[]);
    drop(server.log.take());
    server.terminate();
    let status = server.wait();
    assert_eq!(status.code(), Some(0), "quelld ended with {status}");
}

/// `quelld --help | head -1` and the like: whoever has read enough is not an
/// error, and certainly not a reason to abort.
#[test]
fn a_reader_that_goes_away_ends_the_programs_quietly() {
    let server = Server::start(&[]);
    for (program, args) in [
        (QUELLD, &["--help"][..]),
        (QUELLD, &["--version"]),
        (LOADTEST, &["--help"]),
        (LOADTEST, &["-c", "2", "-d", "1", &server.address]),
        (LOADTEST, &["-c", "2", "-d", "1", "--json", &server.address]),
    ] {
        let (reader, writer) = std::io::pipe().expect("cannot create a pipe");
        drop(reader);
        let output = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(writer)
            .stderr(Stdio::piped())
            .output()
            .expect("cannot run the program");
        assert_eq!(
            output.status.code(),
            Some(0),
            "{program} {args:?} ended with {}: {}",
            output.status,
            text(&output.stderr)
        );
        // Elsewhere the load tester has something to say about costs that it
        // cannot show.
        if cfg!(target_os = "linux") {
            assert!(
                output.stderr.is_empty(),
                "{program} {args:?} said: {}",
                text(&output.stderr)
            );
        }
    }
}
