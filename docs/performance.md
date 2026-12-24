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
| neural      | 8 kHz    | 19 µs             | 44 µs           | 490×                 | 19 KiB            |
| neural      | 16 kHz   | 20 µs             | 49 µs           | 460×                 | 20 KiB            |
| neural      | 44.1 kHz | 23 µs             | 45 µs           | 410×                 | 24 KiB            |
| neural      | 48 kHz   | 24 µs             | 53 µs           | 390×                 | 25 KiB            |
| statistical | 8 kHz    | 2.6 µs            | 4.2 µs          | 3,700×               | 3 KiB             |
| statistical | 16 kHz   | 4.2 µs            | 10 µs           | 2,200×               | 6 KiB             |
| statistical | 44.1 kHz | 10 µs             | 32 µs           | 870×                 | 18 KiB            |
| statistical | 48 kHz   | 13 µs             | 36 µs           | 710×                 | 19 KiB            |

The work hardly depends on what is heard. In digital silence the network rests.

## With an echo

The same with `--echo`: a loudspeaker plays all the time, and its echo is taken
out.

| Model       | Rate     | Per frame, median | 99th percentile | Speed over real time | Memory per stream |
| ----------- | -------- | ----------------- | --------------- | -------------------- | ----------------- |
| neural      | 8 kHz    | 30 µs             | 63 µs           | 320×                 | 230 KiB           |
| neural      | 16 kHz   | 35 µs             | 66 µs           | 270×                 | 230 KiB           |
| neural      | 44.1 kHz | 53 µs             | 106 µs          | 180×                 | 238 KiB           |
| neural      | 48 kHz   | 45 µs             | 78 µs           | 220×                 | 238 KiB           |
| statistical | 8 kHz    | 14 µs             | 39 µs           | 660×                 | 213 KiB           |
| statistical | 16 kHz   | 18 µs             | 42 µs           | 520×                 | 217 KiB           |
| statistical | 44.1 kHz | 32 µs             | 66 µs           | 290×                 | 231 KiB           |
| statistical | 48 kHz   | 36 µs             | 90 µs           | 250×                 | 232 KiB           |

While the loudspeaker is silent, the canceller does hardly anything, so in a
real call, where the other side talks about half the time, it costs about half
of that.

For comparison, on the same machine at 16 kHz: WebRTC's AEC3 takes 62 µs per
frame, or 68 µs with its noise suppression, and SpeexDSP 42 µs, or 21 µs when
it is built for the processor at hand. None of these include a network that
removes noise. At 48 kHz it is 82 µs, 93 µs, 123 µs and 75 µs.

## Many streams

With 1,000 streams on a thread taking turns, as in a media server, each frame
finds its state out of the cache and costs a little more: 22 µs at 8 kHz, 24 µs
at 16 kHz and 29 µs at 48 kHz. Four threads carried 1,400 seconds of 16 kHz
audio per second with the neural model and 5,600 with the statistical one.

## The server

`quell-loadtest` against `quelld --max-streams 5000` on the same machine, so
both share the four cores. Mono 16-bit streams, one 20 ms message at a time as
in a call, for 10 seconds. The round trip goes from sending a message to having
its audio back; the delay of the engine comes on top.

| Model             | Streams         | Server CPU | Round trip: median | 99 %    | 99.9 %  | Server memory |
| ----------------- | --------------- | ---------- | ------------------ | ------- | ------- | ------------- |
| neural            | 100 at 16 kHz   | 0.57 cores | 0.39 ms            | 1.25 ms | 2.75 ms | 9 MiB         |
| neural            | 500 at 16 kHz   | 2.01 cores | 1.41 ms            | 6.53 ms | 10 ms   | 22 MiB        |
| neural            | 750 at 16 kHz   | 2.58 cores | 7.81 ms            | 80 ms   | 168 ms  | 36 MiB        |
| neural            | 1,000 at 16 kHz | 2.80 cores | 48 ms              | 336 ms  | 492 ms  | 54 MiB        |
| neural            | 1,000 at 8 kHz  | 2.75 cores | 28 ms              | 221 ms  | 311 ms  | 44 MiB        |
| neural            | 300 at 48 kHz   | 1.40 cores | 0.73 ms            | 2.37 ms | 7.81 ms | 19 MiB        |
| statistical       | 1,000 at 16 kHz | 1.32 cores | 1.25 ms            | 6.27 ms | 10 ms   | 23 MiB        |
| statistical       | 300 at 48 kHz   | 0.86 cores | 0.49 ms            | 1.34 ms | 3.97 ms | 16 MiB        |
| neural, echo      | 300 at 16 kHz   | 2.02 cores | 1.05 ms            | 3.90 ms | 7.55 ms | 79 MiB        |
| neural, echo      | 200 at 48 kHz   | 1.82 cores | 0.93 ms            | 2.69 ms | 4.48 ms | 60 MiB        |
| statistical, echo | 500 at 16 kHz   | 2.09 cores | 1.34 ms            | 6.01 ms | 9.47 ms | 120 MiB       |

Up to 500 neural streams at 16 kHz, messages are usually back within two
milliseconds, and nearly always within ten. At 750 the four cores, which also
have to run the load generator, begin to fall behind, and at 1,000 messages
queue: that is too many for this machine. An echo in every stream, with the
loudspeaker playing all the time, costs about as much again as the stream
itself.

With a better voice switched on (`--voice`), a frame takes about 1 µs more.

## Other processors

The network gains from wide registers: a 16 kHz frame takes 20 µs with AVX-512,
25 µs with AVX2 and 64 µs with SSE2. On ARM it uses NEON. We have no figures
from ARM yet.

## Why it takes so little

That has a [chapter of its own](how-it-works.md#why-it-takes-so-little).
