# How it works

Sound comes in as samples and goes through three steps every 10 ms. The [echo
canceller](#the-echo) takes out what the loudspeaker played, if there is one. A
[model](#two-models) decides how much of every frequency is speech and turns
the rest down. What remains becomes samples again.

All of it is written in Rust for this project, without other libraries, and
runs on one CPU core for hundreds of calls at once.

## The frame

The last 20 ms of sound become a spectrum with one value per 50 Hz, a new one
every 10 ms. The two halves of neighbouring frames add up to the original, so
what is not touched comes out as it went in, 10 ms late.

At the usual sample rates, the window gives transforms of 160 to 960 points,
none a power of two. The transform is written for exactly these sizes: four
interleaved ones run side by side in the four lanes of a vector register, with
passes of their own for the factors 2, 3, 4, 5 and 7.

## Two models

| Model | Removes | Delay | Work for 10 ms at 16 kHz |
| --- | --- | --- | --- |
| `neural` (default) | Steady noise, typing, clatter, music; softens murmur | 20 ms | 20 µs |
| `statistical` | Steady noise only: fans, engines, hiss, hum | 10 ms | 4.2 µs |

**The statistical model** assumes that noise is what stays the same. It follows
the quietest level of every frequency over the last seconds, takes that for
noise, and works out how likely the rest is speech. It knows nothing about
voices, so it is at a loss with sounds that come and go.

**The neural model** has listened to thousands of voices and noises. It gathers
the spectrum into 32 bands, narrow at the bottom and wide at the top, as the
ear does, and keeps 32 numbers for each. Four times in a row, the bands first
exchange what they know, then update a memory that says what each has heard in
the last second or so. At the end each frequency gets a filter over three
neighbouring frames, which can weaken noise that sits between the harmonics of
a voice. One of these frames is the next one, hence the extra 10 ms of delay.

That comes to 740,000 multiplications per frame. The network looks at
everything up to 8 kHz at any sample rate. A much smaller one, which knows what
the large one thinks, turns down what lies above in eight bands.

The network has no notion of loudness: every number it sees is divided by the
usual level of the microphone. A bump against the desk drives that level up. If
it ends up far above the voice, it comes down again as soon as somebody talks,
even into a very quiet microphone.

It has been trained from the ground up on openly licensed recordings;
[`training/`](../training/README.md) names them all and has the program.

## The echo

An echo is what the loudspeaker played, later, softer, and changed by the
loudspeaker, the room and the case of the device. Five parts deal with it:

1. **Finding the delay.** Between the moment a program plays something and the
   moment the microphone picks it up lie 10 ms on one device and more than a
   second on another. Quell remembers the last 1.3 seconds of what was played,
   compares it with the microphone at 32 frequencies, and so keeps a guess of
   the delay that improves by the frame and moves on when the device changes
   its mind.
2. **Predicting the echo.** From there on, two filters learn how every
   frequency comes back over the next 80 and 160 ms. One forgets quickly, so it
   is the first to be right again after somebody has moved; the other is slow
   and exact. Whichever predicts better is used. Both are Kalman filters: they
   keep track of how sure they are of each coefficient. That lets them learn
   quickly in the first second and stand still while somebody talks on this
   side, without a separate detector for that.
3. **Not trusting the prediction too far.** For each of 16 zones of the
   spectrum Quell keeps account of how much good the prediction does, and takes
   out only that share. A prediction louder than all that is heard is cut back
   at once.
4. **Noticing that there is none.** In headphones hardly any prediction comes
   true, in no zone. After two or three seconds in which something is played,
   Quell knows that. From then on nothing is taken out unless the predictions
   come true in most zones at once. An echo that begins later is noticed after
   one or two seconds, and one that is too soft to be heard counts as none.
5. **What is left.** A small loudspeaker distorts, and no such filter can
   predict that. The remainder looks like speech, because it is speech, so the
   noise models would keep it. They are therefore told how loud the predicted
   echo was and what the loudspeaker played, for every frequency. The network
   has learned what follows from that; the statistical model works it out from
   how the ratio between them behaves. Without an echo they are told nothing:
   whenever others talk, the network would take pieces of the voice for what is
   left of one.

The filters end at 8 kHz. Above, the models turn down what belongs to the echo.

## The voice

If it is asked to, Quell also makes the voice sound better. It does so with the
spectrum that is there already, by one factor for each of 16 bands:

- **Tone.** Over some seconds of clear speech, Quell learns how loud the voice
  is in each band, and compares that with how voices sound on average ([Byrne
  and others, 1994](https://doi.org/10.1121/1.410152)). People differ, so every
  band has a range in which nothing is done. Only what lies outside is a trait
  of the microphone, and it is corrected by 8 dB at the most. Whispering has
  another spectrum altogether and is left alone.
- **Loudness.** The voice is brought to -20 dBFS, by at most 18 dB up and 12
  down. That is meant for the voice at the microphone: the gain goes away when
  it pauses. Whoever leans back or speaks up to 8 dB more softly keeps it;
  people in the background, 14 dB below that voice or more, are mostly left as
  they are. A shout after quiet words is turned down at once.
- **Sharp sounds.** An s that sticks out is turned down for as long as it
  lasts.
- **A ceiling.** Nothing leaves louder than -1 dBFS. Neighbouring frames
  overlap, so Quell sees a peak coming and need not clip it.

It can also hold back everybody but the voice at the microphone. For this it
compares each frame with the loudness that it has learned. While nothing comes
within 7 dB of that for half a second, it closes. A word may begin softly, so
the first 150 ms of a sound after a pause pass, unless the last such sound
turned out to be somebody else. This is a rule, not a network, and it knows
nothing but loudness: who is as loud as the person passes, and nobody is taken
out while the person speaks.

## Why it takes so little

- **The network was shaped by what it costs.** It is little more than a handful
  of small matrix products whose rows fill whole vector registers. On the
  machine of the [measurements](performance.md) that comes to 37 billion
  multiplications per second and core, with everything else that a frame needs
  included in the time.
- **One program for every processor.** The pipeline is compiled for SSE2 or
  NEON and for AVX2, the network also for AVX-512, and the best variant that
  the CPU supports is picked at the start.
- **Little memory, and all of it near.** All streams share one copy of the
  weights and tables. A stream owns only its history and what the model
  remembers of it. Everything else a frame needs is scratch memory on the
  stack, which stays in the cache. The echo canceller, which has to remember a
  lot, keeps spectra as 16-bit numbers with one scale each.
- **Work is spread.** The canceller needs eleven small transforms per frame,
  where trimming every part of its filters every time, as the textbook has it,
  would take fifty-five: one part of each filter has its turn per frame.
- **No surprises.** Nothing is allocated, locked or asked of the system while a
  frame is processed. Logarithms, exponentials and sigmoids are polynomials
  that work on whole registers. The time for a frame hardly depends on what is
  in it.

## Where to find it

| Path                                 | What it is                                        |
| ------------------------------------ | ------------------------------------------------- |
| `crates/quell/src/stft.rs`, `fft.rs` | Frames, windows, transforms                       |
| `crates/quell/src/spectral.rs`       | The statistical model                             |
| `crates/quell/src/neural/`           | The network, its kernels and weights              |
| `crates/quell/src/echo/`             | Delay, filters, trust and what is left of an echo |
| `crates/quell/src/denoiser.rs`       | Puts them together                                |
| `training/`                          | How the network was trained, in Python and C      |
