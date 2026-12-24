<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/banner-dark.svg">
    <img src="docs/images/banner-light.svg" width="100%" alt="Quell. Your voice, without the noise.">
  </picture>
</p>

<p align="center">
  Quell listens to your microphone, takes away the noise and the echo of your speakers,<br>
  and gives every app on your computer your clean voice. Free, open source, and nothing leaves your computer.
</p>

<p align="center">
  <a href="https://github.com/amantu-qbit/Noise-Cancellation/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/amantu-qbit/Noise-Cancellation?label=release&labelColor=12333b&color=b3195f"></a>
  <a href="https://github.com/amantu-qbit/Noise-Cancellation/actions/workflows/ci.yml"><img alt="Tests" src="https://img.shields.io/github/actions/workflow/status/amantu-qbit/Noise-Cancellation/ci.yml?label=tests&labelColor=12333b"></a>
  <a href="LICENSE"><img alt="MIT licence" src="https://img.shields.io/badge/licence-MIT-6f8d92?labelColor=12333b"></a>
</p>

<p align="center">
  <a href="#get-it"><b>Get it</b></a> &nbsp;·&nbsp;
  <a href="docs/app.md">Guide to the app</a> &nbsp;·&nbsp;
  <a href="#for-developers">For developers</a> &nbsp;·&nbsp;
  <a href="docs/quality.md">Quality</a> &nbsp;·&nbsp;
  <a href="docs/performance.md">Performance</a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/live-dark.png">
    <img src="docs/images/live-light.png" width="860" alt="The window of Quell. On the left, thin magenta ridges and dark shapes are what the microphone hears: noise and a voice. Behind a vertical line only the voice goes on.">
  </picture>
</p>

## Get it

