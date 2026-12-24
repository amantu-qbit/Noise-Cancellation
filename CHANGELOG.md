# Changes

## 0.2.0 (unreleased)

The first release with something to install.

### New

- **A desktop app** for Windows, macOS and Linux. It cleans your microphone for every app that you talk
  in, and recordings that you drop onto it. It brings a virtual microphone on Linux and macOS; on
  Windows it guides you through the installation of a free one.
- **Quell in every app.** While Quell runs, its microphone is the default one of the computer, so
  Discord, Teams, browsers and games use it without being told to. When Quell ends, your own
  microphone is the default again, and at once if Quell cannot record. An app in which you have
  picked a certain microphone yourself keeps that one.
- On Windows Quell gives you your loudspeakers back if the setup of the virtual cable has made the
  cable the default output.
- **Echo cancellation.** Quell takes out what your loudspeakers play, wherever it can hear that signal:
  in the app, in `quell denoise --loudspeaker`, in the server with `?echo`, and in the Rust and C
  libraries with `play`.
- Ready-made programs for Linux, macOS and Windows, and a container image of the server.

### Changed

- The documentation has a page for each topic, in the folder `docs`.

## 0.1.0

Never published as a release. The engine with its two models, the command line tool, the server with
its load tester, and the C library.
