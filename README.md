# Quell

Real-time noise cancellation in Rust, built to be cheap to run on a server.

- **Engine** (`crates/quell`): a library without dependencies that takes noise
  out of speech, 10 ms at a time. A small neural network inside tells speech
  from everything else.
- **Server** (`quelld`): cleans live audio over WebSocket and whole recordings
  over HTTP. One binary of 1.9 MB with the network built in, no GPU, no model
  files.
- **Command line** (`quell`): cleans files and pipes, benchmarks the machine it
  runs on, and scores results.
- **C library** (`crates/quell-ffi`): the engine behind fifteen C functions.

What a stream costs, measured on a 4-core cloud VM (Xeon, 2.1 GHz):

|                                            | 8 kHz    | 16 kHz    | 48 kHz    |
| ------------------------------------------ | -------- | --------- | --------- |
| CPU time per 10 ms frame                   | 19 µs     | 20 µs     | 23 µs     |
| Live streams per core at full load, engine | 450     | 440     | 370     |
| Memory per stream                          | 19 KiB     | 20 KiB     | 25 KiB     |

Through the server, WebSocket and TCP included, 500 live 16 kHz streams took
1.7 cores and 21 MiB, and audio came back within 2.50 ms 99 % of the time. See
[Performance](#performance) for how these were measured.

## What it removes, and what it does not

Quell is meant as a self-hosted alternative to Krisp's noise cancellation.

- **Noise goes, steady or not.** Fans, traffic and hiss, but also typing,
  clatter, barking and music behind somebody who speaks. In the tests below, typing
  got 30 dB quieter between words, everyday sounds 23 dB and music 27 dB.
- **Several people murmuring in the background** become quieter, but not by much, some
  15 dB in the pauses.
- **One other person talking nearby stays.** To Quell that is speech like any
  other. Krisp sells the removal of such voices as background voice
  cancellation; Quell has no counterpart to it. It does not cancel echo
  either.

Krisp is proprietary and was not run here, so nothing below is a measured
comparison with it. What was measured, on recordings that the network never
saw, is Quell against RNNoise, a widely used open-source suppressor:
[Quality](#quality).

## Quick start

Building needs Rust 1.89 or newer.

```bash
cargo build --release
```

The binaries are `quell`, `quelld` and `quell-loadtest` in `target/release`.

Clean a recording (writes `meeting.denoised.wav`):

```bash
target/release/quell denoise meeting.wav
```

Clean a live stream of raw PCM:

```bash
ffmpeg -i in.mp3 -f s16le -ar 48000 -ac 1 - | target/release/quell stream -r 48000 | ffmpeg -f s16le -ar 48000 -ac 1 -i - out.wav
```

Run the server and send it a file:

```bash
target/release/quelld --listen 127.0.0.1:8080
```

```bash
curl --data-binary @meeting.wav http://127.0.0.1:8080/v1/denoise -o clean.wav
```

See what this machine can carry:

```bash
target/release/quell bench --rate 16000 --streams 1000 --threads 4
```

`quell <command> --help` and `quelld --help` list every option.

## Two models

Everything here takes a choice of model: `--model` on the command line (or
`QUELL_MODEL` for the server), `model=` in a request to the server,
`Config::model` in Rust, `quell_create_with_model` in C.

| Model              | Removes                                        | Delay | Work per 16 kHz frame |
| ------------------ | ---------------------------------------------- | ----- | --------------------- |
| `neural` (default) | Steady noise, typing, clatter, music, murmur   | 20 ms | 20 µs                 |
| `statistical`      | Steady noise only: fans, engines, hiss, hum    | 10 ms | 4.1 µs                 |

The neural model is a small recurrent network written for this project, with
its own inference code and its weights compiled into the binary: there is no
model file to deploy and no runtime to install. It listens to and filters
everything up to 8 kHz at any sample rate, and turns what lies above down in
wide bands.

## Server

`quelld` takes its settings from flags or `QUELL_*` environment variables.
Without an API key configured it is open to anyone who can reach it.

### Live audio: `GET /v1/stream` (WebSocket)

```text
ws://host:8080/v1/stream?sample_rate=16000
```

| Parameter        | Default  | Meaning                                                  |
| ---------------- | -------- | -------------------------------------------------------- |
| `sample_rate`    | required | Any multiple of 100 Hz from 8000 to 192000               |
| `channels`       | `1`      | Interleaved channels, each cleaned on its own            |
| `format`         | `s16le`  | `s16le` or `f32le`, or `mulaw` or `alaw` as telephone lines carry it |
| `model`          | `neural` | `neural` or `statistical`                                |
| `attenuation_db` | `60`     | Most that noise is turned down, 0 to 100; with the statistical model the default is 24 |
| `high_pass`      | `true`   | Cut rumble below 50 Hz                                   |
| `vad`            | `0`      | Send a speech-probability event per this many ms of audio |
| `api_key`        |          | For clients that cannot set headers                      |

Send raw audio in binary messages of any size. Cleaned audio comes back in the
same format, 20 ms behind (10 ms with the statistical model): a message of
whole 10 ms frames is answered at once with a message of the same size. A
telephone call goes through as it is with `sample_rate=8000&format=mulaw`. Text
messages are JSON.

| From the server                                               | When                        |
| ------------------------------------------------------------- | --------------------------- |
| `{"type":"ready","sample_rate":16000,"model":"neural",…}`     | The stream is open          |
| `{"type":"vad","time":1.0,"speech_probability":0.98}`         | Per `vad` ms of audio       |
| `{"type":"configured"}`, `{"type":"reset"}`                   | A request below was applied |
| `{"type":"finished","frames_in":…,"frames_out":…}`            | After `finish`, then closes |
| `{"type":"error","code":"…","message":"…"}`                   | A text message was refused  |

| To the server                             | Effect                                     |
| ----------------------------------------- | ------------------------------------------ |
| `{"type":"configure","attenuation_db":12}` | Change the limit while running            |
| `{"type":"reset"}`                        | Forget the stream so far                   |
| `{"type":"finish"}`                       | Flush what is still inside and close       |

[`examples/ws_client.py`](examples/ws_client.py) is a complete client in
Python.

### Recordings: `POST /v1/denoise`

The body is a WAV file, or raw PCM with `sample_rate`, `channels` and `format`
in the query. The reply has the same sample rate, channels and duration, in
the same sample format where that can be written (8-bit, A-law and mu-law
come back as 16-bit PCM, 64-bit float as 32-bit float). It is produced while
the upload is still arriving, so memory does not grow with the length of the
recording. `model`, `attenuation_db` and `high_pass` work as above.

A reply that the server could not finish (the upload broke off, ended before
its header said it would, or took longer than `--batch-timeout`) is cut off
without its final chunk, so an HTTP client reports an incomplete transfer.

`prime` (default `3`, at most `10`) is the number of seconds at the start that
the noise is learned from before anything is cleaned, so that speech in the
first second survives. The reply only begins once that much has arrived; use
`prime=0` for a client that waits for output before sending more.

### The rest

| Endpoint       | Purpose                                                        |
| -------------- | -------------------------------------------------------------- |
| `GET /v1/info` | Version, models and their delays, instruction set, limits      |
| `GET /healthz` | Liveness                                                       |
| `GET /metrics` | Prometheus: streams, audio seconds, CPU seconds, bytes, errors |

Errors are JSON, `{"error":{"code":"…","message":"…"}}`, with status 400, 401,
404, 405, 413, 415, 426 or 503.

**Keys.** Put one key per line in a file and pass `--api-key-file`, or set
`QUELL_API_KEYS=key1,key2`. Clients send `Authorization: Bearer <key>`, an
`x-api-key` header, or `api_key` in the query. With keys set, everything
but `/healthz` asks for one.

**TLS.** `quelld` speaks plain HTTP. Put it behind a proxy that terminates TLS.

**Limits.** Concurrent streams, uploads, channels, message and body sizes,
idle time, the time a client may go without reading and the total time of an
upload are all capped, with defaults shown by `quelld --help`. On SIGTERM
the server stops accepting, lets requests finish for `--shutdown-grace`
seconds and closes streams with code 1001.

### Docker

```bash
docker build -t quelld .
```

```bash
docker run --rm -p 8080:8080 quelld
```

The image is distroless and runs as a non-root user; its health check is
`quelld --check`, which sees environment variables only, so move the server
to another address with `-e QUELL_LISTEN=...` rather than `--listen`. The Dockerfile was written without a Docker daemon at hand
and has not been built yet: treat the first build as its test.

### Load testing

`quell-loadtest` opens live streams against a running server, paces them like
real calls, and reports round-trip times together with the server's CPU and
memory:

```bash
target/release/quell-loadtest --connections 500 --duration 20 127.0.0.1:8080
```

## Using the engine from Rust

```rust
use quell::{Config, Denoiser};

let mut denoiser = Denoiser::new(Config::new(16_000)).unwrap();
let input = vec![0.0f32; denoiser.frame_size()]; // 10 ms
let mut output = vec![0.0f32; denoiser.frame_size()];
let info = denoiser.process_frame(&input, &mut output);
println!("speech probability {:.2}", info.speech_probability);
```

`Config::new(16_000).model(Model::Statistical)` picks the other model.
`Denoiser` takes exact 10 ms frames and never allocates, locks or makes a
system call while processing, so it can run on a real-time audio thread.
`StreamDenoiser` takes chunks of any size, and `MultiChannelDenoiser` takes
interleaved channels. The crate is not on crates.io; depend on it by path or
git.

## Using the engine from C

```bash
cargo build --release -p quell-ffi
```

That builds `libquell_ffi.so` (0.9 MB) and `libquell_ffi.a` in
`target/release`. The header is
[`crates/quell-ffi/include/quell.h`](crates/quell-ffi/include/quell.h).

```c
#include "quell.h"

QuellDenoiser *denoiser = quell_create(48000);
size_t n = quell_frame_size(denoiser);          /* 480 samples, 10 ms */
while (read_frame(input, n)) {
    quell_process(denoiser, input, output);     /* float, -1 to 1 */
    write_frame(output, n);
}
quell_destroy(denoiser);
```

```bash
cc app.c -I crates/quell-ffi/include target/release/libquell_ffi.a -lpthread -ldl -lm
```

## Performance

Everything below was measured on one machine: a KVM guest with 4 cores of an
Intel Xeon at 2.1 GHz (AVX-512 in use), Linux 6.18, Rust 1.97. It is a
shared cloud VM, and repeated runs of the same build differed by up to 40 %
when the host was busy. Each figure is the median of several runs.

### Engine

`quell bench --model <model> --rate <Hz> --seconds 30`, one stream on one core:

| Model | Rate | Per frame, median | 99th percentile | Speed over real time | Memory per stream |
| ----- | ---- | ----------------- | --------------- | -------------------- | ----------------- |
| neural | 8 kHz | 19 µs | 44 µs | 500× | 19.4 KiB |
| neural | 16 kHz | 20 µs | 42 µs | 470× | 20.0 KiB |
| neural | 44.1 kHz | 22 µs | 49 µs | 410× | 24.4 KiB |
| neural | 48 kHz | 23 µs | 44 µs | 400× | 25.0 KiB |
| statistical | 8 kHz | 2.3 µs | 3.6 µs | 3,900× | 3.2 KiB |
| statistical | 16 kHz | 4.1 µs | 9.3 µs | 2,200× | 6.3 KiB |
| statistical | 44.1 kHz | 11 µs | 23 µs | 890× | 17.5 KiB |
| statistical | 48 kHz | 12 µs | 25 µs | 820× | 18.8 KiB |

The work per frame hardly depends on the audio (input too faint to be
represented normally, below -300 dB, is treated as silence so that it cannot
slow the arithmetic down), and in digital silence the network rests.

With 1,000 streams on a thread taking turns, as in a media server, each frame
finds its state out of the cache and costs a little more: 22 µs at 8 kHz, 22 µs at 16 kHz and 27 µs at 48 kHz. That is where the
streams per core at the top come from. Four threads carried 1,700 seconds of
16 kHz audio per second with the neural model and 7,800 with the
statistical one.

The network gains from wide registers: a 16 kHz frame takes 20 µs with
AVX-512, 24 µs with AVX2 and 64 µs with SSE2. On ARM it uses NEON; that path
passes the test suite under emulation but has not been timed on hardware.

### Server

`quell-loadtest` against `quelld` on the same VM, so the load generator
competes with the server for the four cores. Mono 16-bit streams, one 20 ms
message at a time, 20 seconds each. Round trip is the time from sending a
message to having its audio back; the delay of the engine comes on top.

| Model | Streams | Server CPU | Round trip: median | 99 % | 99.9 % | Server memory |
| ----- | ------- | ---------- | ------------------ | ---- | ------ | ------------- |
| neural | 100 at 16 kHz | 0.54 cores | 0.38 ms | 0.96 ms | 1.66 ms | 8 MiB |
| neural | 500 at 16 kHz | 1.68 cores | 0.81 ms | 2.50 ms | 4.03 ms | 21 MiB |
| neural | 1,000 at 16 kHz | 2.86 cores | 9.73 ms | 76 ms | 119 ms | 46 MiB |
| neural | 1,000 at 8 kHz | 2.75 cores | 8.45 ms | 66 ms | 109 ms | 36 MiB |
| neural | 300 at 48 kHz | 1.31 cores | 0.69 ms | 1.60 ms | 2.50 ms | 19 MiB |
| statistical | 1,000 at 16 kHz | 1.28 cores | 0.86 ms | 3.77 ms | 7.04 ms | 24 MiB |
| statistical | 300 at 48 kHz | 0.83 cores | 0.46 ms | 1.18 ms | 1.76 ms | 16 MiB |

At 1,000 neural streams all four cores are busy, one of them with the load
generator, and messages begin to queue. Up to there the round trip is a few
milliseconds.

### How it gets there

- The network was shaped by what it costs: 710,000 multiplications per frame,
  nearly all in small matrix products whose rows fill whole vector registers.
  On this machine that comes to 36 billion multiplications per second and
  core, with everything else that a frame needs included in the time.
- The frame pipeline is compiled for SSE2 or NEON and for AVX2, the network
  also for AVX-512, and the best variant that the CPU supports is picked at
  start.
- The 20 ms window gives transforms of 160 to 960 points, none a power of two.
  The FFT is written for exactly these: four interleaved sub-transforms run
  side by side in the four lanes of a vector register, with dedicated passes
  for the radices 2, 3, 4, 5 and 7.
- All streams share one copy of the weights and tables. A stream owns only its
  history and what the model remembers of it. Everything else a frame needs is
  scratch memory on the stack, which stays in the cache.
- Logarithms, exponentials and sigmoids are polynomial approximations that
  vectorise.
- No allocation, lock or system call happens while a frame is processed.

## Quality

Every recording here is one that the network was not trained on. The first
column is a common benchmark, the 824 noisy sentences of the
[VoiceBank-DEMAND test set](https://doi.org/10.7488/ds/2117). The other four are
mixtures made for this comparison: 40 each, 48 kHz, at 0, 5, 10 and 15 dB, from
two speakers and from sounds that were kept apart. The everyday sounds are
barking, dishes, doors, phones and so on, the music is one instrument at a time,
and murmur is four to nine people talking at once.

Each program read the files the way a live stream arrives, without learning the
noise in advance. Delays were taken out, and the scores computed at 16 kHz.
The short version: against RNNoise's current model, Quell's network keeps the
speech closer to the original and does better on the common benchmark and in
murmur, for about an eighth of the CPU time. RNNoise's current model removes
typing, clatter and music more thoroughly, and scores a higher PESQ there.

Listening quality as PESQ predicts it, from 1 to 4.6:

|  | VoiceBank-DEMAND | Typing | Everyday sounds | Music | Murmur |
| --- | --- | --- | --- | --- | --- |
| Noisy input | 1.97 | 1.31 | 1.73 | 1.69 | 1.35 |
| RNNoise, original model | 2.31 | 1.56 | 1.90 | 1.76 | 1.41 |
| RNNoise, 2024 model | 2.14 | **2.27** | **2.35** | **2.13** | 1.33 |
| Quell, statistical | 2.35 | 1.28 | 1.68 | 1.76 | 1.36 |
| Quell, neural | **2.40** | 1.93 | 2.10 | 2.00 | **1.54** |

Speech against everything else that is left, SI-SDR in dB:

|  | VoiceBank-DEMAND | Typing | Everyday sounds | Music | Murmur |
| --- | --- | --- | --- | --- | --- |
| Noisy input | 8.4 | 9.8 | 10.2 | 7.8 | 4.8 |
| RNNoise, original model | 13.1 | 11.5 | 10.7 | 7.4 | 4.3 |
| RNNoise, 2024 model | 12.3 | 12.6 | 12.5 | 9.6 | -2.8 |
| Quell, statistical | **16.0** | 9.5 | 10.2 | 9.0 | 4.4 |
| Quell, neural | 15.7 | **13.4** | **13.1** | **11.1** | **5.3** |

Intelligibility, STOI from 0 to 1:

|  | VoiceBank-DEMAND | Typing | Everyday sounds | Music | Murmur |
| --- | --- | --- | --- | --- | --- |
| Noisy input | 0.921 | 0.785 | 0.850 | 0.855 | 0.739 |
| RNNoise, original model | **0.919** | 0.817 | 0.855 | 0.828 | 0.722 |
| RNNoise, 2024 model | 0.891 | **0.858** | 0.855 | 0.832 | 0.551 |
| Quell, statistical | 0.905 | 0.775 | 0.837 | 0.852 | 0.713 |
| Quell, neural | 0.917 | 0.838 | **0.861** | **0.856** | **0.732** |

By how many dB the pauses between words got quieter:

|  | VoiceBank-DEMAND | Typing | Everyday sounds | Music | Murmur |
| --- | --- | --- | --- | --- | --- |
| RNNoise, original model | 28 | 19 | 16 | 8 | 1 |
| RNNoise, 2024 model | **32** | **39** | **34** | **30** | 6 |
| Quell, statistical | 17 | 3 | 4 | 4 | 4 |
| Quell, neural | 30 | 30 | 23 | 27 | **15** |

On the machine above, a 48 kHz frame takes RNNoise's original model 49 µs, its
2024 model 197 µs, and Quell 23 µs with the network and 12 µs without.

The original RNNoise was run as
[nnnoiseless](https://crates.io/crates/nnnoiseless) 0.5.2, the 2024 model as
packaged in [pyrnnoise](https://pypi.org/project/pyrnnoise/) 0.4.6, and timed
in a build of its C sources with AVX2 and 8-bit weights, as its authors advise.
The list of speech that RNNoise was trained on does not contain these speakers;
which noise it was trained on is not known in detail. PESQ and STOI only stand
in for listeners, and no listening test has been done.

To score a recording of your own against its clean original:

```bash
target/release/quell eval --clean clean.wav --noisy noisy.wav
```

## Limitations

- A single other voice in the background is not removed, and neither is echo.
- The network looks at 8 kHz of bandwidth. Above that, noise is only turned
  down in eight wide bands, which is coarser.
- It was trained on English, Spanish, Mandarin and German. Other languages
  should work, since it does not know words, but have not been measured.
- A sound that is close to a voice, singing for example, may be kept or
  chopped up.
- The statistical model takes any sound that holds steady for two or three
  seconds for noise, a held note or a dial tone included. In a live stream it
  assumes that noise comes first: if someone is already talking, their first
  syllable or two can come out too quiet.
- The sample rate must be a multiple of 100 Hz from 8 to 192 kHz. 11.025 and
  22.05 kHz are not; resample those first.
- Output is not guaranteed to be identical bit for bit across CPU
  architectures.
- Processing a frame needs up to 64 KiB of stack in an optimised build. Built
  without optimisation it needs about 700 KiB, so a crate that depends on
  `quell` should set `[profile.dev.package.quell] opt-level = 3`.

## Roadmap

- Removing other voices near the speaker, which needs a network that knows
  whose voice to keep.
- More training: the shipped weights come from about two hours of a four-core CPU.
- Timing on ARM hardware.

## The weights

The network was trained for this project on recordings that anybody can
download, all under CC0, CC BY or CC BY-SA. [`training/`](training/README.md)
lists them, thanks their authors, and has everything needed to train it again.

## Development

```bash
cargo test --workspace
```

```bash
cargo clippy --workspace --all-targets
```

The tests include the server end to end over real sockets, a check that
processing never allocates, a C program built against the header, the Rust
example above, and a comparison of the network with what PyTorch computes.
Two more configurations are worth running after touching the SIMD code: the
fallback without intrinsics, and ARM under emulation.

```bash
RUSTFLAGS="--cfg quell_scalar" cargo test -p quell
```

```bash
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUNNER="qemu-aarch64 -L /usr/aarch64-linux-gnu" cargo test -p quell --target aarch64-unknown-linux-gnu
```

| Path                  | What it is                                              |
| --------------------- | ------------------------------------------------------- |
| `crates/quell`        | The engine: FFT, both models, streams, WAV, PCM         |
| `crates/quell-cli`    | The `quell` command                                     |
| `crates/quell-server` | `quelld` and `quell-loadtest`                           |
| `crates/quell-ffi`    | The C interface                                         |
| `training`            | How the network was trained, in Python and C            |
| `examples`            | A WebSocket client                                      |

## License

No license has been chosen yet, so for now all rights are reserved. Pick one
before anyone else is meant to use or contribute to this.
