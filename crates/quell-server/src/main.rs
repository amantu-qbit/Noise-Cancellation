//! `quelld`: the Quell noise cancellation server.

#[macro_use]
mod console;

use std::future::Future;
use std::net::SocketAddr;
use std::process::ExitCode;
use std::time::Duration;

use quell_server::{streams_per_thread, ServerConfig};
use tokio::net::TcpListener;

const HELP: &str = "\
quelld - real-time noise cancellation server

USAGE:
    quelld [OPTIONS]

Every option can also be set through the environment variable shown.

OPTIONS:
    -l, --listen <ADDR>             Address to listen on [QUELL_LISTEN, default 0.0.0.0:8080]
    -t, --threads <N>               Worker threads [QUELL_THREADS, default: one per CPU]
    -m, --model <NAME>              Model for requests that do not name one: neural removes most
                                    noise but not other voices, statistical steady noise only,
                                    for much less work [QUELL_MODEL, default neural]
        --max-connections <N>       Connections with an ordinary request at once; a stream
                                    is not counted [QUELL_MAX_CONNECTIONS, default 1024]
        --max-streams <N>           Concurrent WebSocket streams of one channel; further ones
                                    get a 503. Every channel counts, with echo=true every
                                    microphone twice [QUELL_MAX_STREAMS, default: 200 per
                                    worker thread, 100 on processors without AVX2]
        --max-batch <N>             Concurrent batch requests [QUELL_MAX_BATCH, default 8]
        --max-channels <N>          Channels per stream or file [QUELL_MAX_CHANNELS, default 8]
        --max-message-bytes <SIZE>  Largest WebSocket message [QUELL_MAX_MESSAGE_BYTES, default 1m]
        --max-body-bytes <SIZE>     Largest batch upload [QUELL_MAX_BODY_BYTES, default 1g]
        --batch-buffer-bytes <SIZE> Reply held per batch request for a client that is not
                                    reading yet [QUELL_BATCH_BUFFER_BYTES, default 32m]
        --idle-timeout <SECONDS>    Close a stream or upload that is silent for this long,
                                    or a client that does not read for this long
                                    [QUELL_IDLE_TIMEOUT, default 30]
        --batch-timeout <SECONDS>   Longest a batch request may take in all
                                    [QUELL_BATCH_TIMEOUT, default 600]
        --header-timeout <SECONDS>  Time to send a request; also closes connections left
                                    unused [QUELL_HEADER_TIMEOUT, default 10]
        --shutdown-grace <SECONDS>  Time for requests to finish on SIGTERM
                                    [QUELL_SHUTDOWN_GRACE, default 10]
        --api-key-file <PATH>       File with one API key per line [QUELL_API_KEY_FILE]
        --check                     Ask the server that listens on the configured address
                                    whether it is healthy and exit with 0 if so; for the
                                    health check of a container without a shell
    -h, --help                      Print this help
    -V, --version                   Print the version

Sizes take an optional k, m or g suffix. API keys can also be given in
QUELL_API_KEYS, separated by commas; without any key the server is open.

ENDPOINTS:
    GET  /v1/stream?sample_rate=16000[&channels=1]
                   [&format=s16le|f32le|mulaw|alaw]
                   [&model=neural|statistical][&attenuation_db=60]
                   [&high_pass=true][&vad=100][&echo=false]
                   [&voice=false][&only_near=false]
         WebSocket. Send raw PCM in binary messages; cleaned PCM comes back
         20 ms later, or 10 ms with the statistical model. With echo=true the
         last channel is what the loudspeaker plays: its echo is removed from
         the others, and only they come back. The echo may come up to 1.2
         seconds after what it stems from, but not before it: send what is
         played no later than the microphone hears it. With voice=true the
         voice is made to sound better, whatever microphone it comes through:
         natural tone, even level, no sharp s. All channels are treated
         alike, so open a stream for each voice. With only_near=true the
         output is silent while nobody but others, much softer than the voice
         at the microphone, can be heard.
    POST /v1/denoise[?model=neural|statistical][&attenuation_db=60]
                    [&high_pass=true][&prime=3][&echo=false]
                    [&voice=false][&only_near=false]
         Upload a WAV file (or raw PCM with sample_rate, channels and format
         in the query); the cleaned audio is the response. The noise is first
         learned from the opening 'prime' seconds, so the response starts
         once that much has arrived.
    GET  /v1/info, /healthz, /metrics
";

