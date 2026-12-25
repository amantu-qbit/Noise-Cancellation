# The command line

`quell` cleans recordings and pipes, tells you what a machine can carry, and
scores results. Download it from the [latest
release](https://github.com/amantu-qbit/quell/releases/latest), or
build it with Rust 1.89 or newer:

```bash
cargo build --release -p quell-cli
```

`quell <command> --help` lists every option of a command.

## Clean a recording

This writes `meeting.denoised.wav`:

```bash
quell denoise meeting.wav
```

Input may be a WAV file with 8, 16, 24 or 32-bit PCM, float, A-law or mu-law,
with up to 64 channels, at any multiple of 100 Hz from 8 to 192 kHz. The output
has the same length, rate and channels. For other formats, let ffmpeg do the
reading and writing:

```bash
ffmpeg -v error -i talk.mp4 -f wav - | quell denoise - - | ffmpeg -v error -f wav -i - talk.clean.m4a
```

Before it starts, `denoise` listens to the first three seconds of a file, so
that somebody who talks right away is not cut off. `--prime 0` leaves that out.

## Take out an echo

When a loudspeaker plays into the microphone, the people at the other end hear
themselves. To take that out, Quell needs to know what the loudspeaker played.
Give it as a second recording that began at the same moment:

```bash
quell denoise --loudspeaker far-end.wav microphone.wav
```

Or as the last channel of the same file, with `--echo`. The output then has one
channel less:

```bash
quell denoise --echo microphone-and-far-end.wav
```

The echo may arrive up to 1.2 seconds after the sound was handed to the
loudspeaker; Quell finds out when, and follows if that changes. It must not
arrive earlier.

## Clean a live stream

`stream` reads raw samples from standard input and writes each 10 ms as soon as
it is ready:

```bash
ffmpeg -v error -i in.mp3 -f s16le -ar 48000 -ac 1 - | quell stream --rate 48000 | ffmpeg -v error -f s16le -ar 48000 -ac 1 -i - out.wav
```

`--format` takes `s16le`, `f32le`, `mulaw` and `alaw`, `--channels` the number
of interleaved channels. `--echo` works here as well: the last channel is what
the loudspeaker plays.

## A better voice

```bash
quell denoise --voice meeting.wav
```

With `--voice` Quell learns how a voice comes through its microphone and evens
that out: boom, mud and a sharp s go, and the loudness is brought to -20 dBFS
while somebody speaks. That is meant for one person at one microphone. `stream`
and `bench` take it as well.

`--only-near` lets only the voice at the microphone through: the output goes
silent while nothing but much softer voices can be heard. Do not use it where
several people matter, as in a recording of a meeting.

## Less work, or less change

`--model statistical` takes out steady noise only, such as fans and hiss, for a
fifth of the work at 16 kHz, or about half of it at 48 kHz, and with half the
delay. See [Two models](how-it-works.md#two-models).

`--attenuation 24` leaves noise 24 dB below what it was instead of up to 60.
That keeps speech a little closer to the original, which suits recordings with
little noise. [Quality](quality.md) has the figures.

## What this machine can carry

```bash
quell bench --rate 16000 --streams 1000 --threads 4
```

This runs so many streams per thread, as a media server would, and prints the
time per frame and how many times faster than real time that is. `--echo` adds
the echo of a loudspeaker to each.

## Score a result

If you have a clean recording and the same one with noise, `eval` tells how
much closer to the clean one Quell brings the noisy one:

```bash
quell eval --clean clean.wav --noisy noisy.wav
```

`--enhanced other.wav` scores the result of another program instead. `quell
mix` makes the noisy file from speech and noise at a level of your choice,
`quell synth` makes test signals, and `quell info` shows the version and what
the processor can do.
