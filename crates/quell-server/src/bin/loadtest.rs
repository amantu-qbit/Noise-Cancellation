//! `quell-loadtest`: open many streams against a running `quelld` and report
//! how quickly the audio comes back and what the server spends on it.

#[macro_use]
#[path = "../console.rs"]
mod console;

use std::collections::VecDeque;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use quell::synth::{mix_at_snr, pink_noise, speech_like, Rng};
use quell_server::{client, SampleFormat};
use tokio_tungstenite::connect_async_with_config;
use tokio_tungstenite::tungstenite::{Bytes, Message};

const HELP: &str = "\
quell-loadtest - load generator for quelld

USAGE:
    quell-loadtest [OPTIONS] [HOST:PORT]

Opens concurrent streams to a running quelld (127.0.0.1:8080 unless given),
sends each one noisy speech at the pace of a live call, and reports the time
from sending a message to receiving its cleaned audio, together with the CPU
time and memory of the server as shown by its /metrics page.

OPTIONS:
    -c, --connections <N>   Concurrent streams [default 100]
    -d, --duration <SEC>    Seconds of audio sent on each stream [default 10]
    -m, --model <NAME>      neural or statistical [default: whatever the server
                            uses unless asked]
    -r, --rate <HZ>         Sample rate [default 16000]
        --channels <N>      Channels [default 1]
    -e, --echo              One more channel, that of a loudspeaker whose echo
                            the server is to remove
        --format <FORMAT>   s16le, f32le, mulaw or alaw [default s16le]
        --chunk-ms <MS>     Audio per message in milliseconds; whole multiples
                            of 10 are answered at once [default 20]
        --ramp <SEC>        Open the streams over this long
                            [default: 1 second per 1000 streams]
        --flood             Send as fast as the server takes it, to measure
                            throughput instead of latency
        --api-key <KEY>     API key, if the server asks for one
        --json              Print the result as one line of JSON
    -h, --help              Print this help
";

#[derive(Clone, Debug)]
struct Options {
    addr: String,
    connections: usize,
    seconds: f64,
    model: Option<quell::Model>,
    sample_rate: u32,
    channels: usize,
    echo: bool,
    format: SampleFormat,
    chunk_ms: u64,
    ramp: Option<f64>,
    flood: bool,
    api_key: Option<String>,
    json: bool,
}

impl Options {
    /// Channels that are sent.
    fn sent_channels(&self) -> usize {
        self.channels + self.echo as usize
    }
}

impl Default for Options {
    fn default() -> Self {
        Self {
            addr: "127.0.0.1:8080".into(),
            connections: 100,
            seconds: 10.0,
            model: None,
            sample_rate: 16_000,
            channels: 1,
            echo: false,
            format: SampleFormat::S16le,
            chunk_ms: 20,
            ramp: None,
            flood: false,
            api_key: None,
            json: false,
        }
    }
}

/// `Ok(None)` means help was printed.
fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Option<Options>, String> {
    fn number<T: std::str::FromStr>(name: &str, value: Option<String>) -> Result<T, String> {
        let value = value.ok_or_else(|| format!("{name} needs a value"))?;
        value
            .parse()
            .map_err(|_| format!("'{value}' is not a valid value for {name}"))
    }
    let mut options = Options::default();
    let mut addr = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-c" | "--connections" => options.connections = number(&arg, args.next())?,
            "-d" | "--duration" => options.seconds = number(&arg, args.next())?,
            "-m" | "--model" => options.model = Some(number(&arg, args.next())?),
            "-r" | "--rate" => options.sample_rate = number(&arg, args.next())?,
            "--channels" => options.channels = number(&arg, args.next())?,
            "-e" | "--echo" => options.echo = true,
            "--format" => options.format = number(&arg, args.next())?,
            "--chunk-ms" => options.chunk_ms = number(&arg, args.next())?,
            "--ramp" => options.ramp = Some(number(&arg, args.next())?),
            "--flood" => options.flood = true,
            "--api-key" => options.api_key = Some(number(&arg, args.next())?),
            "--json" => options.json = true,
            "-h" | "--help" => {
                out!("{HELP}");
                return Ok(None);
            }
            other if other.starts_with('-') => return Err(format!("unknown option '{other}'")),
            _ if addr.is_none() => addr = Some(arg),
            _ => return Err("more than one address given".into()),
        }
    }
    if let Some(addr) = addr {
        let addr = addr.strip_prefix("ws://").unwrap_or(&addr);
        let addr = addr.strip_prefix("http://").unwrap_or(addr);
        options.addr = addr.trim_end_matches('/').to_string();
    }
    if options.connections == 0 {
        return Err("--connections must be at least 1".into());
    }
    if !(options.seconds > 0.0 && options.seconds <= 86_400.0) {
        return Err("--duration must be between 0 and 86400 seconds".into());
    }
    if !(1..=1000).contains(&options.chunk_ms) {
        return Err("--chunk-ms must be between 1 and 1000".into());
    }
    if options.channels == 0 || options.sample_rate == 0 {
        return Err("--channels and --rate must not be zero".into());
    }
    if options.ramp.is_some_and(|r| !(0.0..=3600.0).contains(&r)) {
        return Err("--ramp must be between 0 and 3600 seconds".into());
    }
    Ok(Some(options))
}

