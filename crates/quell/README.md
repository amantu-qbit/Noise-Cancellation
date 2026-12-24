# quell

Takes noise and echo out of speech, 10 ms at a time, in a few microseconds. A
library without dependencies: the network is compiled in, and there are no
model files, no GPU and nothing to start.

```rust
use quell::{Config, Denoiser};

let mut denoiser = Denoiser::new(Config::new(48_000)).unwrap();
let input = vec![0.0f32; denoiser.frame_size()]; // 10 ms from the microphone
let mut output = vec![0.0f32; denoiser.frame_size()];
denoiser.process_frame(&input, &mut output);
```

- Any sample rate from 8 to 192 kHz that is a multiple of 100 Hz
- Takes 20 µs for 10 ms of sound at 16 kHz and 24 µs at 48 kHz, on one core at
  2.1 GHz
- 20 ms of delay, or 10 ms with the model that removes steady noise only
- Echo cancellation: tell it with `play` what the loudspeaker plays
- Never allocates, locks or calls the system while sound goes through
- One program for AVX-512, AVX2 and SSE2; NEON on ARM

[Guide to the library](../../docs/library.md) · [How it
works](../../docs/how-it-works.md) · [Quality](../../docs/quality.md) ·
[Performance](../../docs/performance.md)
