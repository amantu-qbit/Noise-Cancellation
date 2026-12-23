//! `quell denoise`: clean up a WAV file or WAV stream.

use crate::args::{is_option, Args, Result};
use quell::wav::{WavReader, WavSpec, WavWriter};
use quell::{Alignment, Config, Model, MultiChannelDenoiser};
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, StdoutLock, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const HELP: &str = "\
Remove background noise from a WAV file.

Usage: quell denoise [options] <input.wav> [output.wav]

Use '-' to read from standard input or write to standard output.
Without an output name, 'name.wav' is written to 'name.denoised.wav'.

Options:
  -o, --output <file>       Output file
  -m, --model <name>        neural: removes most noise, typing and music
                            included, but not other voices; statistical:
                            removes steady noise only, for much less work
                            [default: neural]
  -a, --attenuation <dB>    Most that noise is attenuated [default: 60 with
                            the neural model, 24 with the statistical one]
      --no-high-pass        Keep rumble below 50 Hz and constant offsets
      --prime <seconds>     Learn the noise from this much of the opening
                            before cleaning it [default: 3 for a file, 0 for
                            standard input]
  -q, --quiet               Do not print a summary
  -h, --help                Show this help

Input may be 8/16/24/32-bit PCM, float, A-law or mu-law, with up to 64
channels, at 8, 16, 24, 32, 44.1 or 48 kHz, or any other multiple of 100 Hz
from 8 to 192 kHz.

A live stream has to guess that it opens with background noise alone. With
the opening of a recording at hand, the noise is learned from it first, so
speech in the very first second is kept as well. Output then starts only
after that much input has arrived, which is why a pipe is not primed unless
asked.
";

/// Seconds of the opening a file is primed with.
const PRIME_SECONDS: f32 = 3.0;
/// The most `--prime` accepts; the opening is held in memory.
const MAX_PRIME_SECONDS: f32 = 60.0;

/// Shared options that shape the suppressor.
pub struct EngineOptions {
    pub model: Model,
    /// `None` for what suits the model.
    pub attenuation_db: Option<f32>,
    pub high_pass: bool,
}

impl Default for EngineOptions {
    fn default() -> Self {
        Self {
            model: Model::default(),
            attenuation_db: None,
            high_pass: true,
        }
    }
}