/// Bits of resolution within each power of two: 32 buckets, about 3 %.
const SUB_BITS: u32 = 5;

/// Histogram of durations in microseconds that every stream records into.
struct Histogram {
    buckets: Vec<AtomicU64>,
    count: AtomicU64,
    max: AtomicU64,
}

impl Histogram {
    fn new() -> Self {
        Self {
            buckets: (0..((65 - SUB_BITS as usize) << SUB_BITS))
                .map(|_| AtomicU64::new(0))
                .collect(),
            count: AtomicU64::new(0),
            max: AtomicU64::new(0),
        }
    }

    fn index(micros: u64) -> usize {
        let sub = 1u64 << SUB_BITS;
        if micros < sub {
            micros as usize
        } else {
            let shift = 63 - micros.leading_zeros() - SUB_BITS;
            ((u64::from(shift + 1) << SUB_BITS) | ((micros >> shift) & (sub - 1))) as usize
        }
    }

    /// Largest value that falls into a bucket.
    fn upper(index: usize) -> u64 {
        let sub = 1usize << SUB_BITS;
        if index < sub {
            index as u64
        } else {
            let shift = (index >> SUB_BITS) as u32 - 1;
            let mantissa = (sub | (index & (sub - 1))) as u64;
            (((mantissa + 1) as u128) << shift)
                .saturating_sub(1)
                .min(u64::MAX as u128) as u64
        }
    }

    fn record(&self, duration: Duration) {
        let micros = duration.as_micros().min(u64::MAX as u128) as u64;
        self.buckets[Self::index(micros)].fetch_add(1, Relaxed);
        self.count.fetch_add(1, Relaxed);
        self.max.fetch_max(micros, Relaxed);
    }

    fn count(&self) -> u64 {
        self.count.load(Relaxed)
    }

    /// The value below which the share `q` of the records lies, in
    /// milliseconds.
    fn quantile_ms(&self, q: f64) -> f64 {
        let total = self.count();
        if total == 0 {
            return 0.0;
        }
        let max = self.max.load(Relaxed);
        let rank = ((q * total as f64).ceil() as u64).clamp(1, total);
        let mut seen = 0;
        for (index, bucket) in self.buckets.iter().enumerate() {
            seen += bucket.load(Relaxed);
            if seen >= rank {
                return Self::upper(index).min(max) as f64 / 1e3;
            }
        }
        max as f64 / 1e3
    }

    fn max_ms(&self) -> f64 {
        self.max.load(Relaxed) as f64 / 1e3
    }
}

/// What all streams share.
struct Shared {
    options: Options,
    url: String,
    /// A clip of noisy speech, a whole number of messages long.
    clip: Bytes,
    message_bytes: usize,
    /// Bytes of a message that comes back.
    reply_bytes: usize,
    /// Messages sent on each stream.
    messages: usize,
    round_trip: Histogram,
    lag: Histogram,
    connected: AtomicU64,
    completed: AtomicU64,
    failed: AtomicU64,
    audio_bytes: AtomicU64,
    first_error: Mutex<Option<String>>,
}

