# Training the neural model

Everything behind `weights.bin` and `echo.bin` in `crates/quell/src/neural`:
which recordings, how they are mixed, the network, and the steps to make the
files again. The first is for streams that only have a microphone, the second
for those that say what the loudspeakers play as well. Both were trained on
four CPU cores; no GPU is needed.

That happened in two parts. The first made the networks of version 0.3 and
before, half as deep. The second grew them and taught them to take out single
mouse clicks, see [Going deeper](#going-deeper).

## Steps

About 27 GB of downloads and 17 GB of prepared audio. Python 3.11 or newer
with `torch`, `numpy`, `scipy`, `soundfile`, `h5py`, `pesq` and `pystoi`;
`gcc` and `cargo`; and `bsdtar` (Debian and Ubuntu: `libarchive-tools`) for two
archives that come as RAR.

```bash
python download.py data/archives
```

```bash
python prepare.py data/archives data/store
```

```bash
python train.py data/store runs/one --workers 4 --batch 2
```

That takes 40,000 steps of eight examples, a bit under two hours on four cores
of a 2.1 GHz Xeon. The weights of version 0.3 had 54,000, and during the first
42,000 the recipe still changed, so this is the same recipe but not the very
same run.

The network for streams with a loudspeaker goes on from there, with an echo in
every second scene:

```bash
python train.py data/store runs/echo --workers 4 --batch 2 --start runs/one/checkpoint.pt --rate 2.5e-3 --echo 0.55
```

The one of version 0.3 had another 40,000 steps, of which the first 18,000 got
the hints of the canceller at a wrong scale.

The part above 8 kHz is trained last, on a selection of the recordings at
48 kHz, for each of the two:

```bash
python prepare.py data/archives data/store48 demand --rate 48000
python prepare.py data/archives data/store48 voicebank28 --rate 48000 --every 5
python prepare.py data/archives data/store48 freesound18 --rate 48000 --every 3
python prepare.py data/archives data/store48 freesound_test --rate 48000 --every 2
python prepare.py data/archives data/store48 rooms --rate 48000
```

```bash
python above.py data/store48 runs/one/checkpoint.pt
python above.py data/store48 runs/echo/checkpoint.pt --echo 0.5
```

## Going deeper

The networks above have four pairs of layers. Asked to take out single clicks
as well, one of that size paid for every click with something else: more music
and barking came through, or the voice got worse. With eight pairs it does not
have to.

This part takes the weights that are in the engine, so none of the steps above
are needed for it. Its recordings come from Hugging Face; that takes about 16
GB of downloads and 5 GB of prepared audio, and the packages `pyarrow` and
`soundfile`. Take the two files of version 0.3.0:

```bash
git show v0.3.0:crates/quell/src/neural/weights.bin > data/weights-0.3.bin
git show v0.3.0:crates/quell/src/neural/echo.bin > data/echo-0.3.bin
```

```bash
python restore.py data/weights-0.3.bin runs/one-0.3
python restore.py data/echo-0.3.bin runs/echo-0.3
```

```bash
python -I gather.py data/hub data/store16
python -I events.py data/store16
python -I mice.py data/hub data/store16 data/store48
```

```bash
python grow.py runs/one-0.3/checkpoint.pt runs/one-start/checkpoint.pt
python grow.py runs/echo-0.3/checkpoint.pt runs/echo-start/checkpoint.pt
```

From then on the network of version 0.3 is the teacher: the goal is what it
makes of a scene without the clicks in it (`imitation` in `train.py`). It is
not asked everywhere. The goal is the voice itself

- where a word begins after a pause, because there a p, t or k is hard to tell
  from a click (`--truth`);
- for voices that the teacher damages: high ones, some that are too loud for
  their microphone, and some without their low tones (`--hard`);
- in quiet rooms, where the teacher takes away soft consonants and the ends of
  words (`--calm`);
- where somebody has fallen silent and an everyday sound or music goes on; there
  it is silence (`--after`).

```bash
python train.py data/store16 runs/one-deep --start runs/one-start/checkpoint.pt --set blocks=8 --teacher runs/one-0.3/checkpoint.pt --workers 2 --batch 4 --steps 10000 --rate 2e-3 --lone 0.4 --clear --quiet 0.5 --strip --stops 0.5 --sudden 0.5 --truth 2 --even --hard 0.15 --calm --after 0.25
```

That took an hour and a half. The network for streams with a loudspeaker came
first, with `--echo 0.55` and in three runs, each from the end of the one before,
because `--calm` and `--after` were only found on the way: 8,000 steps without
the two at a rate of 2e-3, 4,000 with `--calm` and 3,500 with both, at 1e-3. One
run like the one above should do as well, but has not been tried.

The part above 8 kHz has to be trained again for each of them, or it gets worse
than it was. It takes this selection:

```bash
python -I gather.py data/hub data/store48 --rate 48000 demand --every 2
python -I gather.py data/hub data/store48 --rate 48000 vctk --every 20
python -I gather.py data/hub data/store48 --rate 48000 german german_emotional --every 8
python -I gather.py data/hub data/store48 --rate 48000 freesound50 --every 3
python -I gather.py data/hub data/store48 --rate 48000 freesound_test --every 2
python -I gather.py data/hub data/store48 --rate 48000 rooms
```

```bash
python above.py data/store48 runs/one-deep/checkpoint.pt
python above.py data/store48 runs/echo-deep/checkpoint.pt --echo 0.5
```

## Into the engine

Write the weights into the engine, with the results that its tests compare
against:

```bash
python export.py runs/one/checkpoint.pt ../crates/quell
python export.py --echo runs/echo/checkpoint.pt ../crates/quell
```

Score them, or any program that turns one WAV file into another. If its output
trails the input, name the delay with `--delay`:

```bash
python evaluate.py data/archives runs/one/checkpoint.pt
```

```bash
python evaluate.py data/archives "../target/release/quell denoise -q --prime 0 {input} -o {output}" --held-out data/store48 --rate 48000
```

## Hearing what voice enhancement does

`voice.py` sends voices of the stores through eight simulated microphones, such
as a thin laptop, a mouth too close, a telephone line or a room, and compares
what comes out with and without `--voice`: tone, loudness, PESQ and pauses.

```bash
python voice.py data/store data/store48 --quell ../target/release/quell
```

## Testing an echo canceller

`echo_test` makes 600 calls of 26 to 46 seconds: thirty kinds, such as a loud
echo, a hall, a loudspeaker that distorts or clocks that drift, with twenty
calls each. Then it measures what a program does to them. It needs another
gigabyte of downloads, `onnxruntime`, and an hour or so per program:

```bash
python download.py data/archives echo_test
```

```bash
python echo_test/evaluate.py data/archives data/store "../target/release/quell denoise -q --prime 0 -l {far} {mic} -o {out}" --save quell.jsonl
```

```bash
python echo_test/evaluate.py --report quell.jsonl
```

`calls.py` says how the calls are made, `measures.py` what the figures mean.
Nothing in them has been heard in training: the voices, the music and the noise
are those that were kept apart, and the rooms come from two collections that
are used for nothing else:

- the [ACE corpus](https://zenodo.org/records/6257551) by James Eaton, Nikolay
  D. Gaubitch, Alastair H. Moore and Patrick A. Naylor, CC BY 4.0;
- the [spatial room impulse responses of Ilmenau](https://zenodo.org/records/6541444)
  by Florian Klein, Tatiana Surdu, Arthur Aretz, Kilian Birth, Niklas Edelmann,
  Florian Seitelman, Christian Ziener, Stephan Werner and Thomas Sporer,
  CC BY 4.0.

One of the measures is [AECMOS](https://github.com/microsoft/AEC-Challenge/tree/main/AECMOS),
a network by Microsoft that predicts how listeners would judge the result.

## What it learns from

Every scene is mixed on the fly (`data.py`): eight seconds of one voice, nearly
half of them in a room, under one to three kinds of noise that are mostly 3 dB
louder to 15 dB quieter than the voice. In every fourth scene the room is quiet
instead, with noise 20 to 45 dB below the voice, and in some the voice only
begins after several seconds, like that of somebody who has been listening.
Besides the recordings below there is computed noise: murmur made of many
voices, hiss and hum of any colour, that of a voice included, and strings of
clicks, because recordings of keyboards are few. Level, colour, speed and pitch
vary, and every fourth scene is limited to a narrower band, most of those to
what a telephone carries. In every tenth somebody blows into the microphone, or
it is off for a while. A few have no noise, a few no speech.

For the second network a loudspeaker plays as well in every second scene
(`echo.py`): mostly another voice, sometimes with noise around it, sometimes
music. It has the curve of a small loudspeaker, distorts more or less, and is
heard through one of the rooms, from much quieter to a good deal louder than
the person who speaks. The echo canceller of the engine goes first, and in most
scenes it has already been listening for up to eight seconds, so the network
learns to deal with what that really leaves over. It is the very same code:
`canceller` makes a library of it for Python. In some scenes somebody wears
headphones instead. The canceller notices after a few seconds that there is no
echo, and from then on the network is told nothing about one, as in the engine.

A step takes four seconds from each of eight streams, in which one scene
follows the other. What the network remembers goes on from step to step, and
only two scenes in five begin a new call. Without that, trained on four seconds
at a time from an empty memory, it got worse the longer it ran.

| Recordings | By | Used as | Terms |
| ---------- | -- | ------- | ----- |
| [VoiceBank corpus](https://doi.org/10.7488/ds/2117), clean training sets with 28 and 56 speakers | Cassia Valentini-Botinhao | speech, English | CC BY 4.0 |
| [Latin-American voice anti-spoofing dataset](https://zenodo.org/records/7370805), only its real recordings, which come from OpenSLR [61](https://openslr.org/61), [71](https://openslr.org/71), [72](https://openslr.org/72), [73](https://openslr.org/73) and [75](https://openslr.org/75) | Pablo Tamayo, Ruben Manrique | speech, Spanish, 162 speakers | CC BY 4.0; the recordings themselves CC BY-SA 4.0 |
| [Mandarin matrix sentence test](https://zenodo.org/records/7063030) | Hongmei Hu, Anna Warzybok, Maximilian Scharf, Birger Kollmeier, Fei Chen, Sabine Hochmuth | speech, Mandarin, 11 voices | CC BY 4.0 |
| Thorsten-Voice [2022.10](https://zenodo.org/records/7265581) and [2021.06 emotional](https://zenodo.org/records/5525023) | Thorsten Müller, Dominik Kreutz | speech, German | CC0 1.0 |
| [DEMAND](https://zenodo.org/records/1227121), 13 of 18 places | Joachim Thiemann, Nobutaka Ito, Emmanuel Vincent | noise | CC BY 4.0 in the record, CC BY-SA 3.0 in its text |
| [FSDKaggle2018](https://zenodo.org/records/2552860) and [FSDKaggle2019](https://zenodo.org/records/3612637), only clips under CC0 or CC BY | Eduardo Fonseca, Xavier Favory, Jordi Pons, Frederic Font, Manoj Plakal, Daniel P. W. Ellis, Xavier Serra, and those who uploaded the clips to Freesound | everyday sounds, instruments | CC BY; every clip has its own terms and author, listed there |
| [BabySlakh](https://zenodo.org/records/4603870) | Ethan Manilow, Gordon Wichern, Prem Seetharaman, Jonathan Le Roux | music | CC BY 4.0 |
| [GuitarSet](https://zenodo.org/records/3371780) | Qingyang Xi, Rachel M. Bittner, Johan Pauwels, Xuzhou Ye, Juan P. Bello | music | CC BY 4.0 |
| [FLEURS](https://huggingface.co/datasets/google/fleurs), 36 languages | Alexis Conneau, Min Ma, Simran Khanuja, Yu Zhang, Vera Axelrod, Siddharth Dalmia, Jason Riesa, Clara Rivera, Ankur Bapna | speech, for the deeper networks | CC BY 4.0 |
| [VCTK](https://doi.org/10.7488/ds/2645) | Junichi Yamagishi, Christophe Veaux, Kirsten MacDonald | speech, English, for the deeper networks | CC BY 4.0 |
| [Common Voice 17](https://commonvoice.mozilla.org), only the clicks of its speakers' mice | Mozilla and those who gave their voices | mouse clicks, for the deeper networks | CC0 1.0 |
| [FSD50K](https://zenodo.org/records/4060432), only clips under CC0 or CC BY and without voices | Eduardo Fonseca, Xavier Favory, Jordi Pons, Frederic Font, Xavier Serra, and those who uploaded the clips to Freesound | everyday sounds, switches and buttons, for the deeper networks | CC BY 4.0; every clip has its own terms and author, listed there |
| [MUSAN](https://openslr.org/17), only music without singing under CC BY or in the public domain | David Snyder, Guoguo Chen, Daniel Povey | music, for the deeper networks | CC BY 4.0; every track has its own terms |
| [OK5](https://zenodo.org/records/18622201) | Sergio de las Heras, Nils Meyer-Kahlen, Tapio Lokki, Johannes M. Arend | responses of 25 rooms, next to 1,500 simulated ones | CC BY 4.0 |

Thanks to all of them: without recordings that anybody may use, this could not
have been made.

None of these recordings is part of this repository, apart from the two public
domain clips described in `crates/quell/tests/data`. Whether the terms of a
recording say anything about weights that were trained with it is not settled
law. The Spanish recordings and, by its own text, DEMAND are share-alike; to
leave them out, drop them from `SPEECH` and `NOISE` in `data.py` and train
again.

Kept apart for evaluation: the VoiceBank-DEMAND test set (its two speakers and
five places appear nowhere above), three more speakers, and the FSDKaggle2018
test clips, three music tracks and one guitarist.

## The network

`model.py` is the reference; `crates/quell/src/neural` computes the same thing
by hand-written code. It works on the spectrum up to 8 kHz, whatever the
sample rate:

1. The magnitudes are compressed (fourth root), divided by their running mean,
   and gathered into 32 bands, 100 to 650 Hz wide, with 32 numbers each. In
   the network for echoes two hints are treated in the same way and added: how
   much of an echo was taken out there, and how loud the sound was that the
   loudspeaker played. Both are zero while the canceller finds no echo.
2. Eight times: a layer that mixes the bands of one frame, then a gated memory
   that runs along the time axis, one per band. Eight neighbouring bands at a
   time share its weights.
3. Each band's 32 numbers become a complex filter over three frames, one of
   them in the future, for every frequency in the band. The filtered spectrum
   is the output.

That is 1,420,000 multiplications per 10 ms with 195,000 weights; the hints add
14,000 of each. A single network for both kinds of streams would be simpler,
but was a little worse where there is no echo.

The engine does one thing that the reference does not. A bump against the desk
can leave the running mean of the first step far above a voice that is too soft
to bring it down again; the engine then does so while somebody talks, or while
nothing louder than such a voice is heard. In
ordinary speech the mean hardly ever gets that far, and both compute the same.

The loss compares compressed spectra at three resolutions, and speech that goes
missing counts more than noise that stays. The matrices are trained with
[Muon](https://kellerjordan.github.io/posts/muon/), which got about 1.4 times
as far per step as Adam here.

Above 8 kHz, eight wide bands are turned down by a second, much smaller
network (`above.py`), which sees their levels and the highest bands of the
first one.

## Other files

`kernels.c` computes the network and the loss, with their gradients, in less
than half the time that PyTorch takes for them on a CPU. `kernels.py` compiles
it on first use and hands it to PyTorch, and `kernels_test.py` compares both.

`echo.py` makes the echoes and lets the canceller of the engine loose on them.
For that it builds the library in `canceller` with `cargo` on first use.