impl EngineOptions {
    /// Consume `arg` if it is an engine option.
    pub fn accept(&mut self, arg: &str, args: &mut Args) -> Result<bool> {
        match arg {
            "-m" | "--model" => self.model = args.parse(arg)?,
            "-a" | "--attenuation" => self.attenuation_db = Some(args.parse(arg)?),
            "--no-high-pass" => self.high_pass = false,
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub fn config(&self, sample_rate: u32) -> Config {
        Config {
            sample_rate,
            model: self.model,
            attenuation_limit_db: self.attenuation_db,
            high_pass: self.high_pass,
        }
    }
}

enum Sink<'a> {
    File(WavWriter<BufWriter<File>>),
    /// Something that cannot be rewound to record the length afterwards,
    /// such as a named pipe.
    Stream(WavWriter<File>),
    Pipe(WavWriter<StdoutLock<'a>>),
}

impl Sink<'_> {
    fn write(&mut self, samples: &[f32]) -> io::Result<()> {
        match self {
            Sink::File(w) => w.write_samples(samples),
            // Whoever reads a pipe may be listening live: nothing is held
            // back for the sake of larger writes.
            Sink::Stream(w) => w.write_samples(samples).and_then(|()| w.flush()),
            Sink::Pipe(w) => w.write_samples(samples).and_then(|()| w.flush()),
        }
    }

    fn close(self) -> io::Result<()> {
        match self {
            Sink::File(w) => w.finalize()?.flush(),
            Sink::Stream(mut w) => w.pad().and_then(|()| w.flush()),
            Sink::Pipe(mut w) => w.pad().and_then(|()| w.flush()),
        }
    }
}

fn default_output(input: &str) -> PathBuf {
    let path = Path::new(input);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    path.with_file_name(format!("{stem}.denoised.wav"))
}

/// Read the value of `--prime`.
pub fn prime_seconds(arg: &str, args: &mut Args) -> Result<f32> {
    let seconds: f32 = args.parse(arg)?;
    if !(0.0..=MAX_PRIME_SECONDS).contains(&seconds) {
        return Err(format!("{arg} must be between 0 and {MAX_PRIME_SECONDS} seconds").into());
    }
    Ok(seconds)
}

/// Result of processing one stream.
pub struct Summary {
    pub spec: WavSpec,
    pub sample_frames: u64,
    pub processing: Duration,
}

impl Summary {
    pub fn audio_seconds(&self) -> f64 {
        self.sample_frames as f64 / self.spec.sample_rate as f64
    }
}

/// The suppressor for audio laid out as `spec`, or why there is none.
fn denoiser_for(spec: WavSpec, options: &EngineOptions) -> Result<MultiChannelDenoiser> {
    let denoiser = MultiChannelDenoiser::new(
        options.config(spec.sample_rate),
        spec.channels as usize,
        Alignment::Aligned,
    )
    .map_err(|e| match e {
        quell::Error::UnsupportedSampleRate(rate) => format!(
            "{e}\nresample first, for example: ffmpeg -i in.wav -ar {} out.wav",
            if rate < 12_000 {
                8_000
            } else if rate < 20_000 {
                16_000
            } else {
                48_000
            }
        ),
        other => other.to_string(),
    })?;
    Ok(denoiser)
}

/// Denoise everything from `reader` into `write`, in bounded memory. The
/// noise floor is first learned from the opening `prime_seconds`.
fn process<R: Read>(
    reader: &mut WavReader<R>,
    mut denoiser: MultiChannelDenoiser,
    prime_seconds: f32,
    mut write: impl FnMut(&[f32]) -> io::Result<()>,
) -> Result<Summary> {
    let spec = reader.spec();
    let channels = spec.channels as usize;

    // Work in 100 ms blocks.
    let block = (spec.sample_rate as usize / 10).max(1) * channels;
    let mut input = Vec::with_capacity(block);
    let mut output = Vec::with_capacity(block * 2);
    let mut sample_frames = 0u64;
    let mut processing = Duration::ZERO;

    // Read the opening, learn the noise from it, then clean it like the rest.
    let prime = (prime_seconds as f64 * spec.sample_rate as f64) as usize * channels;
    let mut opening = Vec::new();
    while opening.len() < prime {
        let want = (prime - opening.len()).min(block);
        if reader.read_samples(&mut opening, want)? == 0 {
            break;
        }
    }
    // A file cut off in the middle of a sample frame loses that frame.
    opening.truncate(opening.len() - opening.len() % channels);
    if !opening.is_empty() {
        let started = Instant::now();
        denoiser.prime(&opening);
        processing += started.elapsed();
        for piece in opening.chunks(block) {
            output.clear();
            let started = Instant::now();
            denoiser.process(piece, &mut output);
            processing += started.elapsed();
            write(&output)?;
        }
        sample_frames += (opening.len() / channels) as u64;
    }
    drop(opening);

    loop {
        input.clear();
        let n = reader.read_samples(&mut input, block)?;
        if n == 0 {
            break;
        }
        let whole = n - n % channels;
        output.clear();
        let started = Instant::now();
        denoiser.process(&input[..whole], &mut output);
        processing += started.elapsed();
        write(&output)?;
        sample_frames += (whole / channels) as u64;
    }
    output.clear();
    let started = Instant::now();
    denoiser.finish(&mut output);
    processing += started.elapsed();
    write(&output)?;

    Ok(Summary {
        spec,
        sample_frames,
        processing,
    })
}

pub fn run(mut args: Args) -> Result<()> {
    let mut options = EngineOptions::default();
    let mut input = None;
    let mut output = None;
    let mut quiet = false;
    let mut prime = None;
    while let Some(arg) = args.next() {
        if options.accept(&arg, &mut args)? {
            continue;
        }
        match arg.as_str() {
            "-o" | "--output" => output = Some(args.value(&arg)?),
            "--prime" => prime = Some(prime_seconds(&arg, &mut args)?),
            "-q" | "--quiet" => quiet = true,
            "-h" | "--help" => {
                out!("{HELP}");
                return Ok(());
            }
            s if is_option(s) => return Err(format!("unknown option '{s}'").into()),
            _ if input.is_none() => input = Some(arg),
            _ if output.is_none() => output = Some(arg),
            _ => return Err("too many arguments".into()),
        }
    }
    let input = input.ok_or("missing input file (see 'quell denoise --help')")?;
    // Priming holds output back until the opening has arrived, which a live
    // pipe must not do unasked.
    let prime = prime.unwrap_or(if input == "-" { 0.0 } else { PRIME_SECONDS });
    let output = match output {
        Some(o) => o,
        None if input == "-" => "-".to_string(),
        None => default_output(&input).to_string_lossy().into_owned(),
    };
    if input != "-" && output != "-" {
        let same = match (
            std::fs::canonicalize(&input),
            std::fs::canonicalize(&output),
        ) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        };
        // Two names of one file (hard links) do not look alike.
        #[cfg(unix)]
        let same = same || {
            use std::os::unix::fs::MetadataExt;
            match (std::fs::metadata(&input), std::fs::metadata(&output)) {
                (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
                _ => false,
            }
        };
        if same {
            return Err("input and output are the same file".into());
        }
    }

    let source: Box<dyn Read> = if input == "-" {
        Box::new(io::stdin().lock())
    } else {
        let file = File::open(&input).map_err(|e| format!("cannot open '{input}': {e}"))?;
        Box::new(BufReader::with_capacity(1 << 16, file))
    };
    let mut reader = WavReader::new(source).map_err(|e| format!("'{input}': {e}"))?;
    let out_spec = reader.spec().writable();
    // Everything that can be refused is refused before the output is
    // touched: a run that fails must not empty a file that was there.
    let denoiser = denoiser_for(reader.spec(), &options)?;

    let mut sink = if output == "-" {
        Sink::Pipe(WavWriter::new_streaming(io::stdout().lock(), out_spec)?)
    } else {
        let file = File::create(&output).map_err(|e| format!("cannot create '{output}': {e}"))?;
        if file.metadata().is_ok_and(|m| m.file_type().is_file()) {
            Sink::File(WavWriter::new(
                BufWriter::with_capacity(1 << 16, file),
                out_spec,
            )?)
        } else {
            Sink::Stream(WavWriter::new_streaming(file, out_spec)?)
        }
    };

    let summary = process(&mut reader, denoiser, prime, |samples| sink.write(samples))?;
    sink.close()?;

    if !quiet {
        let seconds = summary.audio_seconds();
        let spent = summary.processing.as_secs_f64();
        let channels = summary.spec.channels;
        errln!(
            "{output}: {seconds:.2} s, {} Hz, {channels} channel{} - processed in {:.1} ms ({:.0}x real time)",
            summary.spec.sample_rate,
            if channels == 1 { "" } else { "s" },
            spent * 1e3,
            if spent > 0.0 { seconds / spent } else { 0.0 },
        );
    }
    Ok(())
}