#[derive(Debug)]
struct Options {
    listen: String,
    /// Probe a running server instead of starting one.
    check: bool,
    threads: usize,
    shutdown_grace: Duration,
    config: ServerConfig,
}

fn parse_size(text: &str) -> Option<u64> {
    let text = text.trim().to_ascii_lowercase();
    let (digits, shift) = match text.chars().last()? {
        'k' => (&text[..text.len() - 1], 10),
        'm' => (&text[..text.len() - 1], 20),
        'g' => (&text[..text.len() - 1], 30),
        _ => (text.as_str(), 0),
    };
    digits.trim().parse::<u64>().ok()?.checked_shl(shift)
}

/// The settings, from flags first and the environment second.
fn options(
    args: &[String],
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<Options>, String> {
    let mut flags: Vec<(String, String)> = Vec::new();
    let mut check = false;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let name = match arg {
            "--check" => {
                check = true;
                i += 1;
                continue;
            }
            "-h" | "--help" => {
                out!("{HELP}");
                return Ok(None);
            }
            "-V" | "--version" => {
                outln!("quelld {}", quell::VERSION);
                return Ok(None);
            }
            "-l" => "--listen",
            "-t" => "--threads",
            "-m" => "--model",
            other => other,
        };
        const KNOWN: [&str; 15] = [
            "--listen",
            "--threads",
            "--model",
            "--max-connections",
            "--header-timeout",
            "--max-streams",
            "--max-batch",
            "--max-channels",
            "--max-message-bytes",
            "--max-body-bytes",
            "--batch-buffer-bytes",
            "--idle-timeout",
            "--batch-timeout",
            "--shutdown-grace",
            "--api-key-file",
        ];
        let (name, inline) = match name.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (name, None),
        };
        if !KNOWN.contains(&name) {
            return Err(format!("unknown option '{arg}' (see --help)"));
        }
        let value = match inline {
            Some(value) => value,
            None => {
                i += 1;
                args.get(i)
                    .cloned()
                    .ok_or(format!("{name} needs a value"))?
            }
        };
        flags.push((name.to_string(), value));
        i += 1;
    }

    // Look a setting up by flag, then by environment variable.
    let lookup = |flag: &str, variable: &str| -> Option<(String, String)> {
        flags
            .iter()
            .rev()
            .find(|(name, _)| name == flag)
            .map(|(name, value)| (name.clone(), value.clone()))
            .or_else(|| env(variable).map(|value| (variable.to_string(), value)))
    };
    let number = |flag: &str, variable: &str, default: u64, least: u64| -> Result<u64, String> {
        match lookup(flag, variable) {
            None => Ok(default),
            Some((source, value)) => match parse_size(&value) {
                Some(n) if n >= least => Ok(n),
                _ => Err(format!("{source}: '{value}' is not a valid value")),
            },
        }
    };
    let seconds = |flag: &str, variable: &str, default: f64| -> Result<Duration, String> {
        match lookup(flag, variable) {
            None => Ok(Duration::from_secs_f64(default)),
            Some((source, value)) => match value.trim().parse::<f64>() {
                Ok(s) if s.is_finite() && s > 0.0 && s < 1e9 => Ok(Duration::from_secs_f64(s)),
                _ => Err(format!(
                    "{source}: '{value}' is not a valid number of seconds"
                )),
            },
        }
    };

    let defaults = ServerConfig::default();
    let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut api_keys: Vec<String> = env("QUELL_API_KEYS")
        .unwrap_or_default()
        .split(',')
        .map(|key| key.trim().to_string())
        .filter(|key| !key.is_empty())
        .collect();
    if let Some((_, path)) = lookup("--api-key-file", "QUELL_API_KEY_FILE") {
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("cannot read {path}: {e}"))?;
        api_keys.extend(
            text.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .map(str::to_string),
        );
        if api_keys.is_empty() {
            return Err(format!("{path} holds no API key"));
        }
    }

    let threads = number("--threads", "QUELL_THREADS", cpus as u64, 1)?.min(1024) as usize;
    Ok(Some(Options {
        listen: lookup("--listen", "QUELL_LISTEN").map_or("0.0.0.0:8080".to_string(), |(_, v)| v),
        check,
        threads,
        shutdown_grace: seconds("--shutdown-grace", "QUELL_SHUTDOWN_GRACE", 10.0)?,
        config: ServerConfig {
            model: match lookup("--model", "QUELL_MODEL") {
                None => defaults.model,
                Some((source, name)) => name.trim().parse().map_err(|_| {
                    format!("{source}: '{name}' is not a model: use neural or statistical")
                })?,
            },
            max_connections: number(
                "--max-connections",
                "QUELL_MAX_CONNECTIONS",
                defaults.max_connections as u64,
                1,
            )?
            .min(1 << 24) as usize,
            header_timeout: seconds(
                "--header-timeout",
                "QUELL_HEADER_TIMEOUT",
                defaults.header_timeout.as_secs_f64(),
            )?,
            max_streams: number(
                "--max-streams",
                "QUELL_MAX_STREAMS",
                (threads * streams_per_thread()) as u64,
                1,
            )?
            .min(1 << 24) as usize,
            max_batch: number(
                "--max-batch",
                "QUELL_MAX_BATCH",
                defaults.max_batch as u64,
                1,
            )?
            .min(1 << 24) as usize,
            max_channels: number(
                "--max-channels",
                "QUELL_MAX_CHANNELS",
                defaults.max_channels as u64,
                1,
            )?
            .min(64) as usize,
            max_message_bytes: number(
                "--max-message-bytes",
                "QUELL_MAX_MESSAGE_BYTES",
                defaults.max_message_bytes as u64,
                1024,
            )?
            .min(1 << 30) as usize,
            max_body_bytes: number(
                "--max-body-bytes",
                "QUELL_MAX_BODY_BYTES",
                defaults.max_body_bytes,
                1024,
            )?,
            batch_buffer_bytes: number(
                "--batch-buffer-bytes",
                "QUELL_BATCH_BUFFER_BYTES",
                defaults.batch_buffer_bytes as u64,
                1024,
            )?
            .min(1 << 40) as usize,
            idle_timeout: seconds(
                "--idle-timeout",
                "QUELL_IDLE_TIMEOUT",
                defaults.idle_timeout.as_secs_f64(),
            )?,
            batch_timeout: seconds(
                "--batch-timeout",
                "QUELL_BATCH_TIMEOUT",
                defaults.batch_timeout.as_secs_f64(),
            )?,
            api_keys,
        },
    }))
}

