//! Counters, exported in the Prometheus text format.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

/// Which endpoint a measurement belongs to.
#[derive(Clone, Copy, Debug)]
pub enum Endpoint {
    /// `GET /v1/stream`
    Stream,
    /// `POST /v1/denoise`
    Batch,
}

#[derive(Debug, Default)]
struct EndpointCounters {
    started: AtomicU64,
    active: AtomicU64,
    /// Audio processed, in microseconds of audio.
    audio_nanos: AtomicU64,
    /// Time spent in the suppressor, in nanoseconds.
    busy_nanos: AtomicU64,
    bytes_in: AtomicU64,
    bytes_out: AtomicU64,
}

/// Why a request was turned down.
#[derive(Clone, Copy, Debug)]
pub enum Rejection {
    /// Missing or wrong API key.
    Unauthorized,
    /// Bad parameters or body.
    BadRequest,
    /// A concurrency limit was reached.
    AtCapacity,
}

/// All counters of one server.
#[derive(Debug, Default)]
pub struct Metrics {
    stream: EndpointCounters,
    batch: EndpointCounters,
    unauthorized: AtomicU64,
    bad_request: AtomicU64,
    at_capacity: AtomicU64,
    /// Streams and uploads that ended in an error or a timeout.
    failed: AtomicU64,
    accept_errors: AtomicU64,
}

/// Marks a stream or request as active until dropped.
#[derive(Debug)]
pub struct ActiveGuard<'a>(&'a AtomicU64);

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
    }
}

impl Metrics {
    fn of(&self, endpoint: Endpoint) -> &EndpointCounters {
        match endpoint {
            Endpoint::Stream => &self.stream,
            Endpoint::Batch => &self.batch,
        }
    }

