# Test recordings

| File                | What it is                                                        |
| ------------------- | ----------------------------------------------------------------- |
| `typing_noisy.wav`  | 2.5 s at 16 kHz: a German sentence with keyboard typing over it   |
| `typing_clean.wav`  | the sentence alone                                                |
| `wide_noisy.wav`    | 0.8 s at 48 kHz: part of the sentence with typing                 |
| `*_expected.wav`    | what PyTorch computes for the noisy file with the shipped weights |
| `*_expected.voice`  | the voice activity per 10 ms frame, 32-bit floats                 |
| `*echo_expected.*`  | the same for the sentence with typing and an echo                 |

The test makes the echo itself: a loudspeaker says the sentence backwards.

`training/export.py` writes the expected files together with the weights.

Both sources are in the public domain (CC0 1.0):

- the sentence is clip `02343212fc5d4568654cc757b34a8528` of the
  [Thorsten-Voice Dataset 2022.10](https://zenodo.org/records/7265581) by
  Thorsten Müller and Dominik Kreutz;
- the typing is [Freesound clip 52051](https://freesound.org/s/52051/), from
  [FSDKaggle2018](https://zenodo.org/records/2552860).
