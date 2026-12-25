# Performance

What Quell costs, and how that was measured. Everything here can be repeated
with `quell bench` and `quell-loadtest`, which come with it.

One machine did all of it: a virtual server with 4 cores of an Intel Xeon at
2.1 GHz with AVX-512, running Linux. It is shared with others, and repeated
runs of the same program differed by 20 % as a rule and by 73 % at worst, and
the slowest answers of a server near its limit by several times. Each figure of
the engine is the median of three or five runs, each of the server that of
three.

## One stream

One stream on one core, `quell bench --model <model> --rate <Hz> --seconds 30`.
A frame is 10 ms of sound:

| Model       | Rate     | Per frame, median | 99th percentile | Speed over real time | Memory per stream |
| ----------- | -------- | ----------------- | --------------- | -------------------- | ----------------- |
| neural      | 8 kHz    | 28 µs             | 64 µs           | 340×                 | 35 KiB            |
| neural      | 16 kHz   | 28 µs             | 56 µs           | 340×                 | 36 KiB            |
| neural      | 44.1 kHz | 32 µs             | 69 µs           | 300×                 | 40 KiB            |
| neural      | 48 kHz   | 32 µs             | 69 µs           | 290×                 | 41 KiB            |
| statistical | 8 kHz    | 1.9 µs            | 3.1 µs          | 4,600×               | 3 KiB             |
| statistical | 16 kHz   | 3.5 µs            | 5.2 µs          | 2,600×               | 6 KiB             |
| statistical | 44.1 kHz | 9.0 µs            | 14 µs           | 1,050×               | 18 KiB            |
| statistical | 48 kHz   | 9.9 µs            | 27 µs           | 960×                 | 19 KiB            |

The network of version 0.3.0, half as deep, took 16 µs at 16 kHz and 20 µs at
48 kHz on the same day, and 16 KiB less memory. The work hardly depends on what
is heard. In digital silence the network rests.

## With an echo

The same with `--echo`: a loudspeaker plays all the time, and its echo is taken
out.

| Model       | Rate     | Per frame, median | 99th percentile | Speed over real time | Memory per stream |
| ----------- | -------- | ----------------- | --------------- | -------------------- | ----------------- |
| neural      | 8 kHz    | 37 µs             | 65 µs           | 270×                 | 246 KiB           |
| neural      | 16 kHz   | 41 µs             | 80 µs           | 240×                 | 246 KiB           |
| neural      | 44.1 kHz | 49 µs             | 110 µs          | 190×                 | 254 KiB           |
| neural      | 48 kHz   | 49 µs             | 92 µs           | 200×                 | 254 KiB           |
| statistical | 8 kHz    | 11 µs             | 29 µs           | 910×                 | 213 KiB           |
| statistical | 16 kHz   | 16 µs             | 36 µs           | 610×                 | 217 KiB           |
| statistical | 44.1 kHz | 26 µs             | 46 µs           | 380×                 | 231 KiB           |
| statistical | 48 kHz   | 27 µs             | 52 µs           | 360×                 | 232 KiB           |

While the loudspeaker is silent, the canceller does hardly anything, so in a
real call, where the other side talks about half the time, it costs about half
of that.

For comparison, on the same machine at 16 kHz: WebRTC's AEC3 takes 62 µs per
frame, or 68 µs with its noise suppression, and SpeexDSP 42 µs, or 21 µs when
it is built for the processor at hand. None of these include a network that
removes noise. At 48 kHz it is 82 µs, 93 µs, 123 µs and 75 µs. They were
measured on another day, when the machine was about a fifth slower.

## Many streams

With 1,000 streams on a thread taking turns, as in a media server, each frame
finds its state out of the cache and costs a little more: 33 µs at 8 kHz, 34 µs
at 16 kHz and 38 µs at 48 kHz. Four threads carried 730 seconds of 16 kHz audio
per second with the neural model and 6,900 with the statistical one.

## The server

`quell-loadtest` against `quelld --max-streams 5000` on the same machine, so
both share the four cores. Mono 16-bit streams, one 20 ms message at a time as
in a call, for 10 seconds. The round trip goes from sending a message to having
its audio back; the delay of the engine comes on top.

| Model             | Streams         | Server CPU | Round trip: median | 99 %    | 99.9 %  | Server memory |
| ----------------- | --------------- | ---------- | ------------------ | ------- | ------- | ------------- |
| neural            | 100 at 16 kHz   | 0.65 cores | 0.38 ms            | 0.85 ms | 1.22 ms | 11 MiB        |
| neural            | 500 at 16 kHz   | 2.69 cores | 1.85 ms            | 66 ms   | 100 ms  | 34 MiB        |
| neural            | 750 at 16 kHz   | 3.08 cores | 12 ms              | 524 ms  | 803 ms  | 52 MiB        |
| neural            | 1,000 at 16 kHz | 3.10 cores | 1.1 s              | 3.9 s   | 4.7 s   | 69 MiB        |
| neural            | 1,000 at 8 kHz  | 3.07 cores | 1.4 s              | 4.8 s   | 5.2 s   | 65 MiB        |
| neural            | 300 at 48 kHz   | 1.47 cores | 0.69 ms            | 1.73 ms | 7.81 ms | 25 MiB        |
| statistical       | 1,000 at 16 kHz | 1.16 cores | 0.73 ms            | 3.84 ms | 6.40 ms | 25 MiB        |
| statistical       | 300 at 48 kHz   | 0.79 cores | 0.39 ms            | 1.01 ms | 2.69 ms | 17 MiB        |
| neural, echo      | 300 at 16 kHz   | 1.98 cores | 0.88 ms            | 2.50 ms | 8.96 ms | 84 MiB        |
| neural, echo      | 200 at 48 kHz   | 1.75 cores | 0.72 ms            | 1.85 ms | 2.69 ms | 64 MiB        |
| statistical, echo | 500 at 16 kHz   | 1.84 cores | 0.88 ms            | 2.81 ms | 5.50 ms | 120 MiB       |

Up to 300 neural streams, messages are usually back within a millisecond, and
nearly always within ten. At 500 the four cores, which also have to run the load
generator, begin to fall behind, and from 750 on messages queue: that is too
many for this machine. That is why the server accepts 130 streams per worker
thread unless told otherwise. An echo in every stream, with the loudspeaker
playing all the time, costs about half as much again as the stream itself.

With a better voice switched on (`--voice`), a frame takes about 1 µs more.

## Other processors

The network gains from wide registers: a 16 kHz frame takes 28 µs with AVX-512,
39 µs with AVX2 and 103 µs with SSE2. On ARM it uses NEON. We have no figures
from ARM yet.

## Why it takes so little

That has a [chapter of its own](how-it-works.md#why-it-takes-so-little).
