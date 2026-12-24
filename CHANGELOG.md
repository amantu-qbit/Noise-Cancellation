# Changes

## 0.2.2 (unreleased)

- **A clean background.** It is plain white now, and a neutral dark grey in the dark theme. Before, it
  had a greenish tint in both. The design is otherwise as it was. The icon stands on white as well.
- The mark beside an error is red, and so is the switch while Quell cannot work. Before, they had the
  magenta that stands for noise.

## 0.2.1 (24 December 2026)

- **Windows: the microphone comes with Quell.** One click in the setup adds it; there is nothing to
  download, unpack or run as administrator any more. It is VB-CABLE by VB-Audio
  ([www.vb-cable.com](https://www.vb-cable.com)), which is donationware: if you find it useful, please
  support it. It can be removed in the settings.
- Windows: Quell no longer stops responding when its appearance changes between light and dark.
- Windows: starting Quell again, or clicking its icon next to the clock, opens the window more
  reliably.

## 0.2.0 (24 December 2026)

The first release with something to install.

### New

- **A desktop app** for Windows, macOS and Linux. It cleans your microphone for every app that you talk
  in, and recordings that you drop onto it. It brings a virtual microphone on Linux and macOS; on
  Windows it guides you through the installation of a free one.
- **Quell in every app.** While Quell runs, its microphone is the default one of the computer, so
  Discord, Teams, browsers and games use it without being told to. When Quell ends, your own
  microphone is the default again, and also a few seconds after Quell finds that it cannot record.
  An app in which you have picked a certain microphone yourself keeps that one.
- On Windows Quell gives you your loudspeakers back if the setup of the virtual cable has made the
  cable the default output.
- **Echo cancellation.** Quell takes out what your loudspeakers play, wherever it can hear that signal:
  in the app, in `quell denoise --loudspeaker`, in the server with `?echo`, and in the Rust and C
  libraries with `play`.
- **Voice enhancement.** Quell learns how your voice sounds through your microphone and makes it
  sound better: a boomy, dull, thin or harsh tone comes closer to a natural one, quiet and loud
  voices come to the same level, sharp s sounds are softened, and nothing clips. A good microphone
  stays almost as it is. It adds no delay. In the app it is on, with a switch to turn it off. Use
  `--voice` with `quell denoise` and `quell stream`, `?voice=true` with the server,
  `voice_enhancement` in the Rust library and `quell_set_voice_enhancement` in the C library.
- Ready-made programs for Linux, macOS and Windows, and a container image of the server.

### Changed

- The documentation has a page for each topic, in the folder `docs`.

## 0.1.0

Never published as a release. The engine with its two models, the command line tool, the server with
its load tester, and the C library.
