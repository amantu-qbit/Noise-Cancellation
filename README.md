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

|                                            | 8 kHz  | 16 kHz | 48 kHz |
| ------------------------------------------ | ------ | ------ | ------ |
| CPU time per 10 ms frame                   | 18 µs  | 18 µs  | 23 µs  |
| Live streams per core at full load, engine | 470    | 440    | 370    |
| Memory per stream, engine                  | 19 KiB | 20 KiB | 25 KiB |
| Memory per stream, server                  | 33 KiB | 46 KiB | 52 KiB |

Through the server, WebSocket and TCP included, 500 live 16 kHz streams took
1.6 cores and 22 MiB, and audio came back within 2.17 ms 99 % of the time. See
[Performance](#performance) for how these were measured.

## What it removes, and what it does not

Quell is meant as a self-hosted alternative to Krisp's noise cancellation.

- **Noise goes, steady or not.** Fans, traffic and hiss, but also typing,
  clatter, barking and music behind somebody who speaks. In the tests below,
  typing got 26 dB quieter between words, everyday sounds 22 dB and music 27
  dB.
- **The murmur of a whole room goes too**: the café of the benchmark below,
  which the network had never heard, got 30 dB quieter between words. A handful
  of people who can be told apart become quieter, but not by much, some 11 dB
  in the pauses.
- **One other person talking nearby stays.** To Quell that is speech like any
  other. Krisp sells the removal of such voices as background voice
  cancellation; Quell has no counterpart to it. It does not cancel echo either.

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

| Model              | Removes                                              | Delay | Work per 16 kHz frame |
| ------------------ | ---------------------------------------------------- | ----- | --------------------- |
| `neural` (default) | Steady noise, typing, clatter, music; softens murmur | 20 ms | 18 µs                 |
| `statistical`      | Steady noise only: fans, engines, hiss, hum          | 10 ms | 3.7 µs                |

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

| Parameter | Default | Meaning |
| --- | --- | --- |
| `sample_rate` | required | Any multiple of 100 Hz from 8000 to 192000 |
| `channels` | `1` | Interleaved channels, each cleaned on its own |
| `format` | `s16le` | `s16le` or `f32le`, or `mulaw` or `alaw` as telephone lines carry it |
| `model` | `neural` | `neural` or `statistical` |
| `attenuation_db` | `60` | Most that noise is turned down, 0 to 100; with the statistical model the default is 24 |
| `high_pass` | `true` | Cut rumble below 50 Hz |
| `vad` | `0` | Send a speech-probability event per this many ms of audio, at least 10 |
| `api_key` |  | For clients that cannot set headers |

Send raw audio in binary messages of any size up to 1 MiB
(`--max-message-bytes`). Cleaned audio comes back in the same format, 20 ms
behind (10 ms with the statistical model): a message of whole 10 ms frames is
answered at once with a message of the same size. A telephone call goes through
as it is with `sample_rate=8000&format=mulaw`. Text messages are JSON.

| From the server                                           | When                        |
| --------------------------------------------------------- | --------------------------- |
| `{"type":"ready","sample_rate":16000,"model":"neural",…}` | The stream is open          |
| `{"type":"vad","time":1.0,"speech_probability":0.98}`     | Per `vad` ms of audio       |
| `{"type":"configured"}`, `{"type":"reset"}`               | A request below was applied |
| `{"type":"finished","frames_in":…,"frames_out":…}`        | After `finish`, then closes |
| `{"type":"error","code":"…","message":"…"}`               | A text message was refused  |

| To the server                              | Effect                               |
| ------------------------------------------ | ------------------------------------ |
| `{"type":"configure","attenuation_db":12}` | Change the limit while running       |
| `{"type":"reset"}`                         | Forget the stream so far             |
| `{"type":"finish"}`                        | Flush what is still inside and close |

[`examples/ws_client.py`](examples/ws_client.py) is a complete client in
Python.

### Recordings: `POST /v1/denoise`

The body is a WAV file, or raw PCM with `sample_rate`, `channels` and `format`
in the query. The reply has the same sample rate, channels and duration. Raw
PCM comes back in the format it was sent in, and a WAV file in its own where
that can be written (8-bit, A-law and mu-law files come back as 16-bit PCM,
64-bit float as 32-bit float). `model`, `attenuation_db` and `high_pass` work
as above.

The reply is produced while the upload is still arriving, so memory does not
grow with the length of the recording. A client therefore has to read while it
sends, as curl does. If it does not, the server holds 32 MiB of the reply
(`--batch-buffer-bytes`) and gives up after `--idle-timeout`.

A reply that the server could not finish (the upload broke off, ended before
its header said it would, or took longer than `--batch-timeout`) is cut off
without its final chunk, so an HTTP client reports an incomplete transfer.

`prime` (default `3`, at most `10`) is the number of seconds at the start that
the noise is learned from before anything is cleaned, so that speech in the
first second survives. The first cleaned audio only comes once that much has
arrived; use `prime=0` for a client that waits for it before sending more.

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
`x-api-key` header, or `api_key` in the query. With keys set, everything but
`/healthz` asks for one.

**TLS.** `quelld` speaks plain HTTP. Put it behind a proxy that terminates TLS.

**Limits.** Concurrent streams, uploads, channels, message and body sizes, idle
time, the time a client may go without reading and the total time of an upload
are all capped, with defaults shown by `quelld --help`. There may be 200
streams per worker thread, about what a core with AVX2 carries in the server at
48 kHz with the neural model, or 100 on processors without it; further ones get
a 503, because on a machine with too many all of them would be late together.
At lower rates or with the statistical model a core carries more, see
[Performance](#performance): raise `--max-streams` to use that, and lower it if
streams have several channels. On SIGTERM the server stops accepting, lets
requests finish for `--shutdown-grace` seconds and closes streams with code
1001.

### Docker

```bash
docker build -t quelld .
```

```bash
docker run --rm -p 8080:8080 quelld
```

The image is distroless, 11 MB to download, and runs as a non-root user. With a
CPU limit (`--cpus 2`) the server starts that many threads and lowers its limit
on streams accordingly. The health check is `quelld --check`, which sees
environment variables only: to move the server to another address, set
`QUELL_LISTEN` with `-e` instead of passing `--listen`.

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
Intel Xeon at 2.1 GHz (AVX-512 in use), Linux 6.18, Rust 1.97. It is a shared
cloud VM, and repeated runs of the same build differed by up to 22 %, the
slowest answers of a server near its limit by up to 60 %. Each engine figure is
the median of three or five runs, each server figure that of three.

### Engine

`quell bench --model <model> --rate <Hz> --seconds 30`, one stream on one core:

| Model       | Rate     | Per frame, median | 99th percentile | Speed over real time | Memory per stream |
| ----------- | -------- | ----------------- | --------------- | -------------------- | ----------------- |
| neural      | 8 kHz    | 18 µs             | 36 µs           | 530×                 | 19.4 KiB          |
| neural      | 16 kHz   | 18 µs             | 38 µs           | 520×                 | 20.0 KiB          |
| neural      | 44.1 kHz | 21 µs             | 41 µs           | 460×                 | 24.4 KiB          |
| neural      | 48 kHz   | 23 µs             | 42 µs           | 410×                 | 25.0 KiB          |
| statistical | 8 kHz    | 2.2 µs            | 3.4 µs          | 4,200×               | 3.2 KiB           |
| statistical | 16 kHz   | 3.7 µs            | 7.1 µs          | 2,500×               | 6.3 KiB           |
| statistical | 44.1 kHz | 11 µs             | 23 µs           | 890×                 | 17.5 KiB          |
| statistical | 48 kHz   | 12 µs             | 24 µs           | 830×                 | 18.8 KiB          |

The work per frame hardly depends on the audio (input too faint to be
represented normally, below -300 dB, is treated as silence so that it cannot
slow the arithmetic down), and in digital silence the network rests.

With 1,000 streams on a thread taking turns, as in a media server, each frame
finds its state out of the cache and costs a little more: 21 µs at 8 kHz, 23 µs
at 16 kHz and 27 µs at 48 kHz. That is where the streams per core at the top
come from. Four threads carried 1,700 seconds of 16 kHz audio per second with
the neural model and 8,400 with the statistical one.

The network gains from wide registers: a 16 kHz frame takes 18 µs with AVX-512,
25 µs with AVX2 and 59 µs with SSE2. On ARM it uses NEON; that path passes the
test suite under emulation but has not been timed on hardware.

### Server

`quell-loadtest` against `quelld --max-streams 5000` on the same VM, so the
load generator competes with the server for the four cores. Mono 16-bit
streams, one 20 ms message at a time, 10 seconds each. Round trip is the time
from sending a message to having its audio back; the delay of the engine comes
on top.

| Model       | Streams         | Server CPU | Round trip: median | 99 %    | 99.9 %  | Server memory |
| ----------- | --------------- | ---------- | ------------------ | ------- | ------- | ------------- |
| neural      | 100 at 16 kHz   | 0.44 cores | 0.29 ms            | 0.90 ms | 1.47 ms | 9 MiB         |
| neural      | 500 at 16 kHz   | 1.60 cores | 0.78 ms            | 2.17 ms | 3.13 ms | 22 MiB        |
| neural      | 750 at 16 kHz   | 2.30 cores | 1.82 ms            | 11 ms   | 19 ms   | 30 MiB        |
| neural      | 1,000 at 16 kHz | 2.81 cores | 19 ms              | 147 ms  | 209 ms  | 49 MiB        |
| neural      | 1,000 at 8 kHz  | 2.76 cores | 10 ms              | 88 ms   | 127 ms  | 36 MiB        |
| neural      | 300 at 48 kHz   | 1.38 cores | 0.72 ms            | 2.30 ms | 8.19 ms | 19 MiB        |
| statistical | 1,000 at 16 kHz | 1.26 cores | 0.90 ms            | 3.46 ms | 5.76 ms | 24 MiB        |
| statistical | 300 at 48 kHz   | 0.84 cores | 0.46 ms            | 1.50 ms | 5.50 ms | 16 MiB        |

Up to 500 neural streams, messages are back within a few milliseconds. At 750
some take ten, and at 1,000 all four cores are busy, one of them with the load
generator, and messages queue.

### How it gets there

- The network was shaped by what it costs: 740,000 multiplications per frame,
  96 % of them in small matrix products whose rows fill whole vector registers.
  On this machine that comes to 42 billion multiplications per second and core,
  with everything else that a frame needs included in the time.
- The frame pipeline is compiled for SSE2 or NEON and for AVX2, the network
  also for AVX-512, and the best variant that the CPU supports is picked at
  start.
- At the usual rates, the 20 ms window gives transforms of 160 to 960 points,
  none a power of two. The FFT is written for exactly these: four interleaved
  sub-transforms run side by side in the four lanes of a vector register, with
  dedicated passes for the radices 2, 3, 4, 5 and 7.
- All streams share one copy of the weights and tables. A stream owns only its
  history and what the model remembers of it. Everything else a frame needs is,
  up to 48 kHz, scratch memory on the stack, which stays in the cache.
- Logarithms, exponentials and sigmoids are polynomial approximations that
  vectorise.
- No allocation, lock or system call happens while a frame is processed.

## Quality

Every recording scored here is one that the network was not trained on. The
first column is a common benchmark, the 824 noisy sentences of the
[VoiceBank-DEMAND test set](https://doi.org/10.7488/ds/2117), each at the start
of a stream. The other four are mixtures made for this comparison: 40 each,
four seconds long, 48 kHz, at 0, 5, 10 and 15 dB, from two speakers and from
sounds that were kept apart. Each of them comes after 30 seconds of another
scene in the same stream, as in a call that has been going on for a while; the
places heard in that half minute may be ones from the training. The everyday
sounds are typing (nearly a quarter), keys, barking, drawers, phones and so on,
the music is one instrument at a time, and murmur is four to nine voices at
once, all of them by the same two speakers.

Each program read the audio the way a live stream arrives, without learning the
noise in advance. Delays were taken out, and the scores computed at 16 kHz. The
mixtures come from the same collections that Quell's network learned from. That
suits it better than a program that was trained on something else, even with
speakers and sounds kept apart.

The short version: against RNNoise's current model, Quell's network keeps the
speech closer to the original in every column. In PESQ it is ahead on the
common benchmark, on everyday sounds and in murmur, and level on typing and
music, for about an eighth of the CPU time. RNNoise's current model makes the
pauses quieter still, by some 10 dB with typing, clatter and music. On the
steady noise of the benchmark, Quell's statistical model scores nearly as well
as its network, at half the delay. With the same limit of 24 dB on how far
noise is turned down, the network's speech scores highest there by all three
measures.

Listening quality as PESQ predicts it, from 1 to 4.6:

|                            | VoiceBank-DEMAND | Typing   | Everyday sounds | Music    | Murmur   |
| -------------------------- | ---------------- | -------- | --------------- | -------- | -------- |
| Noisy input                | 1.97             | 1.31     | 1.73            | 1.69     | 1.35     |
| RNNoise, original model    | 2.31             | 1.57     | 1.91            | 1.77     | 1.41     |
| RNNoise, 2024 model        | 2.14             | **2.25** | 2.32            | **2.17** | 1.42     |
| Quell, statistical         | 2.35             | 1.28     | 1.69            | 1.72     | 1.37     |
| Quell, neural              | 2.40             | 2.23     | **2.39**        | 2.16     | 1.49     |
| Quell, neural, 24 dB limit | **2.57**         | 1.86     | 2.21            | 2.02     | **1.52** |

Speech against everything else that is left, SI-SDR in dB:

|                            | VoiceBank-DEMAND | Typing   | Everyday sounds | Music    | Murmur  |
| -------------------------- | ---------------- | -------- | --------------- | -------- | ------- |
| Noisy input                | 8.4              | 9.8      | 10.2            | 7.8      | 4.8     |
| RNNoise, original model    | 13.1             | 11.5     | 10.9            | 7.8      | 4.2     |
| RNNoise, 2024 model        | 12.3             | 12.5     | 12.5            | 10.5     | -0.3    |
| Quell, statistical         | 16.0             | 9.8      | 10.4            | 8.1      | 4.4     |
| Quell, neural              | 16.1             | 16.0     | 15.7            | **12.5** | 4.9     |
| Quell, neural, 24 dB limit | **16.3**         | **16.1** | **15.8**        | **12.5** | **5.3** |

Intelligibility, STOI from 0 to 1:

|                            | VoiceBank-DEMAND | Typing    | Everyday sounds | Music     | Murmur    |
| -------------------------- | ---------------- | --------- | --------------- | --------- | --------- |
| Noisy input                | 0.921            | 0.785     | 0.850           | 0.855     | 0.739     |
| RNNoise, original model    | 0.919            | 0.817     | 0.855           | 0.827     | 0.723     |
| RNNoise, 2024 model        | 0.891            | 0.854     | 0.854           | 0.843     | 0.620     |
| Quell, statistical         | 0.905            | 0.777     | 0.837           | 0.847     | 0.718     |
| Quell, neural              | 0.910            | **0.867** | **0.887**       | 0.861     | 0.728     |
| Quell, neural, 24 dB limit | **0.922**        | 0.853     | 0.880           | **0.868** | **0.737** |

On the benchmark and in murmur the untouched input scores as high as anything:
going by these measures, taking the noise away there makes speech more pleasant
to listen to, not easier to understand.

By how many dB the pauses between words got quieter:

|                            | VoiceBank-DEMAND | Typing | Everyday sounds | Music  | Murmur |
| -------------------------- | ---------------- | ------ | --------------- | ------ | ------ |
| RNNoise, original model    | 28               | 19     | 14              | 8      | 1      |
| RNNoise, 2024 model        | **32**           | **36** | **33**          | **36** | 8      |
| Quell, statistical         | 17               | 3      | 3               | 2      | 3      |
| Quell, neural              | 31               | 26     | 22              | 27     | **11** |
| Quell, neural, 24 dB limit | 25               | 20     | 17              | 19     | 10     |

Speech that is clean already should come out as it went in. That is not quite
so for any of them: on 69 clean sentences of the common benchmark PESQ is 3.99
for RNNoise's original model, 3.09 for its 2024 model, 4.04 for Quell's
statistical model, and 3.86 for its network or 4.13 with the 24 dB limit.

That limit (`--attenuation 24`, or `attenuation_db=24` in a request) is the one
the statistical model has by default. It leaves the faintest sounds in place,
which is kinder to speech where there is little noise, but typing and music
stay audible in the background. The network's own default of 60 dB is meant for
noisy callers; for quiet ones the lower limit is the better choice.

Speech that sets in after a pause begins softly. After ten seconds in a quiet
room (white or pink noise at -60 dBFS) the first tenth of a second comes out 6
to 7 dB quieter with Quell's network, 6 to 9 dB with RNNoise's 2024 model, and
1 to 3 dB with the other two. Over the first second as a whole hardly anything
is missing with any.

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
- A sound that is close to a voice, singing for example, may be kept or chopped
  up.
- Both models need a moment to settle in a live stream: if someone is already
  talking when it begins, their first syllable or two can come out too quiet.
  With a file this hardly happens, because the opening is listened to first.
- The statistical model takes any sound that holds steady for two or three
  seconds for noise, a held note or a dial tone included.
- The sample rate must be a multiple of 100 Hz from 8 to 192 kHz. 11.025 and
  22.05 kHz are not; resample those first.
- Output is not identical bit for bit on every processor. With the neural
  model, x86 machines with AVX-512, with AVX2 and with neither differ as well:
  in 16-bit output by one step in a few samples of 10,000, in float output by
  less than a millionth of full scale.
- Processing a frame needs up to 64 KiB of stack in an optimised build. Built
  without optimisation it needs about 700 KiB, so a crate that depends on
  `quell` should set `[profile.dev.package.quell] opt-level = 3`.

## Roadmap

- Removing other voices near the speaker, which needs a network that knows
  whose voice to keep.
- More training: the shipped weights come from about four hours of a four-core
  CPU.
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
example above, and a comparison of the network with what PyTorch computes. Two
more configurations are worth running after touching the SIMD code: the
fallback without intrinsics, and ARM under emulation.

```bash
RUSTFLAGS="--cfg quell_scalar" cargo test -p quell
```

```bash
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUNNER="qemu-aarch64 -L /usr/aarch64-linux-gnu" cargo test -p quell --target aarch64-unknown-linux-gnu
```

| Path                  | What it is                                      |
| --------------------- | ----------------------------------------------- |
| `crates/quell`        | The engine: FFT, both models, streams, WAV, PCM |
| `crates/quell-cli`    | The `quell` command                             |
| `crates/quell-server` | `quelld` and `quell-loadtest`                   |
| `crates/quell-ffi`    | The C interface                                 |
| `training`            | How the network was trained, in Python and C    |
| `examples`            | A WebSocket client                              |

## License

[MIT](LICENSE), for the code and the trained weights alike. The recordings that
the weights were trained on are not part of this repository and keep their own
terms, which [`training/`](training/README.md) lists; some are share-alike. The
two short clips in the tests are in the public domain.