/// Takes SIGTERM and SIGINT over at once, and resolves when one arrives.
fn stop_signal() -> impl Future<Output = ()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate()).expect("install SIGTERM handler");
        let mut int = signal(SignalKind::interrupt()).expect("install SIGINT handler");
        async move {
            tokio::select! {
                _ = term.recv() => {}
                _ = int.recv() => {}
            }
        }
    }
    #[cfg(windows)]
    {
        let mut int = tokio::signal::windows::ctrl_c().expect("install the Ctrl-C handler");
        async move {
            int.recv().await;
        }
    }
}

/// The address on which a server that listens on `listen` is reached from
/// the same machine.
fn local_address(listen: &str) -> String {
    if let Some(port) = listen.strip_prefix("0.0.0.0:") {
        format!("127.0.0.1:{port}")
    } else if let Some(port) = listen.strip_prefix("[::]:") {
        format!("[::1]:{port}")
    } else {
        listen.to_string()
    }
}

/// Ask a running server for its health.
async fn check(listen: &str) -> Result<(), String> {
    let address = local_address(listen);
    let request = quell_server::client::get(&address, "/healthz");
    match tokio::time::timeout(Duration::from_secs(3), request).await {
        Ok(Ok(reply)) if reply.status == 200 => Ok(()),
        Ok(Ok(reply)) => Err(format!("{address} answered with status {}", reply.status)),
        Ok(Err(error)) => Err(format!("{address} is not reachable: {error}")),
        Err(_) => Err(format!("{address} did not answer in time")),
    }
}

async fn run(options: Options) -> Result<(), String> {
    if options.check {
        return check(&options.listen).await;
    }
    // Before anybody can know that the server runs: a signal that came
    // earlier than this would end it on the spot.
    let mut stop = Box::pin(stop_signal());
    let listener = tokio::select! {
        // This may take a while if a name has to be looked up.
        bound = TcpListener::bind(&options.listen) => {
            bound.map_err(|e| format!("cannot listen on {}: {e}", options.listen))?
        }
        _ = &mut stop => return Ok(()),
    };
    let address: Option<SocketAddr> = listener.local_addr().ok();
    errln!(
        "quelld {} listening on {} ({} threads, {}, {})",
        quell::VERSION,
        address.map_or(options.listen.clone(), |a| a.to_string()),
        options.threads,
        quell::simd_backend(),
        if options.config.api_keys.is_empty() {
            "no API key required".to_string()
        } else {
            format!("{} API key(s)", options.config.api_keys.len())
        },
    );
    let grace = options.shutdown_grace;
    let shutdown = async move {
        stop.await;
        errln!("quelld: shutting down");
        // Do not wait for ever on a connection that will not close.
        tokio::spawn(async move {
            tokio::time::sleep(grace).await;
            errln!("quelld: grace period over, exiting");
            std::process::exit(0);
        });
    };
    quell_server::serve(listener, options.config, shutdown)
        .await
        .map_err(|e| format!("server error: {e}"))
}

