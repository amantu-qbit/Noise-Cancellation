//! `quell`: real-time noise cancellation from the command line.

#[macro_use]
mod console;

mod args;
mod bench;
mod denoise;
mod eval;
mod files;
mod memory;
mod metrics;
mod mix;
mod stream;

use args::{Args, Result};

#[global_allocator]
static ALLOCATOR: memory::Counting = memory::Counting;

const HELP: &str = "\
Real-time noise cancellation.

Usage: quell <command> [options]

Commands:
  denoise   Remove noise from a WAV file
  stream    Filter raw PCM from standard input to standard output
  bench     Measure CPU and memory cost per stream on this machine
  eval      Score a result against a clean reference
  mix       Mix speech and noise at a chosen level (test material)
  synth     Generate synthetic test signals
  info      Show version, CPU features and supported formats

Run 'quell <command> --help' for the options of a command.
";

fn info() {
    outln!("quell {}", quell::VERSION);
    outln!("instruction set : {}", quell::simd_backend());
    let delays = quell::Model::ALL.map(|m| format!("{m} (latency {} ms)", 10 * m.latency_frames()));
    outln!("models          : {}", delays.join(", "));
    outln!("frame           : 10 ms");
    let rates: Vec<String> = [8000u32, 16000, 24000, 32000, 44100, 48000]
        .iter()
        .filter(|&&r| quell::is_supported_sample_rate(r))
        .map(|r| r.to_string())
        .collect();
    outln!("sample rates    : {} Hz", rates.join(", "));
    outln!(
        "                  and every other multiple of {} Hz from {} to {} Hz",
        quell::stft::FRAMES_PER_SECOND,
        quell::stft::MIN_SAMPLE_RATE,
        quell::stft::MAX_SAMPLE_RATE
    );
    outln!("sample formats  : 16-bit PCM, 32-bit float, A-law, mu-law (WAV also 8/24/32-bit PCM)");
}

fn run() -> Result<()> {
    let mut args = Args::new(console::arguments(1));
    let Some(command) = args.next() else {
        out!("{HELP}");
        return Ok(());
    };
    match command.as_str() {
        "denoise" => denoise::run(args),
        "stream" => stream::run(args),
        "bench" => bench::run(args),
        "eval" => eval::run(args),
        "mix" => mix::run_mix(args),
        "synth" => mix::run_synth(args),
        "info" => {
            info();
            Ok(())
        }
        "-h" | "--help" | "help" => {
            out!("{HELP}");
            Ok(())
        }
        "-V" | "--version" | "version" => {
            outln!("quell {}", quell::VERSION);
            Ok(())
        }
        other => Err(format!("unknown command '{other}' (see 'quell --help')").into()),
    }
}

fn main() {
    if let Err(error) = run() {
        // Whoever read the output has seen enough, as in
        // `quell denoise talk.wav -o - | head -c 44`: that is not a failure.
        if console::is_closed_pipe(error.as_ref()) {
            return;
        }
        errln!("quell: {error}");
        std::process::exit(1);
    }
}
