//! `quell denoise`: clean up a WAV file or WAV stream.

use crate::args::{is_option, Args, Result};
use crate::files;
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
  -l, --loudspeaker <file>  WAV file with what the loudspeaker played while
                            the microphone recorded: its echo is removed
  -e, --echo                The last channel of the input is what the
                            loudspeaker played; its echo is removed from the
                            others, and the output has one channel less
      --voice               Make the voice sound better, whatever microphone it
                            comes through: natural tone, even level, no sharp
                            s, no sample above -1 dBFS
      --only-near           Let only the voice at the microphone through: go
                            silent while nobody but others, much softer
                            than it, can be heard
      --prime <seconds>     Learn the noise from this much of the opening
                            before cleaning it [default: 3 for a file, 0 for
                            standard input]
  -q, --quiet               Print neither a summary nor remarks
  -h, --help                Show this help

Input may be 8/16/24/32-bit PCM, float, A-law or mu-law, with up to 64
channels, at 8, 16, 24, 32, 44.1 or 48 kHz, or any other multiple of 100 Hz
from 8 to 192 kHz.

A live stream has to guess that it opens with background noise alone. With
the opening of a recording at hand, the noise is learned from it first, so
speech in the very first second is kept as well. Output then starts only
after that much input has arrived, which is why a pipe is not primed unless
asked.

With '--voice' or '--only-near', all channels get the same gains at the same time, so that
nobody moves in a stereo recording. Where each channel holds another voice,
clean them one by one instead.

The two recordings of '--loudspeaker' have the same sample rate and begin at
about the same moment: the echo may come up to a second later than the signal
it stems from, and up to 0.2 seconds before it. After the end of the shorter
one, the loudspeaker counts as silent. Both are read at the same time, so a
program that writes both into named pipes must do so in turns; let it write
one stream with all channels instead, and use '--echo'.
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
    /// Whether the last channel is that of the loudspeaker.
    pub echo: bool,
    /// Whether to improve the voice.
    pub voice: bool,
    /// Whether only the voice at the microphone is wanted.
    pub only_near: bool,
}

impl Default for EngineOptions {
    fn default() -> Self {
        Self {
            model: Model::default(),
            attenuation_db: None,
            high_pass: true,
            echo: false,
            voice: false,
            only_near: false,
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
            "--voice" => self.voice = true,
            "--only-near" => self.only_near = true,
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
            echo_cancellation: self.echo,
            voice_enhancement: self.voice,
            only_near: self.only_near,
        }
    }

    /// The suppressor for so many interleaved channels.
    pub fn denoiser(
        &self,
        sample_rate: u32,
        channels: usize,
        alignment: Alignment,
    ) -> std::result::Result<MultiChannelDenoiser, quell::Error> {
        let config = self.config(sample_rate);
        if self.echo {
            MultiChannelDenoiser::with_loudspeaker(config, channels, alignment)
        } else {
            MultiChannelDenoiser::new(config, channels, alignment)
        }
    }
}

/// A recording of what the loudspeaker played, mixed to one channel.
struct Loudspeaker {
    reader: WavReader<BufReader<File>>,
    samples: Vec<f32>,
    mixed: Vec<f32>,
    /// Sample frames that there have been so far.
    length: u64,
}

impl Loudspeaker {
    fn open(path: &str, sample_rate: u32) -> Result<Self> {
        let file = File::open(path).map_err(|e| format!("cannot open '{path}': {e}"))?;
        let reader = WavReader::new(BufReader::with_capacity(1 << 16, file))
            .map_err(|e| format!("'{path}': {e}"))?;
        let rate = reader.spec().sample_rate;
        if rate != sample_rate {
            return Err(format!(
                "'{path}' has a sample rate of {rate} Hz, the microphone one of {sample_rate} Hz"
            )
            .into());
        }
        Ok(Self {
            reader,
            samples: Vec::new(),
            mixed: Vec::new(),
            length: 0,
        })
    }

