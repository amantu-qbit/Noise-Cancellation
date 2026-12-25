# The server

`quelld` cleans live audio over WebSocket and whole recordings over HTTP. It is
one program of 2.6 MB with everything inside: no GPU, no model files, no
runtime. On the machine of [these measurements](performance.md), 500 live
streams at 16 kHz took 2.0 cores and 22 MiB.

```bash
quelld --listen 127.0.0.1:8080
```

```bash
curl --data-binary @meeting.wav http://127.0.0.1:8080/v1/denoise -o clean.wav
```

It takes its settings from flags or `QUELL_*` environment variables; `quelld
--help` lists them. Without an API key configured it is open to anyone who can
reach it.

## Live audio: `GET /v1/stream` (WebSocket)

```text
ws://host:8080/v1/stream?sample_rate=16000
```

| Parameter | Default | Meaning |
| --- | --- | --- |
| `sample_rate` | required | Any multiple of 100 Hz from 8000 to 192000 |
| `channels` | `1` | Interleaved channels, each cleaned on its own |
| `echo` | `false` | The last channel is what a loudspeaker plays: its echo is taken out of the others, and the reply has one channel less |
| `format` | `s16le` | `s16le` or `f32le`, or `mulaw` or `alaw` as telephone lines carry it |
| `model` | `neural` | `neural` or `statistical` |
| `attenuation_db` | `60` | Most that noise is turned down, 0 to 100; with the statistical model the default is 24 |
| `voice` | `false` | Even out the tone and the loudness of the voice |
| `only_near` | `false` | Silent while nothing but voices much softer than the one at the microphone can be heard |
| `high_pass` | `true` | Cut rumble below 50 Hz |
| `vad` | `0` | Send a speech-probability event per this many ms of audio, at least 10 |
| `api_key` |  | For clients that cannot set headers |

Send raw audio in binary messages of any size up to 1 MiB
(`--max-message-bytes`). Cleaned audio comes back in the same format, 20 ms
behind (10 ms with the statistical model): a message of whole 10 ms frames is
answered at once with a message of the same size. A telephone call goes through
as it is with `sample_rate=8000&format=mulaw`. Text messages are JSON.

| From the server | When |
| --- | --- |
| `{"type":"ready","sample_rate":16000,"model":"neural",…}` | The stream is open |
| `{"type":"vad","time":1.0,"speech_probability":0.98}` | Per `vad` ms of audio |
| `{"type":"echo","ahead_ms":10}` | The echo comes before its sound: hold the microphone back by that much more |
| `{"type":"configured"}`, `{"type":"reset"}` | A request below was applied |
| `{"type":"finished","frames_in":…,"frames_out":…}` | After `finish`, then closes |
| `{"type":"error","code":"…","message":"…"}` | A text message was refused |

| To the server                              | Effect                               |
| ------------------------------------------ | ------------------------------------ |
| `{"type":"configure","attenuation_db":12}` | Change the limit while running       |
| `{"type":"reset"}`                         | Forget the stream so far             |
| `{"type":"finish"}`                        | Flush what is still inside and close |

[`examples/ws_client.py`](../examples/ws_client.py) is a complete client in
Python.

### With an echo

A server in the middle of a call can take the echo out for people whose own
device does not. It has both directions of the call at hand: send what a
caller's microphone picks up as the first channel, what you are sending to that
caller's loudspeaker as the second one, and add `echo=true`:

```text
ws://host:8080/v1/stream?sample_rate=16000&channels=2&echo=true
```

The echo may come back up to 1.2 seconds after the sound went out, which covers
a mobile network and a Bluetooth headset together. Quell finds the delay by
itself and follows when it changes. The memory for a stream with an echo is
about 260 KiB.

## Recordings: `POST /v1/denoise`

The body is a WAV file, or raw PCM with `sample_rate`, `channels` and `format`
in the query. The reply has the same sample rate, channels and duration. Raw
PCM comes back in the format it was sent in, and a WAV file in its own where
that can be written (8-bit, A-law and mu-law files come back as 16-bit PCM,
64-bit float as 32-bit float). `model`, `attenuation_db`, `voice`, `only_near`,
`high_pass` and `echo` work as above.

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

## The rest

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
[Performance](performance.md): raise `--max-streams` to use that. Lower it if
streams have several channels or an echo to take out, which costs about as much
as two streams without one. On SIGTERM the server stops accepting, lets
requests finish for `--shutdown-grace` seconds and closes streams with code
1001.

## Docker

Every release has an image for x86-64 and ARM machines:

```bash
docker run --rm -p 8080:8080 ghcr.io/amantu-qbit/quelld
```

To build it yourself:

```bash
docker build -t quelld .
```

The image is distroless, 11 MB to download, and runs as a non-root user. With a
CPU limit (`--cpus 2`) the server starts that many threads and lowers its limit
on streams accordingly. The health check is `quelld --check`, which sees
environment variables only: to move the server to another address, set
`QUELL_LISTEN` with `-e` instead of passing `--listen`.

## Load testing

`quell-loadtest` opens live streams against a running server, paces them like
real calls, and reports round-trip times together with the server's CPU and
memory. `--echo` gives each of them a loudspeaker:

```bash
quell-loadtest --connections 500 --duration 20 127.0.0.1:8080
```
