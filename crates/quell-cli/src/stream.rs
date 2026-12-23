//! `quell stream`: filter raw PCM from standard input to standard output.

use crate::args::{is_option, Args, Result};
use crate::denoise::EngineOptions;
use quell::{pcm, Alignment, MultiChannelDenoiser};
use std::io::{self, Read, Write};

pub const HELP: &str = "\
Filter raw PCM from standard input to standard output in real time.

Usage: quell stream --rate <Hz> [options] < noisy.raw > clean.raw

Options:
  -r, --rate <Hz>           Sample rate: 8000, 16000, 44100, 48000 or any other
                            multiple of 100 from 8000 to 192000
  -c, --channels <n>        Interleaved channels [default: 1]
  -f, --format <fmt>        s16le or f32le [default: s16le]
  -m, --model <name>        neural: removes any noise, typing and music
                            included; statistical: removes steady noise only,
                            for much less work [default: neural]
  -a, --attenuation <dB>    Most that noise is attenuated [default: 60 with
                            the neural model, 24 with the statistical one]
      --no-high-pass        Keep rumble below 50 Hz and constant offsets
  -h, --help                Show this help

Output is written as soon as each 10 ms frame is ready and trails the input
by 20 ms, or by 10 ms with the statistical model. Example with ffmpeg on both
ends:

  ffmpeg -i in.mp3 -f s16le -ar 48000 -ac 1 - | quell stream -r 48000 \\
    | ffmpeg -f s16le -ar 48000 -ac 1 -i - out.wav
";

#[derive(Clone, Copy, PartialEq)]
enum Format {
    S16,
    F32,
}

impl Format {
    fn bytes(self) -> usize {
        match self {
            Format::S16 => 2,
            Format::F32 => 4,
        }
    }
}

pub fn run(mut args: Args) -> Result<()> {
    let mut options = EngineOptions::default();
    let mut rate = None;
    let mut channels = 1usize;
    let mut format = Format::S16;
    while let Some(arg) = args.next() {
        if options.accept(&arg, &mut args)? {
            continue;
        }
        match arg.as_str() {
            "-r" | "--rate" => rate = Some(args.parse::<u32>(&arg)?),
            "-c" | "--channels" => channels = args.parse(&arg)?,
            "-f" | "--format" => {
                format = match args.value(&arg)?.as_str() {
                    "s16le" | "s16" => Format::S16,
                    "f32le" | "f32" => Format::F32,
                    other => return Err(format!("unknown format '{other}'").into()),
                }
            }
            "-h" | "--help" => {
                out!("{HELP}");
                return Ok(());
            }
            s if is_option(s) => return Err(format!("unknown option '{s}'").into()),
            other => return Err(format!("unexpected argument '{other}'").into()),
        }
    }
    let rate = rate.ok_or("missing --rate (see 'quell stream --help')")?;
    let mut denoiser =
        MultiChannelDenoiser::new(options.config(rate), channels, Alignment::Streaming)?;

    let unit = format.bytes() * channels;
    let frame_bytes = (rate as usize / 100) * unit;
    let mut bytes = vec![0u8; frame_bytes.max(unit) * 4];
    let mut carried = 0usize;
    let mut samples = Vec::new();
    let mut clean = Vec::new();
    let mut encoded = Vec::new();
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();

    let mut emit = |clean: &[f32], stdout: &mut io::StdoutLock<'_>| -> io::Result<()> {
        if clean.is_empty() {
            return Ok(());
        }
        encoded.clear();
        match format {
            Format::S16 => pcm::f32_to_s16le(clean, &mut encoded),
            Format::F32 => pcm::f32_to_f32le(clean, &mut encoded),
        }
        stdout.write_all(&encoded)?;
        stdout.flush()
    };

    loop {
        let n = match stdin.read(&mut bytes[carried..]) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        let have = carried + n;
        let usable = have - have % unit;
        samples.clear();
        match format {
            Format::S16 => pcm::s16le_to_f32(&bytes[..usable], &mut samples),
            Format::F32 => pcm::f32le_to_f32(&bytes[..usable], &mut samples),
        };
        clean.clear();
        denoiser.process(&samples, &mut clean);
        match emit(&clean, &mut stdout) {
            // The reader went away: stop quietly, like other filters do.
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
            other => other?,
        }
        bytes.copy_within(usable..have, 0);
        carried = have - usable;
    }

    clean.clear();
    denoiser.finish(&mut clean);
    match emit(&clean, &mut stdout) {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        other => Ok(other?),
    }
}