    /// Count a stream or request that starts now.
    pub fn begin(&self, endpoint: Endpoint) -> ActiveGuard<'_> {
        let counters = self.of(endpoint);
        counters.started.fetch_add(1, Relaxed);
        counters.active.fetch_add(1, Relaxed);
        ActiveGuard(&counters.active)
    }

    /// Record processed audio: `frames` sample frames at `sample_rate`,
    /// which took `busy` to process.
    pub fn audio(&self, endpoint: Endpoint, frames: u64, sample_rate: u32, busy: Duration) {
        let counters = self.of(endpoint);
        // Rounded to the nearest nanosecond: the error of a call cannot be
        // seen even after billions of them.
        let rate = sample_rate.max(1) as u128;
        let nanos = (frames as u128 * 1_000_000_000 + rate / 2) / rate;
        counters.audio_nanos.fetch_add(nanos as u64, Relaxed);
        counters
            .busy_nanos
            .fetch_add(busy.as_nanos() as u64, Relaxed);
    }

    /// Record bytes received and sent.
    pub fn bytes(&self, endpoint: Endpoint, received: u64, sent: u64) {
        let counters = self.of(endpoint);
        counters.bytes_in.fetch_add(received, Relaxed);
        counters.bytes_out.fetch_add(sent, Relaxed);
    }

    /// Count a request that was turned down.
    pub fn rejected(&self, why: Rejection) {
        match why {
            Rejection::Unauthorized => &self.unauthorized,
            Rejection::BadRequest => &self.bad_request,
            Rejection::AtCapacity => &self.at_capacity,
        }
        .fetch_add(1, Relaxed);
    }

    /// Count a stream or upload that ended abnormally.
    pub fn failed(&self) {
        self.failed.fetch_add(1, Relaxed);
    }

    /// Record that a connection could not be accepted, as happens when the
    /// process runs out of file descriptors.
    pub fn accept_failed(&self) {
        self.accept_errors.fetch_add(1, Relaxed);
    }

    /// Streams being served right now.
    pub fn active_streams(&self) -> u64 {
        self.stream.active.load(Relaxed)
    }

    /// Render everything in the Prometheus text exposition format.
    pub fn render(&self) -> String {
        let mut out = String::with_capacity(2048);
        let _ = writeln!(
            out,
            "# HELP quell_build_info Version and SIMD code path of this server."
        );
        let _ = writeln!(out, "# TYPE quell_build_info gauge");
        let _ = writeln!(
            out,
            "quell_build_info{{version=\"{}\",simd=\"{}\"}} 1",
            quell::VERSION,
            quell::simd_backend()
        );

        let both = [("stream", &self.stream), ("batch", &self.batch)];
        let mut family =
            |name: &str, kind: &str, help: &str, value: &dyn Fn(&EndpointCounters) -> String| {
                let _ = writeln!(out, "# HELP {name} {help}");
                let _ = writeln!(out, "# TYPE {name} {kind}");
                for (label, counters) in both {
                    let _ = writeln!(out, "{name}{{endpoint=\"{label}\"}} {}", value(counters));
                }
            };
        family(
            "quell_requests_total",
            "counter",
            "Streams and batch requests accepted.",
            &|c| c.started.load(Relaxed).to_string(),
        );
        family(
            "quell_requests_active",
            "gauge",
            "Streams and batch requests in progress.",
            &|c| c.active.load(Relaxed).to_string(),
        );
        family(
            "quell_audio_seconds_total",
            "counter",
            "Seconds of audio processed.",
            &|c| format!("{:.6}", c.audio_nanos.load(Relaxed) as f64 / 1e9),
        );
        family(
            "quell_processing_seconds_total",
            "counter",
            "Seconds of CPU time spent suppressing noise.",
            &|c| format!("{:.9}", c.busy_nanos.load(Relaxed) as f64 / 1e9),
        );
        family(
            "quell_received_bytes_total",
            "counter",
            "Audio bytes received.",
            &|c| c.bytes_in.load(Relaxed).to_string(),
        );
        family(
            "quell_sent_bytes_total",
            "counter",
            "Audio bytes sent.",
            &|c| c.bytes_out.load(Relaxed).to_string(),
        );

        let _ = writeln!(
            out,
            "# HELP quell_rejected_total Requests turned down, by reason."
        );
        let _ = writeln!(out, "# TYPE quell_rejected_total counter");
        for (reason, counter) in [
            ("unauthorized", &self.unauthorized),
            ("bad_request", &self.bad_request),
            ("at_capacity", &self.at_capacity),
        ] {
            let _ = writeln!(
                out,
                "quell_rejected_total{{reason=\"{reason}\"}} {}",
                counter.load(Relaxed)
            );
        }
        let _ = writeln!(
            out,
            "# HELP quell_failed_total Streams and uploads that ended in an error or a timeout."
        );
        let _ = writeln!(out, "# TYPE quell_failed_total counter");
        let _ = writeln!(out, "quell_failed_total {}", self.failed.load(Relaxed));
        let _ = writeln!(
            out,
            "# HELP quell_accept_errors_total Connections that could not be accepted, for example for want of file descriptors."
        );
        let _ = writeln!(out, "# TYPE quell_accept_errors_total counter");
        let _ = writeln!(
            out,
            "quell_accept_errors_total {}",
            self.accept_errors.load(Relaxed)
        );

        if let Some(process) = ProcessStats::read() {
            let _ = writeln!(
                out,
                "# HELP process_cpu_seconds_total Total user and system CPU time of this process."
            );
            let _ = writeln!(out, "# TYPE process_cpu_seconds_total counter");
            let _ = writeln!(out, "process_cpu_seconds_total {:.2}", process.cpu_seconds);
            let _ = writeln!(
                out,
                "# HELP process_resident_memory_bytes Resident memory of this process."
            );
            let _ = writeln!(out, "# TYPE process_resident_memory_bytes gauge");
            let _ = writeln!(
                out,
                "process_resident_memory_bytes {}",
                process.resident_bytes
            );
            let _ = writeln!(out, "# HELP process_threads Threads of this process.");
            let _ = writeln!(out, "# TYPE process_threads gauge");
            let _ = writeln!(out, "process_threads {}", process.threads);
        }
        out
    }
}

