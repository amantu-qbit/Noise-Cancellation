//! `quell stream`: filter raw PCM from standard input to standard output.

use crate::args::{is_option, Args, Result};
use crate::denoise::EngineOptions;
use quell::pcm::SampleFormat;
use quell::Alignment;
use std::io::{self, Read, Write};

pub const HELP: &str = "\
Filter raw PCM from standard input to standard output in real time.

Usage: quell stream --rate <Hz> [options] < noisy.raw > clean.raw

Options:
  -r, --rate <Hz>           Sample rate: 8000, 16000, 44100, 48000 or any other
                            multiple of 100 from 8000 to 192000
  -c, --channels <n>        Interleaved channels [default: 1]
  -f, --format <fmt>        s16le, f32le, mulaw or alaw [default: s16le]
  -m, --model <name>        neural: removes most noise, typing and music
                            included, but not other voices; statistical:
                            removes steady noise only, for much less work
                            [default: neural]
  -a, --attenuation <dB>    Most that noise is attenuated [default: 60 with
                            the neural model, 24 with the statistical one]
      --no-high-pass        Keep rumble below 50 Hz and constant offsets
  -e, --echo                The last channel is what the loudspeaker plays; its
                            echo is removed from the others, and the output
                            has one channel less
      --voice               Make the voice sound better, whatever microphone it
                            comes through; what is learned about it applies to
                            all channels alike
      --only-near           Let only the voice at the microphone through: go
                            silent while nobody but others, much softer
                            than it, can be heard
  -h, --help                Show this help

Output is written as soon as each 10 ms frame is ready and trails the input
by 20 ms, or by 10 ms with the statistical model.

With '--echo', the echo may come up to 1.2 seconds after the signal in the
loudspeaker channel that it stems from, but not before it: that channel has to
hold what is played now, or later.

Example with ffmpeg on both ends:

  ffmpeg -i in.mp3 -f s16le -ar 48000 -ac 1 - | quell stream -r 48000 \\
    | ffmpeg -f s16le -ar 48000 -ac 1 -i - out.wav
";

pub fn run(mut args: Args) -> Result<()> {
    let mut options = EngineOptions::default();
    let mut rate = None;
    let mut channels = 1usize;
    let mut format = SampleFormat::default();
    while let Some(arg) = args.next() {
        if options.accept(&arg, &mut args)? {
            continue;
        }
        match arg.as_str() {
            "-r" | "--rate" => rate = Some(args.parse::<u32>(&arg)?),
            "-c" | "--channels" => channels = args.parse(&arg)?,
            "-f" | "--format" => format = args.parse(&arg)?,
            "-e" | "--echo" => options.echo = true,
            "-h" | "--help" => {
                out!("{HELP}");
                return Ok(());
            }
            s if is_option(s) => return Err(format!("unknown option '{s}'").into()),
            other => return Err(format!("unexpected argument '{other}'").into()),
        }
    }
    let rate = rate.ok_or("missing --rate (see 'quell stream --help')")?;
    let mut denoiser = options.denoiser(rate, channels, Alignment::Streaming)?;

    let unit = format.bytes() * channels;
    let frame_bytes = (rate as usize / 100) * unit;
    let mut bytes = vec![0u8; frame_bytes.max(unit) * 4];
    let mut carried = 0usize;
    let mut samples = Vec::new();
    let mut clean = Vec::new();
    let mut warned = false;
    let mut encoded = Vec::new();
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();

    let mut emit = |clean: &[f32], stdout: &mut io::StdoutLock<'_>| -> io::Result<()> {
        if clean.is_empty() {
            return Ok(());
        }
        encoded.clear();
        format.encode(clean, &mut encoded);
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
        format.decode(&bytes[..usable], &mut samples);
        clean.clear();
        denoiser.process(&samples, &mut clean);
        if denoiser.echo_ahead() > 0 && !warned {
            warned = true;
            errln!(
                "quell: the echo comes {} ms before the signal of the loudspeaker, too early to \
                 be removed: hold the microphone back by as much",
                10 * denoiser.echo_ahead()
            );
        }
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
