# Quell

Real-time noise cancellation in Rust, built to be cheap to run on a server.

- **Engine** (`crates/quell`): a library with no dependencies that removes
  background noise from speech 10 ms at a time, with 10 ms of delay.
- **Server** (`quelld`): cleans live audio over WebSocket and whole recordings
  over HTTP. One 1.5 MB binary that idles at about 4 MiB of memory.
- **Command line** (`quell`): cleans files and pipes, benchmarks the machine it
  runs on, and scores results.
- **C library** (`crates/quell-ffi`): the engine behind fourteen C functions.

What a stream costs, measured on a 4-core 2.3 GHz cloud VM:

|                                            | 8 kHz   | 16 kHz  | 48 kHz   |
| ------------------------------------------ | ------- | ------- | -------- |
| CPU time per 10 ms frame                   | 1.9 µs  | 3.4 µs  | 9.5 µs   |
| Live streams per core at full load, engine | ~4,400  | ~2,400  | ~850     |
| Memory per stream                          | 3.2 KiB | 6.3 KiB | 18.8 KiB |

Through the server, WebSocket and TCP included, 1,000 live 16 kHz streams took
1.2 cores and 23 MiB, and audio came back within 3.5 ms 99 % of the time. See
[Performance](#performance) for how these were measured.

## What it removes, and what it does not

Quell is meant as a self-hosted alternative to Krisp. It is not yet a match for
it, and the difference is specific.

Quell estimates the noise in each frequency band and turns down what is not
speech. That is why it is this cheap, and it decides what it is good at:

- **Steady noise goes.** Fans, air conditioning, road and engine noise, hiss
  and hum came out 17 to 33 dB quieter in the pauses between words, and the
  speech 5 to 16 dB cleaner (SI-SDR), in the tests under [Quality](#quality).
- **Noise that changes as fast as speech stays.** Keyboard clicks, music and
  other people talking pass through almost untouched.

Removing that second kind is what Krisp is known for, and it does it with
neural networks. Quell has none yet; adding one is the next step
([Roadmap](#roadmap)). Krisp itself is proprietary and was not run here, so
nothing below is a measured comparison with it.

What Quell offers today: a thousandth of a core or less per 16 kHz stream in
the engine, about twice that through the server, 10 ms of delay, no model files, no GPU, and code you can read and run yourself.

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
| `format`         | `s16le`  | `s16le` or `f32le`                                       |
| `attenuation_db` | `24`     | Most that noise is turned down, 0 to 100                 |
| `high_pass`      | `true`   | Cut rumble below 50 Hz                                   |
| `vad`            | `0`      | Send a speech-probability event per this many ms of audio |
| `api_key`        |          | For clients that cannot set headers                      |

Send raw PCM in binary messages of any size. Cleaned PCM comes back in binary
messages, 10 ms behind: a message of whole 10 ms frames is answered at once
with a message of the same size. Text messages are JSON.

| From the server                                               | When                        |
| ------------------------------------------------------------- | --------------------------- |
| `{"type":"ready","sample_rate":16000,"frame_samples":160,…}`  | The stream is open          |
| `{"type":"vad","time":1.0,"speech_probability":0.98}`         | Per `vad` ms of audio       |
| `{"type":"configured"}`, `{"type":"reset"}`                   | A request below was applied |
| `{"type":"finished","frames_in":…,"frames_out":…}`            | After `finish`, then closes |
| `{"type":"error","code":"…","message":"…"}`                   | A text message was refused  |

| To the server                             | Effect                                     |
| ----------------------------------------- | ------------------------------------------ |
| `{"type":"configure","attenuation_db":12}` | Change the limit while running            |
| `{"type":"reset"}`                        | Forget the stream so far                   |
| `{"type":"finish"}`                       | Flush the last 10 ms and close             |

[`examples/ws_client.py`](examples/ws_client.py) is a complete client in
Python.

### Recordings: `POST /v1/denoise`

The body is a WAV file, or raw PCM with `sample_rate`, `channels` and `format`
in the query. The reply has the same sample rate, channels and duration, in
the same sample format where that can be written (8-bit, A-law and mu-law
come back as 16-bit PCM, 64-bit float as 32-bit float). It is produced while
the upload is still arriving, so memory does not grow with the length of the
recording. `attenuation_db` and `high_pass` work as above.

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
| `GET /v1/info` | Version, instruction set and limits                            |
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

`Denoiser` takes exact 10 ms frames and never allocates, locks or makes a
system call while processing, so it can run on a real-time audio thread.
`StreamDenoiser` takes chunks of any size, and `MultiChannelDenoiser` takes
interleaved channels. The crate is not on crates.io; depend on it by path or
git.

## Using the engine from C

```bash
cargo build --release -p quell-ffi
```

That builds `libquell_ffi.so` (470 KB) and `libquell_ffi.a` in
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
Intel Xeon at 2.3 GHz (AVX2 in use), Linux 6.18, Rust 1.97. It is a
shared cloud VM, and repeated runs of the same build differed by up to 40 %
when the host was busy; the figures are from quiet runs.

### Engine

`quell bench --rate <Hz> --seconds 60`, one stream on one core:

| Rate     | Per frame, median | 99th percentile | Speed over real time | Memory per stream |
| -------- | ----------------- | --------------- | -------------------- | ----------------- |
| 8 kHz    | 1.9 µs            | 2.9 µs          | 4,800×               | 3.2 KiB           |
| 16 kHz   | 3.4 µs            | 4.8 µs          | 2,750×               | 6.3 KiB           |
| 44.1 kHz | 8.9 µs            | 24 µs           | 1,000×               | 17.5 KiB          |
| 48 kHz   | 9.5 µs            | 24 µs           | 1,000×               | 18.8 KiB          |

The work per frame hardly depends on the audio (input too faint to be
represented normally, below -300 dB, is treated as silence so that it cannot
slow the arithmetic down). The tail is about 15 µs
above the median at every rate, which points at the machine interrupting a
frame rather than at the engine; a longer frame is simply hit more often.

With 1,000 streams on a thread taking turns, as in a media server, each frame
finds its state out of the cache and costs a little more: 2.2 µs at 8 kHz,
4.0 µs at 16 kHz and 11.5 µs at 48 kHz, which is where the streams per core
at the top come from. Four threads carried 7,750 seconds of 16 kHz audio per
second.

On a CPU without AVX2 the engine falls back to SSE2 code, measured at 5.1 µs
per 16 kHz frame. On ARM it uses NEON; that path passes the test suite under
emulation but has not been timed on hardware.

### Server

`quell-loadtest` against `quelld` on the same VM, so the load generator
competes with the server for the four cores. Mono 16-bit streams, one 20 ms
message at a time, 20 seconds each. Round trip is the time from sending a
message to having its audio back; the 10 ms delay of the engine comes on top.

| Streams         | Server CPU | Round trip: median | 99 %    | 99.9 %  | Server memory |
| --------------- | ---------- | ------------------ | ------- | ------- | ------------- |
| 100 at 16 kHz   | 0.19 cores | 0.14 ms            | 0.53 ms | 1.98 ms | 5.9 MiB       |
| 500 at 16 kHz   | 0.67 cores | 0.37 ms            | 1.05 ms | 1.73 ms | 13.3 MiB      |
| 1,000 at 16 kHz | 1.19 cores | 0.75 ms            | 3.46 ms | 5.12 ms | 22.6 MiB      |
| 1,000 at 8 kHz  | 0.92 cores | 0.61 ms            | 2.50 ms | 3.97 ms |               |
| 300 at 48 kHz   | 0.76 cores | 0.38 ms            | 1.25 ms | 2.24 ms |               |

At 16 kHz a stream costs the server about 22 KiB and 0.12 to 0.19 % of a core
(0.25 % at 48 kHz), more than
half of it WebSocket and TCP work rather than noise suppression. At 2,000
streams the server used 1.9 cores, but the load generator could no longer keep
time on the cores that were left (a hundredth of its own sends went out 39 ms
late or worse), so that run says nothing about latency.

### How it gets there

- The 20 ms window gives transforms of 160 to 960 points, none a power of two.
  The FFT is written for exactly these: four interleaved sub-transforms run
  side by side in the four lanes of a vector register, with dedicated passes
  for the radices 2, 3, 4, 5 and 7.
- The frame pipeline is compiled twice, once for SSE2 or NEON and once for
  AVX2, and the faster one the CPU supports is picked at start.
- Up to 48 kHz a stream owns two small allocations, its 20 ms of history and
  its noise statistics. Everything else a frame needs is scratch memory on
  the stack, shared by every stream on a thread and always in the cache.
- Logarithms and exponentials are polynomial approximations that vectorise.
- No allocation, lock or system call happens while a frame is processed.

## Quality

The test set is synthetic, because the usual speech and noise corpora could
not be downloaded where this was built: eight text-to-speech voices and nine
generated noises at 16 kHz, mixed at 0, 5, 10 and 20 dB, 288 recordings in
all. Treat the numbers as a guide to what kind of noise is removed, not as
what real recordings will score.

Quell ran as a live stream would, with nothing known in advance. PESQ
(wide-band) and SI-SDR are averages; "pauses" is how much quieter the noise
is between words.

| Noise           | SI-SDR in → out   | PESQ in → out | Quieter in pauses |
| --------------- | ----------------- | ------------- | ----------------- |
| White           | 7.3 → 13.5 dB     | 1.11 → 1.56   | 17.1 dB           |
| Pink            | 7.3 → 12.4 dB     | 1.25 → 1.75   | 20.4 dB           |
| Brown           | 5.8 → 22.3 dB     | 4.02 → 3.87   | 31.4 dB           |
| Fan with hum    | 7.7 → 13.4 dB     | 1.20 → 1.75   | 19.7 dB           |
| Car             | 5.9 → 22.0 dB     | 3.00 → 3.42   | 33.3 dB           |
| Street          | 7.7 → 9.7 dB      | 1.28 → 1.67   | 17.6 dB           |
| Babble          | 7.5 → 7.2 dB      | 1.34 → 1.42   | 6.3 dB            |
| Keyboard        | 7.3 → 7.4 dB      | 1.18 → 1.17   | 0.4 dB            |
| Music           | 7.4 → 7.4 dB      | 1.40 → 1.42   | 0.8 dB            |
| **All**         | **7.1 → 12.8 dB** | **1.75 → 2.00** | **16.3 dB**     |

Two things the averages hide. Intelligibility as STOI measures it did not
improve: 0.901 before, 0.889 after. That is usual for this kind of
suppressor, which makes speech more pleasant to listen to rather than easier
to understand. And clean speech is left nearly alone: with no noise at all,
the output matched the input to 23 to 32 dB SI-SDR.

For a sense of what a neural suppressor adds, RNNoise, a small open-source
recurrent network, was run on the same files (as shipped in the `pyrnnoise`
0.4.6 package, at 48 kHz with resampling). It made keyboard noise 31 dB
quieter with PESQ 1.94 and music 20 dB quieter, where Quell did nothing. On
steady noise it removed more, 26 to 39 dB, but scored lower than Quell on
SI-SDR because it distorted the synthetic voices: on a clean recording of one
of them it reached only 15 dB. This test set is probably unfair to a model
trained on human speech, so read it as a picture of what Quell lacks, not as
a ranking. That build took about 0.5 ms per 10 ms frame on this machine,
against 0.01 ms for Quell at the same rate. Whether the package holds an
optimised build is not known, so take the ratio as an order of magnitude.

To score a recording of your own against its clean original:

```bash
target/release/quell eval --clean clean.wav --noisy noisy.wav
```

## Limitations

- Keyboard, music, voices and other fast-changing noise are not removed.
- A sound that holds steady for two or three seconds is taken for noise and
  faded out, a held note or a dial tone included.
- A live stream assumes it opens with noise alone. If someone is already
  talking, their first syllable or two can come out too quiet. Files and
  uploads avoid this by learning the noise from their opening seconds first.
- The sample rate must be a multiple of 100 Hz from 8 to 192 kHz. 11.025 and
  22.05 kHz are not; resample those first.
- The high-pass cuts rumble but takes only about 16 dB off a constant offset.
- Output is not guaranteed to be identical bit for bit across CPU
  architectures.
- Processing a frame needs up to 32 KiB of stack in an optimised build. Built
  without optimisation it needs about 300 KiB, so a crate that depends on
  `quell` should set `[profile.dev.package.quell] opt-level = 3`.

## Roadmap

The step that would close the gap to Krisp is a small neural suppressor
running after the statistical stage, with its own inference code so that the
server keeps its size and has no runtime dependency. It needs real speech and
noise recordings to train on, which were not reachable where this was built;
no model has been trained, and none is shipped.

Smaller items: an AVX-512 variant of the frame pipeline, timing on ARM
hardware, and a proper DC remover.

## Development

```bash
cargo test --workspace
```

```bash
cargo clippy --workspace --all-targets
```

The tests include the server end to end over real sockets, a check that
processing never allocates, a C program built against the header, and the
Rust example above. Two more configurations are worth running after touching
the SIMD code: the fallback without intrinsics, and ARM under emulation.

```bash
RUSTFLAGS="--cfg quell_scalar" cargo test -p quell
```

```bash
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUNNER="qemu-aarch64 -L /usr/aarch64-linux-gnu" cargo test -p quell --target aarch64-unknown-linux-gnu
```

| Path                  | What it is                                              |
| --------------------- | ------------------------------------------------------- |
| `crates/quell`        | The engine: FFT, STFT, noise tracking, gains, WAV, PCM  |
| `crates/quell-cli`    | The `quell` command                                     |
| `crates/quell-server` | `quelld` and `quell-loadtest`                           |
| `crates/quell-ffi`    | The C interface                                         |
| `examples`            | A WebSocket client                                      |

## License

No license has been chosen yet, so for now all rights are reserved. Pick one
before anyone else is meant to use or contribute to this.