/// Resource use of this process, read from `/proc` (Linux only).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProcessStats {
    /// User plus system CPU time.
    pub cpu_seconds: f64,
    /// Resident set size.
    pub resident_bytes: u64,
    /// Number of threads.
    pub threads: u64,
}

impl ProcessStats {
    /// Read the current values; `None` where `/proc` is not available.
    pub fn read() -> Option<Self> {
        let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
        Self::parse(&stat, &std::fs::read_to_string("/proc/self/status").ok()?)
    }

    fn parse(stat: &str, status: &str) -> Option<Self> {
        // The second field is the command in parentheses and may itself
        // contain spaces or parentheses; the rest follows the last ')'.
        let rest = &stat[stat.rfind(')')? + 1..];
        let fields: Vec<&str> = rest.split_ascii_whitespace().collect();
        // `rest` starts at field 3 (state); utime and stime are 14 and 15,
        // in clock ticks, which are 1/100 s on every Linux port.
        let ticks = fields.get(11)?.parse::<u64>().ok()? + fields.get(12)?.parse::<u64>().ok()?;
        let threads = fields.get(17)?.parse::<u64>().ok()?;
        let resident_kb = status
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))?
            .split_ascii_whitespace()
            .next()?
            .parse::<u64>()
            .ok()?;
        Some(Self {
            cpu_seconds: ticks as f64 / 100.0,
            resident_bytes: resident_kb * 1024,
            threads,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_show_up_in_the_export() {
        let m = Metrics::default();
        {
            let _guard = m.begin(Endpoint::Stream);
            assert_eq!(m.active_streams(), 1);
            m.audio(
                Endpoint::Stream,
                32_000,
                16_000,
                Duration::from_micros(1500),
            );
            m.bytes(Endpoint::Stream, 64_000, 63_680);
            m.rejected(Rejection::AtCapacity);
            m.failed();
            let text = m.render();
            assert!(text.contains("quell_requests_active{endpoint=\"stream\"} 1"));
        }
        let text = m.render();
        assert!(text.contains("quell_requests_total{endpoint=\"stream\"} 1"));
        assert!(text.contains("quell_requests_total{endpoint=\"batch\"} 0"));
        assert!(text.contains("quell_requests_active{endpoint=\"stream\"} 0"));
        assert!(text.contains("quell_audio_seconds_total{endpoint=\"stream\"} 2.000000"));
        assert!(text.contains("quell_processing_seconds_total{endpoint=\"stream\"} 0.001500000"));
        assert!(text.contains("quell_received_bytes_total{endpoint=\"stream\"} 64000"));
        assert!(text.contains("quell_sent_bytes_total{endpoint=\"stream\"} 63680"));
        assert!(text.contains("quell_rejected_total{reason=\"at_capacity\"} 1"));
        assert!(text.contains("quell_failed_total 1"));
        assert!(text.contains("quell_build_info{version=\""));
        // Every sample line belongs to a declared family.
        for line in text.lines().filter(|l| !l.starts_with('#')) {
            let name = line.split(['{', ' ']).next().unwrap();
            assert!(
                text.contains(&format!("# TYPE {name} ")),
                "{name} has no TYPE line"
            );
        }
    }

    #[test]
    fn process_stats_are_parsed_from_proc() {
        let stat = "4242 (odd name) 7) S 1 4242 4242 0 -1 4194560 1234 0 0 0 250 50 0 0 20 0 9 0 \
                    1000 123456789 2500 18446744073709551615";
        let status = "Name:\todd\nVmPeak:\t  20000 kB\nVmRSS:\t   10240 kB\nThreads:\t9\n";
        let stats = ProcessStats::parse(stat, status).unwrap();
        assert_eq!(stats.cpu_seconds, 3.0);
        assert_eq!(stats.resident_bytes, 10240 * 1024);
        assert_eq!(stats.threads, 9);
        assert_eq!(ProcessStats::parse("garbage", status), None);
        #[cfg(target_os = "linux")]
        assert!(ProcessStats::read().unwrap().resident_bytes > 0);
    }
}
