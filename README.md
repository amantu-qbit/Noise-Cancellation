<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/images/banner-dark.svg"><img src="docs/images/banner-light.svg" width="100%" alt="Quell. Your voice, without the noise."></picture>
</p>

<h3 align="center">Free, open-source noise and echo cancellation for every app</h3>

<p align="center">
  Discord, Zoom, Teams, browsers and games hear your voice, and not the room around you.<br>
  Everything runs on your own computer.
</p>

<p align="center">
  <a href="https://github.com/amantu-qbit/Noise-Cancellation/releases/latest/download/Quell-windows-x64-setup.exe"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/images/get-windows-dark.svg"><img src="docs/images/get-windows-light.svg" height="76" alt="Download for Windows 10 and 11"></picture></a>
  <a href="https://github.com/amantu-qbit/Noise-Cancellation/releases/latest/download/Quell-macos.dmg"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/images/get-macos-dark.svg"><img src="docs/images/get-macos-light.svg" height="76" alt="Download for macOS 14.2 or newer"></picture></a>
  <a href="#all-downloads"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/images/get-linux-dark.svg"><img src="docs/images/get-linux-light.svg" height="76" alt="Download for Linux"></picture></a>
</p>

<p align="center">
  <a href="https://github.com/amantu-qbit/Noise-Cancellation/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/amantu-qbit/Noise-Cancellation?label=release&labelColor=12333b&color=b3195f"></a>
  <a href="https://github.com/amantu-qbit/Noise-Cancellation/actions/workflows/ci.yml"><img alt="Tests" src="https://img.shields.io/github/actions/workflow/status/amantu-qbit/Noise-Cancellation/ci.yml?label=tests&labelColor=12333b"></a>
  <a href="LICENSE"><img alt="MIT licence" src="https://img.shields.io/badge/licence-MIT-6f8d92?labelColor=12333b"></a>
</p>

<p align="center">
  <a href="#features">Features</a> &nbsp;·&nbsp;
  <a href="#get-started">Get started</a> &nbsp;·&nbsp;
  <a href="#how-it-compares">Comparison</a> &nbsp;·&nbsp;
  <a href="#for-developers">For developers</a> &nbsp;·&nbsp;
  <a href="#documentation">Documentation</a>
</p>

<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/images/live-dark.png"><img src="docs/images/live-light.png" width="860" alt="The window of Quell. On the left, thin magenta ridges and dark shapes are what the microphone hears: noise and a voice. Behind a vertical line only the voice goes on."></picture>
</p>

## Features

<table>
<tr>
<td width="50%" valign="top"><b>Removes noise</b><br><br>Typing, dogs, fans, traffic, music, a busy café. You decide how much of it goes.</td>
<td width="50%" valign="top"><b>Cancels echo</b><br><br>Take calls without headphones. The others no longer hear themselves from your speakers.</td>
</tr>
<tr>
<td valign="top"><b>Evens out your voice</b><br><br>Adapts to you and your microphone for a more natural tone and a steady loudness.</td>
<td valign="top"><b>Works in every app</b><br><br>Quell becomes your default microphone while it runs, and gives the place back when you quit.</td>
</tr>
<tr>
<td valign="top"><b>Cleans recordings</b><br><br>Drop audio or video files on the window and save the clean sound.</td>
<td valign="top"><b>Private and light</b><br><br>No account, no cloud, no tracking. Cleaning your voice takes less than 1&nbsp;% of one processor core.</td>
</tr>
</table>

<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/images/compare-dark.png"><img src="docs/images/compare-light.png" width="49%" alt="Hear the difference: a recording of six seconds, before and after."></picture>
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/images/files-dark.png"><img src="docs/images/files-light.png" width="49%" alt="Recordings that Quell has cleaned."></picture>
</p>

## Get started

