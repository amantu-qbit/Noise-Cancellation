# quelld

A server that takes noise and echo out of live calls and recordings: one
program of 2.6 MB without anything to install next to it.

```bash
docker run --rm -p 8080:8080 ghcr.io/amantu-qbit/quelld
```

- **Live**, over WebSocket: `/v1/stream` takes sound in messages of any size
  and sends it back clean.
- **Recordings**, over HTTP: `/v1/denoise` takes a WAV file and returns one.
- **In operation**: `/healthz`, `/metrics` in the format of Prometheus, limits
  for everything, API keys, and an orderly end on SIGTERM.

```bash
curl --data-binary @meeting.wav http://127.0.0.1:8080/v1/denoise -o clean.wav
```

`quell-loadtest`, in the same crate, opens as many live streams as you ask for
and reports how long the answers took.

[Guide to the server](../../docs/server.md) ·
[Performance](../../docs/performance.md#the-server)