async fn stream(shared: &Shared, index: usize) -> Result<(), String> {
    let (socket, _) = connect_async_with_config(shared.url.as_str(), None, true)
        .await
        .map_err(|e| format!("cannot connect: {e}"))?;
    let (mut tx, mut rx) = socket.split();
    match rx.next().await {
        Some(Ok(Message::Text(text))) if text.contains("\"ready\"") => {}
        Some(Ok(other)) => return Err(format!("expected the ready message, got {other:?}")),
        Some(Err(e)) => return Err(format!("connection failed: {e}")),
        None => return Err("the server closed the connection at once".into()),
    }
    shared.connected.fetch_add(1, Relaxed);

    // Messages on their way: the stream position each one ends at, and when
    // it was sent.
    let pending: Mutex<VecDeque<(u64, Instant)>> = Mutex::new(VecDeque::new());
    let clip_messages = shared.clip.len() / shared.message_bytes;
    // Every stream starts somewhere else in the clip.
    let offset = index.wrapping_mul(7919) % clip_messages;
    let period = Duration::from_millis(shared.options.chunk_ms);

    let send = async {
        let start = Instant::now();
        let mut position = 0u64;
        for i in 0..shared.messages {
            if !shared.options.flood {
                let due = start + period * i as u32;
                tokio::time::sleep_until(due.into()).await;
                shared
                    .lag
                    .record(Instant::now().saturating_duration_since(due));
            }
            let at = (offset + i) % clip_messages * shared.message_bytes;
            let piece = shared.clip.slice(at..at + shared.message_bytes);
            position += shared.reply_bytes as u64;
            pending
                .lock()
                .unwrap()
                .push_back((position, Instant::now()));
            tx.send(Message::Binary(piece))
                .await
                .map_err(|e| format!("cannot send: {e}"))?;
        }
        tx.send(Message::text(r#"{"type":"finish"}"#))
            .await
            .map_err(|e| format!("cannot send: {e}"))
    };
    let receive = async {
        let mut position = 0u64;
        let mut finished = false;
        while let Some(message) = rx.next().await {
            match message.map_err(|e| format!("connection failed: {e}"))? {
                Message::Binary(data) => {
                    let now = Instant::now();
                    position += data.len() as u64;
                    let mut pending = pending.lock().unwrap();
                    while pending.front().is_some_and(|&(end, _)| end <= position) {
                        let (_, sent) = pending.pop_front().unwrap();
                        shared.round_trip.record(now.duration_since(sent));
                    }
                }
                Message::Text(text) if text.contains("\"finished\"") => finished = true,
                Message::Text(text) if text.contains("\"error\"") => {
                    return Err(format!("the server reported: {text}"));
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        if finished {
            Ok(position)
        } else {
            Err("the server closed the stream before finishing it".into())
        }
    };
    let ((), received) = tokio::try_join!(send, receive)?;
    shared.audio_bytes.fetch_add(received, Relaxed);
    Ok(())
}

/// One reading of the server's metrics page.
#[derive(Clone, Copy, Debug)]
struct Reading {
    at: Instant,
    cpu_seconds: f64,
    resident_bytes: f64,
    active_streams: f64,
    /// Streams started since the server came up.
    total_streams: f64,
    audio_seconds: f64,
    busy_seconds: f64,
}

async fn read_metrics(options: &Options) -> Option<Reading> {
    let key = options.api_key.as_deref();
    let headers: Vec<(&str, &str)> = key.iter().map(|k| ("x-api-key", *k)).collect();
    let reply = client::request(&options.addr, "GET", "/metrics", &headers, &[])
        .await
        .ok()?;
    if reply.status != 200 {
        return None;
    }
    let text = reply.text();
    let value = |series: &str| client::metric(&text, series);
    Some(Reading {
        at: Instant::now(),
        cpu_seconds: value("process_cpu_seconds_total")?,
        resident_bytes: value("process_resident_memory_bytes")?,
        active_streams: value("quell_requests_active{endpoint=\"stream\"}")?,
        // Uploads count as well: a server that has worked holds memory
        // that is not the streams' doing.
        total_streams: value("quell_requests_total{endpoint=\"stream\"}")?
            + value("quell_requests_total{endpoint=\"batch\"}").unwrap_or(0.0),
        audio_seconds: value("quell_audio_seconds_total{endpoint=\"stream\"}")?,
        busy_seconds: value("quell_processing_seconds_total{endpoint=\"stream\"}")?,
    })
}

/// What the server spent, worked out from readings of its metrics.
#[derive(Debug, Default)]
struct ServerCost {
    /// Cores in use while every stream was open.
    cores: Option<f64>,
    idle_bytes: f64,
    /// Whether the server had served no stream before, so that the growth
    /// of its memory is the cost of these streams.
    fresh: bool,
    /// Resident memory with every stream open.
    loaded_bytes: Option<f64>,
    audio_seconds: f64,
    busy_seconds: f64,
}

fn server_cost(before: Reading, during: &[Reading], after: Reading, streams: usize) -> ServerCost {
    let full: Vec<&Reading> = during
        .iter()
        .filter(|r| r.active_streams >= streams as f64)
        .collect();
    let cores = match (full.first(), full.last()) {
        (Some(a), Some(b)) if b.at.duration_since(a.at) >= Duration::from_millis(500) => {
            Some((b.cpu_seconds - a.cpu_seconds) / b.at.duration_since(a.at).as_secs_f64())
        }
        _ => None,
    };
    ServerCost {
        cores,
        idle_bytes: before.resident_bytes,
        fresh: before.total_streams == 0.0,
        loaded_bytes: full.iter().map(|r| r.resident_bytes).reduce(f64::max),
        audio_seconds: after.audio_seconds - before.audio_seconds,
        busy_seconds: after.busy_seconds - before.busy_seconds,
    }
}

fn clip(options: &Options, message_frames: usize) -> Bytes {
    // Ten seconds of speech in noise, rounded up to whole messages.
    let frames = (options.sample_rate as usize * 10).div_ceil(message_frames) * message_frames;
    let mut rng = Rng::new(2024);
    let speech = speech_like(&mut rng, options.sample_rate, frames);
    let noise = pink_noise(&mut rng, frames, 0.1);
    let mut mono = mix_at_snr(&speech, &noise, 10.0);
    // The loudspeaker is heard 50 ms later, half as loud.
    let mut played = Vec::new();
    if options.echo {
        played = speech_like(&mut rng, options.sample_rate, frames);
        let later = &mut mono[options.sample_rate as usize / 20..];
        for (heard, played) in later.iter_mut().zip(&played) {
            *heard += 0.5 * played;
        }
    }
    let peak = mono
        .iter()
        .chain(&played)
        .fold(1e-6f32, |m, s| m.max(s.abs()));
    let mut interleaved = Vec::with_capacity(frames * options.sent_channels());
    for (i, &s) in mono.iter().enumerate() {
        interleaved.extend(std::iter::repeat_n(0.5 * s / peak, options.channels));
        interleaved.extend(played.get(i).map(|&s| 0.5 * s / peak));
    }
    let mut bytes = Vec::new();
    options.format.encode(&interleaved, &mut bytes);
    Bytes::from(bytes)
}

fn mib(bytes: f64) -> f64 {
    bytes / (1 << 20) as f64
}

async fn run(options: Options) -> Result<bool, String> {
    let message_frames = (options.sample_rate as u64 * options.chunk_ms / 1000) as usize;
    if message_frames == 0 {
        return Err("--chunk-ms is shorter than one sample".into());
    }
    let message_bytes = message_frames * options.sent_channels() * options.format.bytes();
    let messages = ((options.seconds * 1000.0 / options.chunk_ms as f64).round() as usize).max(1);
    let mut url = format!(
        "ws://{}/v1/stream?sample_rate={}&channels={}&format={}",
        options.addr,
        options.sample_rate,
        options.sent_channels(),
        options.format.name()
    );
    if options.echo {
        url.push_str("&echo=true");
    }
    if let Some(model) = options.model {
        url.push_str(&format!("&model={model}"));
    }
    if let Some(key) = &options.api_key {
        // The key may hold characters that mean something in a URL.
        url.push_str("&api_key=");
        for byte in key.bytes() {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                url.push(byte as char);
            } else {
                url.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    let shared = Arc::new(Shared {
        clip: clip(&options, message_frames),
        url,
        message_bytes,
        reply_bytes: message_frames * options.channels * options.format.bytes(),
        messages,
        round_trip: Histogram::new(),
        lag: Histogram::new(),
        connected: AtomicU64::new(0),
        completed: AtomicU64::new(0),
        failed: AtomicU64::new(0),
        audio_bytes: AtomicU64::new(0),
        first_error: Mutex::new(None),
        options: options.clone(),
    });

    let before = read_metrics(&options).await;
    if before.is_none() && !options.json {
        errln!(
            "note: no metrics from {}/metrics; the server's cost will not be shown",
            options.addr
        );
    }

    // Read the server's metrics four times a second while the streams run.
    let stop = Arc::new(AtomicBool::new(false));
    let sampler = {
        let (options, stop) = (options.clone(), stop.clone());
        tokio::spawn(async move {
            let mut readings = Vec::new();
            while !stop.load(Relaxed) {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if let Some(reading) = read_metrics(&options).await {
                    readings.push(reading);
                }
            }
            readings
        })
    };

    let ramp = options.ramp.unwrap_or(options.connections as f64 / 1000.0);
    let started = Instant::now();
    let mut tasks = Vec::with_capacity(options.connections);
    for index in 0..options.connections {
        let shared = shared.clone();
        let begin =
            started + Duration::from_secs_f64(ramp * index as f64 / options.connections as f64);
        tasks.push(tokio::spawn(async move {
            tokio::time::sleep_until(begin.into()).await;
            match stream(&shared, index).await {
                Ok(()) => {
                    shared.completed.fetch_add(1, Relaxed);
                }
                Err(error) => {
                    shared.failed.fetch_add(1, Relaxed);
                    shared.first_error.lock().unwrap().get_or_insert(error);
                }
            }
        }));
    }
    for task in tasks {
        let _ = task.await;
    }
    let elapsed = started.elapsed();
    stop.store(true, Relaxed);
    let during = sampler.await.unwrap_or_default();
    let after = read_metrics(&options).await;
    let cost = match (before, after) {
        (Some(before), Some(after)) => {
            Some(server_cost(before, &during, after, options.connections))
        }
        _ => None,
    };

    let completed = shared.completed.load(Relaxed);
    let failed = shared.failed.load(Relaxed);
    let block = (options.channels * options.format.bytes()) as f64;
    let audio_seconds =
        shared.audio_bytes.load(Relaxed) as f64 / block / options.sample_rate as f64;
    let trip = &shared.round_trip;
    let lag = &shared.lag;
    let first_error = shared.first_error.lock().unwrap().clone();

    if options.json {
        let number = |value: Option<f64>| match value {
            Some(v) if v.is_finite() => format!("{v:.6}"),
            _ => "null".to_string(),
        };
        let bytes = |value: Option<f64>| match value {
            Some(v) if v.is_finite() => format!("{v:.0}"),
            _ => "null".to_string(),
        };
        let mut out = format!(
            "{{\"connections\":{},\"completed\":{completed},\"failed\":{failed},\"model\":{},\
             \"sample_rate\":{},\"channels\":{},\"echo\":{},\"format\":\"{}\",\"chunk_ms\":{},\
             \"flood\":{},\"elapsed_seconds\":{:.3},\"audio_seconds\":{audio_seconds:.3}",
            options.connections,
            options
                .model
                .map_or("null".to_string(), |m| format!("\"{m}\"")),
            options.sample_rate,
            options.channels,
            options.echo,
            options.format.name(),
            options.chunk_ms,
            options.flood,
            elapsed.as_secs_f64(),
        );
        if !options.flood {
            out.push_str(&format!(
                ",\"round_trip_ms\":{{\"p50\":{:.3},\"p90\":{:.3},\"p99\":{:.3},\
                 \"p999\":{:.3},\"max\":{:.3}}},\"send_lag_ms\":{{\"p99\":{:.3},\"max\":{:.3}}}",
                trip.quantile_ms(0.5),
                trip.quantile_ms(0.9),
                trip.quantile_ms(0.99),
                trip.quantile_ms(0.999),
                trip.max_ms(),
                lag.quantile_ms(0.99),
                lag.max_ms(),
            ));
        }
        if let Some(cost) = &cost {
            out.push_str(&format!(
                ",\"server\":{{\"cores\":{},\"fresh\":{},\"idle_bytes\":{:.0},\
                 \"loaded_bytes\":{},\"audio_seconds\":{:.3},\"processing_seconds\":{:.6}}}",
                number(cost.cores),
                cost.fresh,
                cost.idle_bytes,
                bytes(cost.loaded_bytes),
                cost.audio_seconds,
                cost.busy_seconds,
            ));
        }
        out.push('}');
        outln!("{out}");
    } else {
        outln!(
            "{} stream{} to {}, {} s each: {}{} Hz, {} channel{}{}, {}, {} ms per message, {}",
            options.connections,
            if options.connections == 1 { "" } else { "s" },
            options.addr,
            options.seconds,
            options
                .model
                .map_or(String::new(), |m| format!("{m} model, ")),
            options.sample_rate,
            options.channels,
            if options.channels == 1 { "" } else { "s" },
            if options.echo {
                " and a loudspeaker"
            } else {
                ""
            },
            options.format.name(),
            options.chunk_ms,
            if options.flood {
                "as fast as possible"
            } else {
                "in real time"
            },
        );
        outln!();
        outln!("streams         {completed} completed, {failed} failed");
        if let Some(error) = &first_error {
            outln!("first failure   {error}");
            if error.contains("Too many open files") {
                outln!(
                    "                raise the limit on open files, for example: ulimit -n 65536"
                );
            }
        }
        if options.flood {
            outln!(
                "throughput      {audio_seconds:.0} s of audio in {:.2} s: {:.0}x real time",
                elapsed.as_secs_f64(),
                audio_seconds / elapsed.as_secs_f64().max(1e-9)
            );
        } else if trip.count() > 0 {
            outln!(
                "round trip      p50 {:.2} ms   p90 {:.2} ms   p99 {:.2} ms   p99.9 {:.2} ms   max {:.2} ms",
                trip.quantile_ms(0.5),
                trip.quantile_ms(0.9),
                trip.quantile_ms(0.99),
                trip.quantile_ms(0.999),
                trip.max_ms(),
            );
            outln!("                from sending a message to having its audio back; the engine's");
            outln!("                own delay of 20 ms (statistical model: 10 ms) comes on top");
            outln!(
                "send lag        p99 {:.2} ms   max {:.2} ms   (how late this tool itself was)",
                lag.quantile_ms(0.99),
                lag.max_ms(),
            );
        }
        if let Some(cost) = &cost {
            match cost.cores {
                Some(cores) if options.flood => {
                    outln!("server CPU      {cores:.2} cores with every stream open");
                }
                Some(cores) => outln!(
                    "server CPU      {cores:.2} cores with every stream open: {:.3} % of a core per stream",
                    100.0 * cores / options.connections as f64
                ),
                None => {}
            }
            match cost.loaded_bytes {
                Some(loaded) if cost.fresh => outln!(
                    "server memory   {:.1} MiB with every stream open, {:.1} MiB before: {:.1} KiB per stream",
                    mib(loaded),
                    mib(cost.idle_bytes),
                    (loaded - cost.idle_bytes) / 1024.0 / options.connections as f64
                ),
                Some(loaded) => {
                    outln!(
                        "server memory   {:.1} MiB with every stream open",
                        mib(loaded)
                    );
                    outln!("                (restart the server to see the memory per stream: it keeps what");
                    outln!("                earlier streams needed)");
                }
                None => outln!("server memory   {:.1} MiB before the test", mib(cost.idle_bytes)),
            }
            if cost.busy_seconds > 0.0 {
                outln!(
                    "engine          {:.0} s of audio in {:.2} s of processing: {:.0}x real time on one core",
                    cost.audio_seconds,
                    cost.busy_seconds,
                    cost.audio_seconds / cost.busy_seconds
                );
            }
        }
    }
    Ok(failed == 0)
}

fn main() -> ExitCode {
    let options = match parse_args(console::arguments(2)) {
        Ok(Some(options)) => options,
        Ok(None) => return ExitCode::SUCCESS,
        Err(message) => {
            errln!("quell-loadtest: {message}");
            errln!("Try 'quell-loadtest --help'.");
            return ExitCode::from(2);
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            errln!("quell-loadtest: cannot start: {error}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(options)) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(message) => {
            errln!("quell-loadtest: {message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histogram_buckets_are_contiguous_and_tight() {
        let mut previous = 0;
        for micros in (0..200_000u64).chain([1 << 40, u64::MAX - 1, u64::MAX]) {
            let index = Histogram::index(micros);
            assert!(index >= previous, "{micros}");
            previous = index;
            let upper = Histogram::upper(index);
            assert!(
                upper >= micros,
                "{micros} is above its bucket's edge {upper}"
            );
            assert!(
                upper - micros <= micros / 32,
                "{micros} is far from its bucket's edge {upper}"
            );
        }
        assert!(Histogram::index(u64::MAX) < Histogram::new().buckets.len());
    }

    #[test]
    fn quantiles_come_from_the_recorded_values() {
        let h = Histogram::new();
        assert_eq!(h.quantile_ms(0.5), 0.0);
        for micros in 1..=1000u64 {
            h.record(Duration::from_micros(micros));
        }
        assert_eq!(h.count(), 1000);
        assert_eq!(h.max_ms(), 1.0);
        let p50 = h.quantile_ms(0.5);
        assert!((0.5..=0.52).contains(&p50), "{p50}");
        let p99 = h.quantile_ms(0.99);
        assert!((0.99..=1.0).contains(&p99), "{p99}");
        assert_eq!(h.quantile_ms(1.0), 1.0);
    }

    #[test]
    fn options_are_read_and_checked() {
        let parse = |line: &str| parse_args(line.split_whitespace().map(String::from));
        let o = parse("-c 500 -d 2.5 -r 48000 --channels 2 --format f32le --chunk-ms 10 --flood ws://example:9000/")
            .unwrap()
            .unwrap();
        assert_eq!((o.connections, o.sample_rate, o.channels), (500, 48_000, 2));
        assert_eq!((o.seconds, o.chunk_ms, o.flood), (2.5, 10, true));
        assert_eq!(o.format, SampleFormat::F32le);
        assert_eq!(o.addr, "example:9000");
        assert_eq!(o.model, None);
        let o = parse("--model statistical").unwrap().unwrap();
        assert_eq!(o.model, Some(quell::Model::Statistical));
        assert_eq!((o.echo, o.sent_channels()), (false, 1));
        let o = parse("--echo --channels 2").unwrap().unwrap();
        assert_eq!((o.echo, o.sent_channels()), (true, 3));
        assert_eq!(parse("").unwrap().unwrap().addr, "127.0.0.1:8080");
        for bad in [
            "-c 0",
            "-d 0",
            "--chunk-ms 0",
            "--format mp3",
            "--model magic",
            "--speed 2",
            "-c",
            "a b",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_server_cost_uses_the_readings_with_every_stream_open() {
        let start = Instant::now();
        let reading = |ms: u64, cpu: f64, rss: f64, active: f64| Reading {
            at: start + Duration::from_millis(ms),
            cpu_seconds: cpu,
            resident_bytes: rss,
            active_streams: active,
            total_streams: 0.0,
            audio_seconds: ms as f64,
            busy_seconds: ms as f64 / 100.0,
        };
        let during = [
            reading(250, 1.0, 20e6, 40.0),
            reading(500, 1.2, 30e6, 100.0),
            reading(1500, 1.7, 31e6, 100.0),
            reading(1750, 1.75, 25e6, 10.0),
        ];
        let cost = server_cost(
            reading(0, 0.9, 10e6, 0.0),
            &during,
            reading(2000, 1.8, 12e6, 0.0),
            100,
        );
        assert!((cost.cores.unwrap() - 0.5).abs() < 1e-9);
        assert_eq!(cost.loaded_bytes, Some(31e6));
        assert_eq!(cost.idle_bytes, 10e6);
        assert!(cost.fresh);
        assert_eq!((cost.audio_seconds, cost.busy_seconds), (2000.0, 20.0));
        // Too short a plateau says nothing about the CPU.
        let cost = server_cost(
            reading(0, 0.9, 10e6, 0.0),
            &during[..2],
            reading(2000, 1.8, 12e6, 0.0),
            100,
        );
        assert_eq!(cost.cores, None);
    }
}