1. **Install Quell** and open it. Windows and macOS will warn you, because the installers are not signed with a paid certificate yet: here is [how to open them](docs/app.md#install) and [how to check them](docs/app.md#check-a-file).
2. **Follow the setup** to add the Quell microphone. Linux needs nothing, macOS your password, and Windows one click: the free driver [VB-CABLE](https://vb-audio.com/Cable/) by VB-Audio comes with Quell.
3. **Start talking.** Apps that use the default microphone need no change. If you have picked one in an app yourself, [choose Quell's there](docs/app.md#in-your-call-app) once.

### All downloads

| System | Download |
| --- | --- |
| **Windows** 10, 11 | [Installer](https://github.com/amantu-qbit/Noise-Cancellation/releases/latest/download/Quell-windows-x64-setup.exe) · [Installer for ARM](https://github.com/amantu-qbit/Noise-Cancellation/releases/latest/download/Quell-windows-arm64-setup.exe) |
| **macOS** 14.2 or newer | [Disk image](https://github.com/amantu-qbit/Noise-Cancellation/releases/latest/download/Quell-macos.dmg), Apple silicon and Intel |
| **Linux** x86-64 | [deb](https://github.com/amantu-qbit/Noise-Cancellation/releases/latest/download/Quell-linux-x86_64.deb) · [rpm](https://github.com/amantu-qbit/Noise-Cancellation/releases/latest/download/Quell-linux-x86_64.rpm) · [AppImage](https://github.com/amantu-qbit/Noise-Cancellation/releases/latest/download/Quell-linux-x86_64.AppImage) |
| **Linux** ARM | [deb](https://github.com/amantu-qbit/Noise-Cancellation/releases/latest/download/Quell-linux-aarch64.deb) · [rpm](https://github.com/amantu-qbit/Noise-Cancellation/releases/latest/download/Quell-linux-aarch64.rpm) · [AppImage](https://github.com/amantu-qbit/Noise-Cancellation/releases/latest/download/Quell-linux-aarch64.AppImage) |
| **Command line, server, library** | [Latest release](https://github.com/amantu-qbit/Noise-Cancellation/releases/latest) |

## How it compares

Measured next to widely used open-source programs, on recordings that Quell's network had never heard.

**Noise**

| | Quell | RNNoise (2024) |
| --- | ---: | ---: |
| Listening quality, common benchmark (PESQ, 1 to 4.6) | **2.40** | 2.14 |
| Listening quality while somebody types (PESQ) | 2.23 | 2.25 |
| Voice above everything else that is left | **16 dB** | 12 dB |
| CPU time per 10 ms of sound at 48 kHz | **24 µs** | 197 µs |

**Echo**

| | Quell | WebRTC AEC3 | SpeexDSP |
| --- | ---: | ---: | ---: |
| Echo made quieter by | **56 dB** | 42 dB | 33 dB |
| Your words lost while both sides talk | 0.9 % | 20 % | **0.1 %** |
| CPU time per 10 ms of sound at 16 kHz | 35 µs, noise included | 62 µs | 21 to 42 µs |

[All results, including where others are better](docs/quality.md) · [How speed was measured](docs/performance.md)

> [!IMPORTANT]
> **What Quell does not do:** it cannot remove another person who talks close to you, which Krisp offers. The two have not been measured against each other, and no listening test has been done yet.

## For developers

The same engine runs in your program or on your server. It is written in Rust without dependencies, and the network is compiled in: no model files, no GPU, no runtime.

| | 8 kHz | 16 kHz | 48 kHz |
| --- | ---: | ---: | ---: |
| CPU time per 10 ms of sound | 19 µs | 20 µs | 24 µs |
| … with echo cancellation | 30 µs | 35 µs | 45 µs |
| Live streams per core | 450 | 420 | 340 |
| Memory per stream | 19 KiB | 20 KiB | 25 KiB |

<sub>One core of an Intel Xeon at 2.1 GHz, neural model. Streams per core are for the engine alone, without echo.</sub>

<details open>
<summary><b>Server</b>: live calls over WebSocket, recordings over HTTP</summary>

```bash
docker run --rm -p 8080:8080 ghcr.io/amantu-qbit/quelld
```

```bash
curl --data-binary @meeting.wav http://127.0.0.1:8080/v1/denoise -o clean.wav
```

[Guide to the server](docs/server.md)

</details>

<details>
<summary><b>Command line</b>: files, pipes, benchmarks</summary>

```bash
quell denoise meeting.wav
```

[Guide to the command line](docs/cli.md)

</details>

<details>
<summary><b>Rust</b>: 10 ms at a time, without ever allocating</summary>

```rust
let mut denoiser = Denoiser::new(Config::new(48_000).echo_cancellation(true))?;
denoiser.play(&loudspeaker);
denoiser.process_frame(&microphone, &mut clean);
```

[Guide to the library](docs/library.md)

</details>

<details>
<summary><b>C</b>, and every language that can call C</summary>

```c
QuellDenoiser *denoiser = quell_create(48000);
quell_process(denoiser, input, output);
```

[Guide to the C interface](docs/library.md#from-c-and-from-anything-that-can-call-c)

</details>

## Documentation

| Use it | Build with it | Understand it |
| --- | --- | --- |
| [Guide to the app](docs/app.md) | [Server](docs/server.md) | [How it works](docs/how-it-works.md) |
| [Troubleshooting](docs/app.md#when-something-does-not-work) | [Command line](docs/cli.md) | [Quality](docs/quality.md) |
| [Privacy](docs/app.md#privacy) | [Rust and C library](docs/library.md) | [Performance](docs/performance.md) |
| [What is new](CHANGELOG.md) | [Contributing](CONTRIBUTING.md) | [Training the network](training/README.md) |

Something does not work, or could be better? [Open an issue](https://github.com/amantu-qbit/Noise-Cancellation/issues).

## Licence

[MIT](LICENSE), for the code and the trained network. The recordings that the network learned from are not included and keep [their own terms](training/README.md), some of them share-alike. The typeface [Ysabeau Office](https://github.com/CatharsisFonts/Ysabeau) is under the SIL Open Font License.