| | |
| --- | --- |
| **Windows** 10 and 11 | [Installer](https://github.com/amantu-qbit/Noise-Cancellation/releases/latest/download/Quell-windows-x64-setup.exe) &nbsp;·&nbsp; [for ARM computers](https://github.com/amantu-qbit/Noise-Cancellation/releases/latest/download/Quell-windows-arm64-setup.exe) |
| **macOS** 14.2 or newer | [Disk image](https://github.com/amantu-qbit/Noise-Cancellation/releases/latest/download/Quell-macos.dmg) for Apple silicon and Intel |
| **Linux** x86-64 | [deb](https://github.com/amantu-qbit/Noise-Cancellation/releases/latest/download/Quell-linux-x86_64.deb) &nbsp;·&nbsp; [rpm](https://github.com/amantu-qbit/Noise-Cancellation/releases/latest/download/Quell-linux-x86_64.rpm) &nbsp;·&nbsp; [AppImage](https://github.com/amantu-qbit/Noise-Cancellation/releases/latest/download/Quell-linux-x86_64.AppImage) |
| **Linux** ARM | [deb](https://github.com/amantu-qbit/Noise-Cancellation/releases/latest/download/Quell-linux-aarch64.deb) &nbsp;·&nbsp; [rpm](https://github.com/amantu-qbit/Noise-Cancellation/releases/latest/download/Quell-linux-aarch64.rpm) &nbsp;·&nbsp; [AppImage](https://github.com/amantu-qbit/Noise-Cancellation/releases/latest/download/Quell-linux-aarch64.AppImage) |

> [!NOTE]
> The installers do not carry a bought certificate yet, so Windows and macOS warn when you open them. The guide shows [how to open them anyway](docs/app.md#install), and how to check that a file is what this repository has built.

Then, once:

1. **Open Quell** and pick your microphone.
2. **Let it set up the Quell microphone.** On a Mac that takes your password, on Windows a free driver by VB-Audio, on Linux nothing.
3. **Talk.** While Quell runs, its microphone is your computer's default one, so Discord, Zoom, Teams, browsers and games hear your clean voice. If you once picked a certain microphone in an app, [pick Quell's there](docs/app.md#in-your-call-app), once.

## What it does

<table>
<tr>
<td width="50%" valign="top">

**Every noise goes.** Typing, dogs, fans, traffic, music, the murmur of a café. How much of it is up to you.

**So does the echo.** Without headphones, others no longer hear themselves coming out of your speakers.

**Your voice comes across better.** Quell learns how you sound through your microphone and evens that out: a more natural tone, and a steady loudness. A switch turns it off.

**Recordings, too.** Drop files on the window and get them back clean.

</td>
<td width="50%" valign="top">

**It works everywhere.** Any app that uses your microphone gets the clean sound, without an extension or a setting of its own.

**Hear the difference.** Record six seconds and flip between before and after.

**It is yours.** No account, no cloud, no telemetry. The sound never leaves your computer, and the whole program is in this repository.

**It hardly costs anything.** Cleaning your voice takes less than 1 % of one processor core.

</td>
</tr>
</table>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/compare-dark.png">
    <img src="docs/images/compare-light.png" width="49%" alt="Hear the difference: a recording of six seconds, before and after.">
  </picture>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/files-dark.png">
    <img src="docs/images/files-light.png" width="49%" alt="Recordings that Quell has cleaned.">
  </picture>
</p>

What it does **not** do: take out a single other person who talks near you. To Quell that is a voice like yours. Krisp, the best-known program of this kind, offers that, and Quell has nothing like it yet. We have not measured the two against each other.

## How good is it?

Next to the programs most used for this in open source, on recordings that its network had never heard:

| Noise | RNNoise, 2024 model | Quell |
| --- | --- | --- |
| Listening quality on a common benchmark (PESQ, 1 to 4.6) | 2.14 | **2.40** |
| … and with somebody typing | 2.25 | 2.23 |
| Voice against everything else that is left | 12 dB | **16 dB** |
| CPU time for 10 ms at 48 kHz | 197 µs | **24 µs** |

| Echo of a loudspeaker | SpeexDSP | WebRTC AEC3 | Quell |
| --- | --- | --- | --- |
| Quieter by, while only the others talk | 33 dB | 42 dB | **56 dB** |
| Of your words, lost while both talk | **0.1 %** | 20 % | 0.9 % |
| Little echo left on 21 recordings from real devices (AECMOS, 1 to 5) | 2.8 | 4.1 | 4.2 |
| CPU time for 10 ms at 16 kHz | 21 µs to 42 µs, depending on the build | 62 µs | 35 µs, noise included |

The [tables](docs/quality.md) tell the whole story, including where others are better.

## For developers

The same engine runs in your program or on your server. It is Rust without dependencies, with the network compiled in: no model files, no GPU, no runtime.

|                                      | 8 kHz | 16 kHz | 48 kHz |
| ------------------------------------ | ----- | ------ | ------ |
| CPU time for 10 ms of sound          | 19 µs  | 20 µs  | 24 µs  |
| … and with the echo of a loudspeaker | 30 µs  | 35 µs  | 45 µs  |
| Live streams per core                | 450  | 420  | 340  |
| Memory per stream                    | 19 KiB  | 20 KiB  | 25 KiB  |

*One core of an Intel Xeon at 2.1 GHz. [How this was measured.](docs/performance.md)*

**On a server**: live calls over WebSocket, recordings over HTTP. One program of 2.6 MB.

```bash
docker run --rm -p 8080:8080 ghcr.io/amantu-qbit/quelld
```

```bash
curl --data-binary @meeting.wav http://127.0.0.1:8080/v1/denoise -o clean.wav
```

**On the command line**: files, pipes, benchmarks.

```bash
quell denoise meeting.wav
```

**In Rust**, 10 ms at a time, without ever allocating:

```rust
let mut denoiser = Denoiser::new(Config::new(48_000).echo_cancellation(true))?;
denoiser.play(&loudspeaker);
denoiser.process_frame(&microphone, &mut clean);
```

**In C**, and whatever can call C:

```c
QuellDenoiser *denoiser = quell_create(48000);
quell_process(denoiser, input, output);
```

Programs and libraries for Linux, macOS and Windows are in the [latest release](https://github.com/amantu-qbit/Noise-Cancellation/releases/latest).

## Documentation

| | |
| --- | --- |
| [Guide to the app](docs/app.md) | Install it, set it up, use it, and what to do when something does not work |
| [Command line](docs/cli.md) | `quell`: recordings, pipes, benchmarks, scores |
| [Server](docs/server.md) | `quelld`: its interface, limits, containers |
| [Library](docs/library.md) | The engine from Rust and C, and on audio threads |
| [How it works](docs/how-it-works.md) | From samples to the network to the echo, and why it takes so little |
| [Quality](docs/quality.md) and [performance](docs/performance.md) | What was measured, and how |
| [Training](training/README.md) | Every recording the network learned from, and the steps to train it again |
| [Contributing](CONTRIBUTING.md) | How the repository is laid out, tests, releases |

## Licence

[MIT](LICENSE), for the code and the trained network alike. The recordings that the network learned from are not part of this repository and keep their own terms, which [`training/`](training/README.md) lists; some are share-alike. The app uses the typeface [Ysabeau Office](https://github.com/CatharsisFonts/Ysabeau) under the SIL Open Font License.