fn main() -> ExitCode {
    let args = console::arguments(2);
    let options = match options(&args, &|name| std::env::var(name).ok()) {
        Ok(Some(options)) => options,
        Ok(None) => return ExitCode::SUCCESS,
        Err(message) => {
            errln!("quelld: {message}");
            return ExitCode::from(2);
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(options.threads)
        .thread_name("quelld-worker")
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            errln!("quelld: cannot start the runtime: {error}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(run(options));
    // Without waiting for a look-up of a name that is still under way.
    runtime.shutdown_background();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            errln!("quelld: {message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str], env: &[(&str, &str)]) -> Result<Option<Options>, String> {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let env: Vec<(String, String)> = env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        options(&args, &move |name| {
            env.iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        })
    }

    #[test]
    fn sizes_take_suffixes() {
        assert_eq!(parse_size("4096"), Some(4096));
        assert_eq!(parse_size("64k"), Some(64 << 10));
        assert_eq!(parse_size("32M"), Some(32 << 20));
        assert_eq!(parse_size(" 2g "), Some(2 << 30));
        assert_eq!(parse_size("x"), None);
        assert_eq!(parse_size(""), None);
        assert_eq!(parse_size("-1"), None);
    }

    #[test]
    fn flags_override_the_environment_which_overrides_defaults() {
        let o = parse(&[], &[]).unwrap().unwrap();
        assert_eq!(o.listen, "0.0.0.0:8080");
        assert_eq!(o.config.max_streams, streams_per_thread() * o.threads);
        assert!(o.config.api_keys.is_empty());

        let o = parse(
            &[
                "--max-streams",
                "50",
                "-l",
                "127.0.0.1:9000",
                "--idle-timeout=2.5",
                "--max-body-bytes",
                "2m",
            ],
            &[
                ("QUELL_MAX_STREAMS", "7"),
                ("QUELL_MAX_BATCH", "3"),
                ("QUELL_API_KEYS", "one, two,,"),
            ],
        )
        .unwrap()
        .unwrap();
        assert_eq!(o.listen, "127.0.0.1:9000");
        assert_eq!(o.config.max_streams, 50);
        assert_eq!(o.config.max_batch, 3);
        assert!(!o.check);
        assert_eq!(o.config.max_body_bytes, 2 << 20);
        assert_eq!(o.config.idle_timeout, Duration::from_millis(2500));
        assert_eq!(o.config.api_keys, ["one", "two"]);

        let o = parse(
            &["--check", "-l", "0.0.0.0:9000", "--header-timeout", "4"],
            &[("QUELL_MAX_CONNECTIONS", "64")],
        )
        .unwrap()
        .unwrap();
        assert!(o.check);
        assert_eq!(o.config.header_timeout, Duration::from_secs(4));
        assert_eq!(o.config.max_connections, 64);
        assert_eq!(local_address(&o.listen), "127.0.0.1:9000");
        assert_eq!(local_address("[::]:80"), "[::1]:80");
        assert_eq!(local_address("10.0.0.7:80"), "10.0.0.7:80");
    }

    #[test]
    fn bad_settings_are_reported() {
        assert!(parse(&["--bogus"], &[])
            .unwrap_err()
            .contains("unknown option"));
        assert!(parse(&["--threads"], &[])
            .unwrap_err()
            .contains("needs a value"));
        assert!(parse(&["--threads", "0"], &[])
            .unwrap_err()
            .contains("not a valid"));
        assert!(parse(&["--idle-timeout", "-1"], &[])
            .unwrap_err()
            .contains("seconds"));
        assert!(parse(&[], &[("QUELL_MAX_STREAMS", "lots")])
            .unwrap_err()
            .contains("QUELL_MAX_STREAMS"));
        assert!(parse(&["--api-key-file", "/nonexistent/keys"], &[])
            .unwrap_err()
            .contains("cannot read"));
    }
}
