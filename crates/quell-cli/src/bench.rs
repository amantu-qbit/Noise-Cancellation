//! `quell bench`: measure how much CPU and memory a stream costs.

use crate::args::{is_option, Args, Result};
use crate::denoise::EngineOptions;
use quell::synth::{mix_at_snr, pink_noise, speech_like, Rng};
use quell::{Config, Denoiser, Model};
use std::hint::black_box;
use std::time::{Duration, Instant};

pub const HELP: &str = "\
Measure processing cost per stream on this machine.

Usage: quell bench [options]

Options:
  -r, --rate <Hz>           Sample rate [default: 16000]
  -s, --seconds <n>         Audio processed per stream [default: 30]
  -n, --streams <n>         Concurrent streams per thread, processed in
                            lockstep like a media server would [default: 1]
  -t, --threads <n>         Threads, each running its own set of streams
                            [default: 1]
  -m, --model <name>        neural or statistical [default: neural]
  -a, --attenuation <dB>    Most that noise is attenuated [default: 60 with
                            the neural model, 24 with the statistical one]
      --no-high-pass        Keep rumble below 50 Hz and constant offsets
  -e, --echo                Also remove the echo of a loudspeaker that plays
                            somebody talking all the time
      --voice               Also make the voice sound better
      --only-near           Also hold back who is much softer than the voice
      --portable            Do not use SIMD variants picked at run time
  -h, --help                Show this help
";

/// Milliseconds of audio in one frame.
const FRAME_MS: f64 = 10.0;

struct Stats {
    /// Time to process one frame of every stream, in nanoseconds.
    ticks: Vec<u64>,
    wall: Duration,
}

fn percentile(sorted: &[u64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx] as f64
}

/// What a loudspeaker plays, and what the microphone hears meanwhile.
struct Sound {
    played: Vec<f32>,
    heard: Vec<f32>,
}

fn worker(config: &Config, sound: &Sound, frames: usize, streams: usize, portable: bool) -> Stats {
    let mut denoisers: Vec<Denoiser> = (0..streams)
        .map(|_| {
            let mut d = Denoiser::new(config.clone()).expect("configuration was validated");
            if portable {
                d.force_portable();
            }
            d
        })
        .collect();
    let hop = denoisers[0].frame_size();
    let available = sound.heard.len() / hop;
    let mut out = vec![0.0f32; hop];
    let echo = config.echo_cancellation;
    let mut process = |d: &mut Denoiser, i: usize| {
        let frame = i % available * hop..(i % available + 1) * hop;
        if echo {
            d.play(black_box(&sound.played[frame.clone()]));
        }
        d.process_frame(black_box(&sound.heard[frame]), &mut out);
        black_box(&mut out);
    };

    // Warm up caches, branch predictors and the noise estimate.
    for f in 0..100 {
        for (s, d) in denoisers.iter_mut().enumerate() {
            process(d, f + s * 37);
        }
    }

    let mut ticks = Vec::with_capacity(frames);
    let started = Instant::now();
    for f in 0..frames {
        let t0 = Instant::now();
        for (s, d) in denoisers.iter_mut().enumerate() {
            process(d, 100 + f + s * 37);
        }
        ticks.push(t0.elapsed().as_nanos() as u64);
    }
    Stats {
        ticks,
        wall: started.elapsed(),
    }
}

