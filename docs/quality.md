# Quality

How well Quell removes noise and echo, measured next to other programs, on
recordings that its network has never heard. The short version:

- **Noise.** Next to RNNoise's current model, Quell's network keeps speech
  closer to the original on every kind of noise here. In PESQ it is ahead on
  the common benchmark, on everyday sounds and in murmur, and level on typing
  and music, for about a sixth of the CPU time. RNNoise makes the pauses
  quieter still, by some 10 dB with typing, clatter and music.
- **Echo.** Quell takes out more of it than WebRTC's AEC3 or SpeexDSP in every
  kind of call here, also where clocks drift, loudspeakers distort or delays
  jump. While both sides talk it loses 0.9 % of the words, where AEC3 loses 20
  %. SpeexDSP leaves the voice more untouched in those moments, as long as it
  is told the delay and nothing changes.
- **Krisp was not measured.** It is proprietary, and nothing here is a
  comparison with it.
- **No listening test has been done.** PESQ, STOI and AECMOS predict what
  listeners would say, and only that.

[Noise](#noise) · [Mouse clicks](#mouse-clicks) · [Clean speech](#speech-that-is-clean-already) · [Echo](#echo)
· [What it does not do](#what-it-does-not-do) · [Try your
own](#try-your-own-recordings)

## Noise

The first column is a common benchmark, the 824 noisy sentences of the
[VoiceBank-DEMAND test set](https://doi.org/10.7488/ds/2117), each at the start
of a stream. The other four are mixtures made for this comparison: 40 each,
four seconds long, 48 kHz, at 0, 5, 10 and 15 dB, from two speakers and from
sounds that were kept apart. Each of them comes after 30 seconds of another
scene in the same stream, as in a call that has been going on for a while; the
places heard in that half minute may be ones from the training. The everyday
sounds are typing (nearly a quarter), keys, barking, drawers, phones and so on,
the music is one instrument at a time, and murmur is four to nine voices at
once, all of them by the same two speakers.

The mixtures come from the same collections that Quell's network learned from.
That suits it better than a program that was trained on something else, even
with speakers and sounds kept apart.

All tables here but the one on [mouse clicks](#mouse-clicks) show the network of
version 0.3.0. The one that is in the engine now was compared with it on the
common benchmark, at 16 kHz: PESQ is 2.39 instead of 2.38 and SI-SDR 16.5 dB
instead of 16.1. With the 24 dB limit PESQ is a little worse, 2.52 instead of
2.56, and SI-SDR better, 16.6 dB instead of 16.3. On the 69 [clean
sentences](#speech-that-is-clean-already) PESQ is 3.92 instead of 3.89, and 4.16
instead of 4.15 with the limit. The four mixtures were not repeated.

Each program read the audio the way a live stream arrives, without learning the
noise in advance. Delays were taken out, and the scores computed at 16 kHz.

**Listening quality** as PESQ predicts it, from 1 to 4.6:

|                            | VoiceBank-DEMAND | Typing   | Everyday sounds | Music    | Murmur   |
| -------------------------- | ---------------- | -------- | --------------- | -------- | -------- |
| Noisy input                | 1.97             | 1.31     | 1.73            | 1.69     | 1.35     |
| RNNoise, original model    | 2.31             | 1.57     | 1.91            | 1.77     | 1.41     |
| RNNoise, 2024 model        | 2.14             | **2.25** | 2.32            | **2.17** | 1.42     |
| Quell, statistical         | 2.35             | 1.28     | 1.69            | 1.72     | 1.37     |
| Quell, neural              | 2.40             | 2.23     | **2.39**        | 2.16     | 1.49     |
| Quell, neural, 24 dB limit | **2.57**         | 1.86     | 2.21            | 2.02     | **1.52** |

**Speech against everything else that is left**, SI-SDR in dB:

|                            | VoiceBank-DEMAND | Typing   | Everyday sounds | Music    | Murmur  |
| -------------------------- | ---------------- | -------- | --------------- | -------- | ------- |
| Noisy input                | 8.4              | 9.8      | 10.2            | 7.8      | 4.8     |
| RNNoise, original model    | 13.1             | 11.5     | 10.9            | 7.8      | 4.2     |
| RNNoise, 2024 model        | 12.3             | 12.5     | 12.5            | 10.5     | -0.3    |
| Quell, statistical         | 16.0             | 9.8      | 10.4            | 8.1      | 4.4     |
| Quell, neural              | 16.1             | 16.0     | 15.7            | **12.5** | 4.9     |
| Quell, neural, 24 dB limit | **16.3**         | **16.1** | **15.8**        | **12.5** | **5.3** |

**Intelligibility**, STOI from 0 to 1:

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

**By how many dB the pauses between words got quieter:**

|                            | VoiceBank-DEMAND | Typing | Everyday sounds | Music  | Murmur |
| -------------------------- | ---------------- | ------ | --------------- | ------ | ------ |
| RNNoise, original model    | 28               | 19     | 14              | 8      | 1      |
| RNNoise, 2024 model        | **32**           | **36** | **33**          | **36** | 8      |
| Quell, statistical         | 17               | 3      | 3               | 2      | 3      |
| Quell, neural              | 31               | 26     | 22              | 27     | **11** |
| Quell, neural, 24 dB limit | 25               | 20     | 17              | 19     | 10     |

On the machine of [these measurements](performance.md), a 48 kHz frame takes
RNNoise's original model 49 µs, its 2024 model 197 µs, and Quell 32 µs with the
network and 10 µs without. RNNoise had its turn on another day.

RNNoise's original model was run as
[nnnoiseless](https://crates.io/crates/nnnoiseless) 0.5.2, the 2024 model as
packaged in [pyrnnoise](https://pypi.org/project/pyrnnoise/) 0.4.6, and timed
in a build of its C sources with AVX2 and 8-bit weights, as its authors advise.
The list of speech that RNNoise was trained on does not contain these speakers;
which noise it was trained on is not known in detail.

## Mouse clicks

Whoever starts or stops a recording in a browser clicks, and
[Common Voice](https://commonvoice.mozilla.org) has thousands of such
recordings, each made with somebody's own mouse and microphone. 815 clicks of
569 people in a part of its English test set are more than 0.2 seconds away from
any word. Neither network was trained on them or chosen by them. This is how many
of them are left after Quell, measured by their loudest 5 ms against the voice of
the same person, at 16 kHz:

|                              | Above -35 dB | Above -25 dB | Above -25 dB among the 120 loudest |
| ---------------------------- | ------------ | ------------ | ---------------------------------- |
| Version 0.3.0                | 26 %         | 11.9 %       | 27 %                               |
| Now                          | **20 %**     | **8.6 %**    | **19 %**                           |
| Version 0.3.0, echo removal  | 25 %         | 12.8 %       | 28 %                               |
| Now, echo removal            | **19 %**     | **8.8 %**    | **20 %**                           |

What is above -35 dB can be heard in a quiet room, and what is above -25 dB
is hard to miss.

Of the few clicks that stay nearly as loud as they were, about as many are left as
before. And with 840 other clicks that were cut out and mixed into clean
sentences, at 48 kHz and as loud as clicks usually are, the network does a little
worse than before: 6.5 % of them are above -25 dB instead of 4.6 % with echo
removal, and 8.3 % instead of 7.5 % without it. We do not know yet why these
differ.

## Speech that is clean already

It should come out as it went in. That is not quite so for any of these
programs: on 69 clean sentences of the common benchmark PESQ is 3.99 for
RNNoise's original model, 3.09 for its 2024 model, 4.04 for Quell's statistical
model, and 3.86 for its network or 4.13 with the 24 dB limit.

That limit (`--attenuation 24`, `attenuation_db=24` in a request, or the lower
half of the scale in the app) is the one the statistical model has by default.
It leaves the faintest sounds in place, which is kinder to speech where there
is little noise, but typing and music stay audible in the background. The
network's own default of 60 dB is meant for noisy places; for quiet ones the
lower limit is the better choice.

Speech that sets in after a pause begins softly. After ten seconds in a quiet
room (white or pink noise at -60 dBFS) the first tenth of a second comes out 6
to 7 dB quieter with Quell's network, 6 to 9 dB with RNNoise's 2024 model, and
1 to 3 dB with the other two. Over the first second as a whole hardly anything
is missing with any.

## Echo

Measured on 600 simulated calls and on recordings of real devices.

These tables, too, are of the network of version 0.3.0. With the one that is in
the engine now, 396 recordings of [real devices](https://github.com/microsoft/AEC-Challenge)
on which only the other side talks have an echo above -50 dBFS for 1.6 % of the
time, as with the old one. On devices that nobody moves it is 1.6 % instead of
1.4, and on others 1.6 % instead of 1.8. With an echo 10 dB louder than the
voice, the voice breaks off clearly 38 times per minute of talking instead of
32; with one as loud as the voice, about 4 times with either.

A simulated call lasts 46 seconds. The far end talks alone for 12 seconds, then
both for 12, then the person nearby for 10, then the far end again. All of it
was kept from the network: five talkers, twelve rooms that others have
measured, and noise from places it does not know. Between them stands the
loudspeaker of a phone, a laptop or a desk. There are 30 kinds of calls with 20
calls each, and each kind differs from the ordinary one in one thing.

Quell is compared with two cancellers in wide use. **AEC3** is the one of
WebRTC, which Chrome brings along. It ran without its noise suppression and
with a longer search for the delay than it has by default. **SpeexDSP** does
not look for the delay at all, so it was told that of every call beforehand,
which no real call can do. Neither hides that echo and voice are hard to tell
apart when both sound at once, and there they have made opposite choices: AEC3
rather cuts into the voice, SpeexDSP rather leaves some echo.

**While only the far end talks**, by how many dB its echo gets quieter, without
the first second:

|                                         | SpeexDSP | WebRTC AEC3 | Quell, statistical | Quell, neural |
| --------------------------------------- | -------- | ----------- | ------------------ | ------------- |
| An ordinary call                        | 33       | 42          | 25                 | **56**        |
| The echo is 10 dB louder than the voice | 33       | 42          | 25                 | **53**        |
| A hall with a long echo of its own      | 12       | 17          | 11                 | **21**        |
| The loudspeaker distorts                | 24       | 42          | 23                 | **57**        |
| Music instead of a voice                | 35       | 41          | 30                 | **72**        |
| Noise around the microphone             | 19       | 25          | 21                 | **50**        |
| The echo comes a second late            | 31       | 42          | 26                 | **60**        |
| Two clocks, 0.01 % apart                | 14       | 34          | 21                 | **61**        |
| The delay jumps during the call         | 23       | 35          | 26                 | **67**        |
| The delay jitters                       | 8        | 29          | 13                 | **42**        |
| Somebody moves the microphone           | 33       | 42          | 25                 | **61**        |
| A little of everything                  | 13       | 31          | 20                 | **60**        |

**While both talk**, how much of the person nearby is lost: the share of loud
moments of which less than a quarter of the amplitude is left, in per cent.

|                                         | SpeexDSP | WebRTC AEC3 | Quell, statistical | Quell, neural |
| --------------------------------------- | -------- | ----------- | ------------------ | ------------- |
| An ordinary call                        | **0.1**  | 20.3        | 0.6                | 0.9           |
| The echo is 10 dB louder than the voice | **0.0**  | 41.5        | 0.8                | 3.3           |
| A hall with a long echo of its own      | **0.2**  | 16.5        | 0.7                | 1.7           |
| The loudspeaker distorts                | **0.2**  | 19.9        | 0.6                | 1.1           |
| Music instead of a voice                | **0.1**  | 54.2        | 0.6                | 0.3           |
| Noise around the microphone             | **0.1**  | 12.3        | 0.9                | 1.4           |
| Two clocks, 0.01 % apart                | **0.1**  | 18.2        | 1.1                | 1.8           |
| The delay jumps during the call         | **0.0**  | 13.0        | 0.3                | 1.2           |
| The delay jitters                       | **0.1**  | 16.5        | 1.0                | 2.3           |
| Somebody moves the microphone           | **0.0**  | 18.3        | 0.5                | 0.9           |
| A little of everything                  | **0.1**  | 24.3        | 0.6                | 4.3           |
| With headphones: no echo at all         | **0.0**  | 20.5        | 0.5                | 0.8           |

And how close the rest is to the voice as it was, the voice against everything
else in dB:

|                                         | SpeexDSP | WebRTC AEC3 | Quell, statistical | Quell, neural |
| --------------------------------------- | -------- | ----------- | ------------------ | ------------- |
| An ordinary call                        | **18.1** | 5.2         | 13.8               | 13.9          |
| The echo is 10 dB louder than the voice | **13.8** | 1.6         | 8.4                | 9.5           |
| A hall with a long echo of its own      | **9.9**  | 3.6         | 7.5                | 9.2           |
| The loudspeaker distorts                | **16.8** | 5.2         | 13.0               | 13.5          |
| Music instead of a voice                | **16.2** | 0.5         | 12.7               | 12.9          |
| Noise around the microphone             | **14.2** | 6.3         | 12.2               | 12.4          |
| Two clocks, 0.01 % apart                | 9.4      | 4.1         | 11.0               | **11.5**      |
| The delay jumps during the call         | 4.8      | 2.1         | 9.1                | **10.8**      |
| The delay jitters                       | 4.3      | 2.5         | 7.2                | **9.2**       |
| Somebody moves the microphone           | **15.8** | 5.3         | 13.3               | 13.9          |
| A little of everything                  | 5.0      | 2.2         | 8.0                | **9.0**       |
| With headphones: no echo at all         | **18.8** | 7.2         | **18.8**           | 17.3          |

Over the first second of a call the echo is already 58 dB down with Quell's
network, against 27 dB with AEC3 and 6 dB with SpeexDSP: the network recognizes
much of an echo before the filters have learned the room.

What others do better: SpeexDSP changes the voice less while both talk. Quell
turns it down by 1.1 dB in an ordinary call and by 5 dB if the echo is 20 dB
louder than the voice, where it also loses 17 % of it; SpeexDSP stays within
1.2 dB in every kind of call above. And while the person nearby talks alone,
AEC3 and SpeexDSP hand the voice through nearly untouched, while Quell cleans
it as it does without an echo.

### On real devices

Simulated loudspeakers are kinder than real ones. So the same programs ran on
recordings from 42 phones, laptops and speakerphones, most of them from the
blind tests of the [AEC Challenge](https://github.com/microsoft/AEC-Challenge)
as other projects have published them. There is no clean voice to compare with,
so [AECMOS](https://github.com/microsoft/AEC-Challenge/tree/main/AECMOS) judges
them, a network that was trained on the opinions of listeners. It gives 1 to 5:

|  | Only the far end speaks: echo | Both speak: echo | Both speak: everything else | Only the near end speaks |
| --- | --- | --- | --- | --- |
| Untouched | 2.4 | 2.4 | 4.1 | 3.8 |
| SpeexDSP | 2.8 | 3.7 | **4.0** | 4.0 |
| WebRTC AEC3 | 4.1 | 4.3 | 3.0 | 3.6 |
| … with its noise suppression | 3.9 | **4.5** | 2.8 | 3.6 |
| Quell, statistical | 2.9 | 4.2 | **4.0** | **4.1** |
| Quell, neural | **4.2** | 4.4 | 3.8 | 4.0 |

These are 21, 22 and 20 passages, few enough that a tenth of a point means
nothing.

## What it does not do

- One other person talking nearby stays. To Quell that is speech like any
  other. Krisp sells the removal of such voices as background voice
  cancellation. What Quell has instead, *Only my voice*, goes by loudness alone
  and works only in the pauses of the person. In a simulated room, a voice 20
  dB softer than the person was then above -50 dBFS for 4 % of the time instead
  of 31 %, but one that was only 10 dB softer for 51 % instead of 54 %. It cost
  the person 0.8 % of the frames with speech, nearly all of them very soft, at
  the beginnings of words.
- The network looks at 8 kHz of bandwidth. Above that, noise is only turned
  down in eight wide bands, which is coarser.
- It was trained on 36 languages, but on most of them only a little, and has
  been measured on five: English, Zulu, Georgian, Spanish and Mandarin. In all
  of them a soft first sound of a word after a pause can still get lost.
- Not every mouse click goes, see [Mouse clicks](#mouse-clicks). A click and a p,
  t or k at the beginning of a word are alike for the first hundredths of a
  second.
- A sound that is close to a voice, singing for example, may be kept or chopped
  up.
- Both models need a moment to settle in a live stream: if someone is already
  talking when it begins, their first syllable or two can come out too quiet.
  With a file this hardly happens, because the opening is listened to first.
- The statistical model takes any sound that holds steady for two or three
  seconds for noise, a held note or a dial tone included.

## Try your own recordings

With a clean recording and the same one with noise:

```bash
quell eval --clean clean.wav --noisy noisy.wav
```

[`training/evaluate.py`](../training/evaluate.py) computed the tables about
noise, and [`training/README.md`](../training/README.md) says how to run it on
any program.
