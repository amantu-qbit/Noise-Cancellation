# The desktop app

Quell for Windows, macOS and Linux: a window, an icon among those of the system, and a microphone
that other apps can pick. How to use it is written in [docs/app.md](../docs/app.md); this page is for
those who want to build or change it.

| Folder | What it is |
|---|---|
| [`desktop`](desktop) | The app itself: a small [Tauri](https://tauri.app) shell in Rust, and the interface in `desktop/ui` as plain HTML, CSS and JavaScript without a build step |
| [`audio`](audio) | Everything that has to do with sound: devices, the live path, the trial, files |
| [`macos-driver`](macos-driver) | The virtual microphone for macOS, a Core Audio plug-in without any dependency |

This is a workspace of its own. Whoever only wants the library, the command line or the server never
compiles any of it.

## Build it

You need [Rust](https://rustup.rs) 1.95 or newer, and what Tauri needs on your system: on Windows
the Visual Studio build tools, on macOS the Xcode command line tools, and on Debian or Ubuntu

```bash
sudo apt install libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev
```

Then start the app from this folder:

```bash
cargo run -p quell-desktop
```

And run its tests, which on Linux start private sound servers and never touch your own:

```bash
cargo test
```

The interface can be worked on in an ordinary browser, with a simulated engine. Serve the folder
`desktop` and open <http://localhost:8000/ui/>. The head of `desktop/dev/simulator.js` lists what can
be put into the address to see every state.

```bash
python3 -m http.server -d desktop 8000
```

## Build an installer

This is what the [release workflow](../.github/workflows/release.yml) does on each system, from
`desktop`:

```bash
npx @tauri-apps/cli build --config tauri.release.conf.json
```

On Windows, get the cable that serves as the microphone first, in Git Bash. Without it the app tells
people where to find it:

```bash
../../packaging/vb-cable.sh ../vb-cable
npx @tauri-apps/cli build --config tauri.release.conf.json --config tauri.cable.conf.json
```

On a Mac, build the microphone first, since the app brings it along:

```bash
macos-driver/bundle.sh
```