pub fn run(mut args: Args) -> Result<()> {
    let mut options = EngineOptions::default();
    let mut rate = 16_000u32;
    let mut seconds = 30.0f64;
    let mut streams = 1usize;
    let mut threads = 1usize;
    let mut portable = false;
    while let Some(arg) = args.next() {
        if options.accept(&arg, &mut args)? {
            continue;
        }
        match arg.as_str() {
            "-r" | "--rate" => rate = args.parse(&arg)?,
            "-s" | "--seconds" => seconds = args.parse(&arg)?,
            "-n" | "--streams" => streams = args.parse(&arg)?,
            "-t" | "--threads" => threads = args.parse(&arg)?,
            "-e" | "--echo" => options.echo = true,
            "--portable" => portable = true,
            "-h" | "--help" => {
                out!("{HELP}");
                return Ok(());
            }
            s if is_option(s) => return Err(format!("unknown option '{s}'").into()),
            other => return Err(format!("unexpected argument '{other}'").into()),
        }
    }
    if streams == 0 || threads == 0 || !seconds.is_finite() || seconds <= 0.0 {
        return Err("--streams, --threads and --seconds must be positive".into());
    }
    if seconds > 86_400.0 || streams > 1_000_000 || threads > 1_024 {
        return Err("at most 86400 seconds, 1000000 streams and 1024 threads".into());
    }
    let config = options.config(rate);

    // Memory per stream: build one to load the shared tables, then measure
    // what a second one adds.
    let first = Denoiser::new(config.clone())?;
    let before = crate::memory::current_bytes();
    let second = Denoiser::new(config.clone())?;
    let per_stream_bytes = crate::memory::current_bytes().saturating_sub(before);
    let hop = first.frame_size();
    drop((first, second));

    // Twenty seconds of noisy speech, looped as needed.
    let mut rng = Rng::new(2024);
    let len = rate as usize * 20;
    let speech = speech_like(&mut rng, rate, len);
    let noise = pink_noise(&mut rng, len, 0.1);
    let mut sound = Sound {
        heard: mix_at_snr(&speech, &noise, 10.0),
        played: Vec::new(),
    };
    if options.echo {
        // The loudspeaker is heard 50 ms later, half as loud.
        sound.played = speech_like(&mut rng, rate, len);
        let later = &mut sound.heard[rate as usize / 20..];
        for (heard, played) in later.iter_mut().zip(&sound.played) {
            *heard += 0.5 * played;
        }
    }
    let frames = (seconds * 100.0).round().max(1.0) as usize;

    let results: Vec<Stats> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|_| scope.spawn(|| worker(&config, &sound, frames, streams, portable)))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("benchmark thread panicked"))
            .collect()
    });
    // The threads run side by side: together they took as long as the
    // slowest of them, setting up and warming up not counted.
    let wall = results.iter().map(|r| r.wall).max().unwrap_or_default();

    let mut ticks: Vec<u64> = results
        .iter()
        .flat_map(|r| r.ticks.iter().copied())
        .collect();
    ticks.sort_unstable();
    let mean_tick = ticks.iter().sum::<u64>() as f64 / ticks.len() as f64;
    let per_frame_us = mean_tick / streams as f64 / 1e3;
    let busy: f64 = results.iter().map(|r| r.wall.as_secs_f64()).sum();
    let audio_seconds = (frames * streams * threads) as f64 / 100.0;
    let realtime = audio_seconds / busy;

    let backend = match (quell::simd_backend(), options.model) {
        _ if portable => "portable (forced)",
        // Only the network has a variant for AVX-512.
        ("avx512", Model::Statistical) => "avx2",
        (name, _) => name,
    };
    outln!(
        "quell {} - {backend} - {} model{}{} - {rate} Hz, {hop} samples per 10 ms frame",
        quell::VERSION,
        options.model,
        if options.echo {
            " and echo cancellation"
        } else {
            ""
        },
        if options.voice {
            " and voice enhancement"
        } else {
            ""
        },
    );
    outln!(
        "workload        : {threads} thread{} x {streams} stream{} x {} s of audio",
        if threads == 1 { "" } else { "s" },
        if streams == 1 { "" } else { "s" },
        frames as f64 / 100.0
    );
    outln!("time per frame  : {per_frame_us:.2} us mean");
    let label = if streams == 1 {
        "frame time"
    } else {
        "tick time "
    };
    outln!(
        "{label}      : p50 {:.1} us, p99 {:.1} us, p99.9 {:.1} us, max {:.1} us",
        percentile(&ticks, 0.50) / 1e3,
        percentile(&ticks, 0.99) / 1e3,
        percentile(&ticks, 0.999) / 1e3,
        percentile(&ticks, 1.0) / 1e3,
    );
    if streams > 1 {
        outln!(
            "tick budget     : {:.2}% of the 10 ms frame used on average, {:.2}% worst case",
            mean_tick / 1e6 / FRAME_MS * 100.0,
            percentile(&ticks, 1.0) / 1e6 / FRAME_MS * 100.0
        );
    }
    outln!(
        "speed           : {realtime:.0}x real time per core ({:.4}% of a core per stream)",
        100.0 / realtime
    );
    outln!(
        "throughput      : {:.0} s of audio per second across {threads} thread{}",
        audio_seconds / wall.as_secs_f64(),
        if threads == 1 { "" } else { "s" }
    );
    outln!(
        "memory          : {:.1} KiB per stream",
        per_stream_bytes as f64 / 1024.0
    );
    Ok(())
}
