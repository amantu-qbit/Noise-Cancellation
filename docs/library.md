# The library

The engine is a library without dependencies: the network is compiled in, and
nothing is loaded or started. It is written in Rust and has a C interface,
which most other languages can call.

- [From Rust](#from-rust)
- [From C, and from anything that can call
  C](#from-c-and-from-anything-that-can-call-c)
- [Echo](#echo)
- [On an audio thread](#on-an-audio-thread)

## From Rust

The crate is not on crates.io yet. Depend on it by git:

```toml
[dependencies]
quell = { git = "https://github.com/amantu-qbit/quell" }

# Without optimisation the engine is some fifty times slower.
[profile.dev.package.quell]
opt-level = 3
```

`Denoiser` cleans one voice, 10 ms at a time:

```rust
use quell::{Config, Denoiser};

let mut denoiser = Denoiser::new(Config::new(16_000)).unwrap();
let input = vec![0.0f32; denoiser.frame_size()]; // 10 ms
let mut output = vec![0.0f32; denoiser.frame_size()];
let info = denoiser.process_frame(&input, &mut output);
println!("speech probability {:.2}", info.speech_probability);
```

`StreamDenoiser` takes pieces of any size, and can line its output up with the
input, which is what a file wants:

```rust
use quell::{Alignment, Config, Model, StreamDenoiser};

let config = Config::new(48_000)
    .model(Model::Statistical)
    .attenuation_limit_db(18.0);
let mut stream = StreamDenoiser::new(config, Alignment::Aligned).unwrap();
let mut clean = Vec::new();
stream.process(&[0.0; 1000], &mut clean);
stream.finish(&mut clean);
assert_eq!(clean.len(), 1000);
```

`MultiChannelDenoiser` does the same for interleaved channels. Samples may be
`f32` from -1 to 1 or `i16`. The `wav` and `pcm` modules read and write the
usual formats, telephone ones included.

## From C, and from anything that can call C

```bash
cargo build --release -p quell-ffi
```

That builds `libquell_ffi.so` (1.6 MB), or the `.dylib` or `.dll` of your
system, and a static library, in `target/release`.
[`quell.h`](../crates/quell-ffi/include/quell.h) describes the functions.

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

## Echo

If a loudspeaker plays into the microphone, tell the denoiser before every
frame what it plays during that frame:

```rust
use quell::{Config, Denoiser};

let mut denoiser = Denoiser::new(Config::new(48_000).echo_cancellation(true)).unwrap();
let far_end = vec![0.0f32; denoiser.frame_size()]; // what the loudspeaker plays
let microphone = vec![0.0f32; denoiser.frame_size()];
let mut output = vec![0.0f32; denoiser.frame_size()];
denoiser.play(&far_end);
denoiser.process_frame(&microphone, &mut output);
```

```c
quell_set_echo_cancellation(denoiser, 1);       /* once */
quell_play(denoiser, far_end);                  /* before every frame */
quell_process(denoiser, microphone, output);
```

What to look after:

- The echo may reach the microphone up to 1.2 seconds after `play`, and Quell
  finds out when. Hand the sound over when you pass it on to be played, not
  later: nothing can be done about an echo that comes before its sound.
- If all you can do is record what the loudspeaker plays, the sound may well
  reach you after its echo. `FrameInfo::echo_ahead` tells you once by how many
  frames, up to 4 at a time and 5 in all. Hold the microphone back by that many
  more from then on. In C that is `quell_echo_ahead`. While people hear
  themselves, for example to check their microphone, take no notice of it.
- Both signals should run on the same clock. A drift of 100 millionths, which
  is a lot for two clocks, does no harm that we could measure.
- Mix several loudspeaker channels to one.
- A frame without a call of `play` counts as silence from the loudspeaker. When
  the loudspeaker is muted, pass silence.
- In headphones there is no echo, and as soon as Quell has noticed that, the
  voice is left alone. Until then others who talk at the same time cost it a
  few short pieces. That takes two or three seconds in which something is
  played, so if you know it already, say so with `Denoiser::expect_echo`:
  because the system speaks of headphones, or because `Denoiser::finds_echo`
  said so at the end of the last call with the same devices.
- An echo takes 210 KiB more memory, which is allocated when echo cancellation
  is switched on, not while audio runs.

## A better voice

`Config::voice_enhancement(true)`, or `quell_set_voice_enhancement(denoiser,
1)` in C, lets the denoiser learn how a voice comes through its microphone and
even that out: tone, loudness, a sharp s. It is meant for one person per
denoiser, takes about a twentieth more time and adds no delay.

It also keeps every sample below full scale. Without it, a voice that the
microphone has cut off can come out up to 3 dB above. If that is played by a
device, call `Denoiser::set_ceiling(true)`, and it is turned down for a moment
instead of being cut off again.

`Config::only_near(true)`, or `quell_set_only_near(denoiser, 1)`, holds back
others in the room while that person pauses, as far as they are well softer: 7
dB or more below the voice at every moment. It adds no delay either.

## On an audio thread

`Denoiser` never allocates, locks or makes a system call while it processes a
frame, so it may run where audio must never wait. A test holds it to that.

It needs up to 64 KiB of stack for a frame. Built without optimisation it needs
about 700 KiB, more than some audio threads have, which is another reason for
the profile setting above.

A denoiser belongs to one thread at a time; different ones are independent of
each other and share one copy of the weights.

Output is not identical bit for bit on every processor. x86 machines with
AVX-512, with AVX2 and with neither, and ARM ones, differ in 16-bit output by
one step in a few samples of 10,000, and in float output by less than a
millionth of full scale.