    /// The next `frames` samples, silence after the end.
    fn next(&mut self, frames: usize) -> Result<&[f32]> {
        let channels = self.reader.spec().channels as usize;
        self.samples.clear();
        while self.samples.len() < frames * channels {
            let want = frames * channels - self.samples.len();
            if self.reader.read_samples(&mut self.samples, want)? == 0 {
                break;
            }
        }
        self.mixed.clear();
        self.mixed.extend(
            self.samples
                .chunks_exact(channels)
                .map(|frame| frame.iter().sum::<f32>() / channels as f32),
        );
        self.length += self.mixed.len() as u64;
        self.mixed.resize(frames, 0.0);
        Ok(&self.mixed)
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
    /// Frames of 10 ms by which the echo comes before the loudspeaker
    /// signal, if that is too early for it to be removed.
    pub echo_ahead: usize,
}

impl Summary {
    pub fn audio_seconds(&self) -> f64 {
        self.sample_frames as f64 / self.spec.sample_rate as f64
    }
}

/// The suppressor for audio laid out as `spec`, or why there is none.
fn denoiser_for(
    spec: WavSpec,
    options: &EngineOptions,
    loudspeaker: bool,
) -> Result<MultiChannelDenoiser> {
    let (rate, channels) = (spec.sample_rate, spec.channels as usize);
    let made = if loudspeaker {
        let config = options.config(rate).echo_cancellation(true);
        MultiChannelDenoiser::new(config, channels, Alignment::Aligned)
    } else {
        options.denoiser(rate, channels, Alignment::Aligned)
    };
    let denoiser = made.map_err(|e| match e {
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
/// noise floor is first learned from the opening `prime_seconds`, and so is
/// the way of the echo of `loudspeaker`.
fn process<R: Read>(
    reader: &mut WavReader<R>,
    mut loudspeaker: Option<&mut Loudspeaker>,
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
    let mut echo_ahead = 0;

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
        let played = match &mut loudspeaker {
            Some(loudspeaker) => loudspeaker.next(opening.len() / channels)?.to_vec(),
            None => Vec::new(),
        };
        let started = Instant::now();
        denoiser.play(&played);
        denoiser.prime(&opening);
        denoiser.play(&played);
        processing += started.elapsed();
        for piece in opening.chunks(block) {
            output.clear();
            let started = Instant::now();
            denoiser.process(piece, &mut output);
            processing += started.elapsed();
            echo_ahead = echo_ahead.max(denoiser.echo_ahead());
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
        let played = match &mut loudspeaker {
            Some(loudspeaker) => loudspeaker.next(whole / channels)?,
            None => &[],
        };
        let started = Instant::now();
        denoiser.play(played);
        denoiser.process(&input[..whole], &mut output);
        processing += started.elapsed();
        echo_ahead = echo_ahead.max(denoiser.echo_ahead());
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
        echo_ahead,
    })
}

/// What the one who asked for this should know about the result.
fn remark(summary: &Summary, loudspeaker: Option<(&str, &Loudspeaker)>) {
    let rate = summary.spec.sample_rate as u64;
    if let Some((path, loudspeaker)) = loudspeaker {
        let missing = summary.sample_frames.saturating_sub(loudspeaker.length);
        if loudspeaker.length == 0 && summary.sample_frames > 0 {
            errln!("quell: '{path}' is empty, so there was no echo to remove");
        } else if missing > rate {
            errln!(
                "quell: '{path}' ends {:.1} s before the recording of the microphone; \
                 no echo was removed from there on",
                missing as f64 / rate as f64
            );
        }
    }
    if summary.echo_ahead > 0 {
        errln!(
            "quell: the echo comes {} ms before what the loudspeaker plays, too early to be \
             removed: the recording of the loudspeaker has to begin earlier",
            10 * summary.echo_ahead
        );
    }
}

pub fn run(mut args: Args) -> Result<()> {
    let mut options = EngineOptions::default();
    let mut input = None;
    let mut output = None;
    let mut loudspeaker = None;
    let mut quiet = false;
    let mut prime = None;
    while let Some(arg) = args.next() {
        if options.accept(&arg, &mut args)? {
            continue;
        }
        match arg.as_str() {
            "-o" | "--output" => output = Some(args.value(&arg)?),
            "-l" | "--loudspeaker" => loudspeaker = Some(args.value(&arg)?),
            "-e" | "--echo" => options.echo = true,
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
    if loudspeaker.is_some() && options.echo {
        return Err("--loudspeaker and --echo exclude each other".into());
    }
    // Priming holds output back until the opening has arrived, which a live
    // pipe must not do unasked.
    let prime = prime.unwrap_or(if input == "-" { 0.0 } else { PRIME_SECONDS });
    let output = match output {
        Some(o) => o,
        None if input == "-" => "-".to_string(),
        None => default_output(&input).to_string_lossy().into_owned(),
    };
    files::spare(&output, &[("input", &input)])?;
    if let Some(loudspeaker) = &loudspeaker {
        files::spare(&output, &[("recording of the loudspeaker", loudspeaker)])?;
        if input != "-" && files::same(&input, loudspeaker) {
            return Err(format!(
                "'{input}' cannot be the recording of both the microphone and the loudspeaker; \
                 if it holds the two in different channels, use --echo"
            )
            .into());
        }
    }

    let source: Box<dyn Read> = if input == "-" {
        Box::new(io::stdin().lock())
    } else {
        let file = File::open(&input).map_err(|e| format!("cannot open '{input}': {e}"))?;
        Box::new(BufReader::with_capacity(1 << 16, file))
    };
    let mut reader = WavReader::new(source).map_err(|e| format!("'{input}': {e}"))?;
    let mut loudspeaker = match loudspeaker {
        Some(path) => {
            let opened = Loudspeaker::open(&path, reader.spec().sample_rate)?;
            Some((path, opened))
        }
        None => None,
    };
    // Everything that can be refused is refused before the output is
    // touched: a run that fails must not empty a file that was there.
    let denoiser = denoiser_for(reader.spec(), &options, loudspeaker.is_some())?;
    let out_spec = WavSpec {
        channels: denoiser.channels() as u16,
        ..reader.spec().writable()
    };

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

    let played = loudspeaker.as_mut().map(|(_, loudspeaker)| loudspeaker);
    let summary = process(&mut reader, played, denoiser, prime, |samples| {
        sink.write(samples)
    })?;
    sink.close()?;

    if !quiet {
        let played = loudspeaker.as_ref();
        remark(
            &summary,
            played.map(|(path, played)| (path.as_str(), played)),
        );
        let seconds = summary.audio_seconds();
        let spent = summary.processing.as_secs_f64();
        let channels = out_spec.channels;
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
