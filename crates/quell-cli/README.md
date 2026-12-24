# quell on the command line

Cleans recordings and pipes.

```bash
quell denoise meeting.wav
```

```bash
ffmpeg -v error -i in.mp3 -f s16le -ar 48000 -ac 1 - | quell stream --rate 48000 | ffmpeg -v error -f s16le -ar 48000 -ac 1 -i - out.wav
```

| Command        | What it does                                           |
| -------------- | ------------------------------------------------------ |
| `denoise`      | Cleans WAV files, with an echo to take out if you like |
| `stream`       | Cleans raw samples as they come                        |
| `bench`        | Tells how many streams this machine can carry          |
| `eval`         | Scores a result against a clean recording              |
| `mix`, `synth` | Make test signals                                      |
| `info`         | Shows the version and what the processor can do        |

[Guide to the command line](../../docs/cli.md) ·
[Download](https://github.com/amantu-qbit/Noise-Cancellation/releases/latest)
