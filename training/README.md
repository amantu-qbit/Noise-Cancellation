# Training the neural model

Everything behind `crates/quell/src/neural/weights.bin`: which recordings, how
they are mixed, the network, and the steps to make the file again. It was
trained on four CPU cores; no GPU is needed.

## Steps

About 27 GB of downloads and 17 GB of prepared audio. Python 3.11 or newer
with `torch`, `numpy`, `scipy`, `soundfile`, `h5py`, `pesq` and `pystoi`;
`gcc`; and `bsdtar` (Debian and Ubuntu: `libarchive-tools`) for two archives
that come as RAR.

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
of a 2.1 GHz Xeon. The weights in the crate had 54,000, and during the first
42,000 the recipe still changed, so this is the same recipe but not the very
same run.

The part above 8 kHz is trained last, on a selection of the recordings at
48 kHz:

```bash
python prepare.py data/archives data/store48 demand --rate 48000
python prepare.py data/archives data/store48 voicebank28 --rate 48000 --every 5
python prepare.py data/archives data/store48 freesound18 --rate 48000 --every 3
python prepare.py data/archives data/store48 freesound_test --rate 48000 --every 2
```

```bash
python above.py data/store48 runs/one/checkpoint.pt
```

Write the weights into the engine, with the results that its test compares
against:

```bash
python export.py runs/one/checkpoint.pt ../crates/quell
```

Score them, or any program that turns one WAV file into another. If its output
trails the input, name the delay with `--delay`:

```bash
python evaluate.py data/archives runs/one/checkpoint.pt
```

```bash
python evaluate.py data/archives "../target/release/quell denoise -q --prime 0 {input} -o {output}" --held-out data/store48 --rate 48000
```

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
   and gathered into 32 bands, 100 to 650 Hz wide, with 32 numbers each.
2. Four times: a layer that mixes the bands of one frame, then a gated memory
   that runs along the time axis, one per band. Eight neighbouring bands at a
   time share its weights.
3. Each band's 32 numbers become a complex filter over three frames, one of
   them in the future, for every frequency in the band. The filtered spectrum
   is the output.

That is 740,000 multiplications per 10 ms with 125,000 weights. The loss
compares compressed spectra at three resolutions, and speech that goes missing
counts more than noise that stays. The matrices are trained with
[Muon](https://kellerjordan.github.io/posts/muon/), which got about 1.4 times
as far per step as Adam here.

Above 8 kHz, eight wide bands are turned down by a second, much smaller
network (`above.py`), which sees their levels and the highest bands of the
first one.

## Other files

`kernels.c` computes the network and the loss, with their gradients, in less
than half the time that PyTorch takes for them on a CPU. `kernels.py` compiles
it on first use and hands it to PyTorch, and `kernels_test.py` compares both.
