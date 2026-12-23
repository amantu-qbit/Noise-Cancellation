# The Quell microphone for macOS

Quell takes the noise out of a real microphone. For other apps to hear the result, a Mac needs one
more microphone, made of software. This folder holds that microphone, the code by which the app
installs it and plays into it, and a program that tries it out on a real Mac.

```
      Quell                       inside Core Audio                       any other app
 ┌─────────────┐     ┌───────────────────────────────────────┐     ┌──────────────────────┐
 │  quell-feed ├────►│ hidden output ──► ring ──► microphone ├────►│ records from         │
 │             │     │             5.3 ms                    │     │ "Quell Microphone"   │
 └─────────────┘     └───────────────────────────────────────┘     └──────────────────────┘
```

|                | What it is                                                                      |
| -------------- | ------------------------------------------------------------------------------- |
| `driver/`      | `quell-microphone`, the driver: an audio server plug-in without dependencies    |
| `feed/`        | `quell-feed`, the app's side: install, update, remove, play into the microphone |
| `check/`       | `quell-check`, which tries out the microphone on a Mac, sample by sample        |
| `bundle.sh`    | Builds the driver for both kinds of Macs, puts it together and signs it         |
| `check.sh`     | The whole trial on a Mac: test, build, install, record, update, record, remove  |

It is made for macOS 12 and newer, on Apple silicon and Intel. It is no kernel extension: Core
Audio runs it in a separate process with few rights.

## In the app

```rust
use quell_feed::{Feed, State};

if quell_feed::state() == State::Missing {
    // Asks for the password of an administrator, and takes some seconds.
    quell_feed::install(&resources.join("Quell Microphone.driver"))?;
}
if quell_feed::is_in_use() {
    let feed = Feed::open(move |samples| {
        // One channel at 48 kHz, mostly 480 samples at a time. No locks and no allocation in here.
        cleaned.pop_into(samples);
    })?;
    // The microphone is live until `feed` is dropped.
}
```

| `state()`      | What it means                                   | What to offer                         |
| -------------- | ----------------------------------------------- | ------------------------------------- |
| `Missing`      | There is no driver                              | Install it                            |
| `Ready`        | Apps can choose the microphone                  | Removal, or an update if there is one |
| `NeedsRestart` | Core Audio has not taken notice of a change yet | A restart of the Mac, if it stays so  |
| `Refused`      | It has left the driver out at the last start    | Removal, or to install it once more   |

After an update that needs a restart, the old driver goes on working until then, and so does
`Feed::open`.

- **Never record from it.** Quell would hear itself. Leave the device with the UID
  `MICROPHONE_UID` out of every list, and do not follow the default input if that is it.
- **Open the feed only while `is_in_use()`,** and close it some seconds after. As long as a feed is
  open, the Mac does not go to sleep by itself, and as long as Quell records from the real
  microphone, macOS shows its orange dot.
- **Install and remove on a thread of their own.** Both wait for the person and then for Core Audio,
  up to half a minute. Core Audio starts again, which interrupts all sound on the Mac for about a
  second, so stop the live sound and drop the feed before.
- **Ask `is_running()` now and then.** It is false for good once Core Audio has been started again,
  by Quell or by the installer of another driver. Then open a new feed.
- **Expect two clocks.** The feed runs by the clock of the Mac, a real microphone by its own
  crystal. Over an hour they can be some hundred milliseconds apart, so whoever connects the two has
  to stretch or shrink the sound a little.
- **Let the main thread run its loop.** That is where Core Audio tells a program about changes. An
  app with windows does it anyway. A program without them has to do what `quell-check` does first of
  all.
- **The driver has a version of its own**, in `driver/Cargo.toml`. An update is due if
  `installed_version()` differs from `version(bundle)` of the driver inside the app, and
  `install` does it. Raise the number whenever the driver changes, and only then, because each
  update asks people for their password.

The driver travels inside the app. With Tauri this is a matter of its configuration:

```json
"macOS": {
  "minimumSystemVersion": "12.0",
  "signingIdentity": "-",
  "entitlements": "Entitlements.plist",
  "files": {
    "Resources/Quell Microphone.driver": "../macos-driver/target/bundle/Quell Microphone.driver"
  }
}
```

The app itself has to say what it wants a microphone for (`NSMicrophoneUsageDescription` in its
`Info.plist`). Tauri also turns on the hardened runtime. With that, macOS never asks people for the
microphone and hands out nothing but silence, unless `Entitlements.plist` has
`com.apple.security.device.audio-input` set to true.

A cargo workspace around this folder has to name it in `exclude`, since it is one of its own.

## Build it

On a Mac with Apple's command line tools:

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
./bundle.sh                          # makes target/bundle/Quell Microphone.driver
./bundle.sh folder icon.icns         # somewhere else, and with a picture for apps to show
APPLE_SIGNING_IDENTITY="Developer ID Application: …" ./bundle.sh
```

The last one is for a certificate in the keychain, and prepares the driver for notarization as part
of the app. Tauri reads the same variable. Without it, the signature is an ad hoc one: it keeps the
files from being changed, but does not say who has made them.

## Try it out

- **On any system,** `cargo test --workspace` tries the logic. A stand-in for Core Audio's server
  calls the driver through its table of functions, asks for every property in every scope, makes
  wrong requests, and lets two apps record an hour of sound by a clock that the test turns.
- **With clang and a macOS SDK,** `QUELL_MACOS_SDK=…/MacOSX.sdk cargo test -p quell-microphone
  --test headers` compares every constant, structure and function with Apple's headers. On a Mac,
  the first command does this by itself.
- **With nightly Rust,** `MIRIFLAGS=-Zmiri-ignore-leaks cargo +nightly miri test -p
  quell-microphone` looks for mistakes in the unsafe code.
- **On a Mac,** `./check.sh` runs the tests, builds the driver, installs it, and tries the real
  thing: delay, level, gaps, silence before and after, two apps at once while a third one has a
  call, and an update to another version.
- **On GitHub,** `.github/workflows/macos-microphone.yml` runs the first on Linux, and `check.sh` on
  macOS 15, 26 and 27.

`check.sh` needs `sudo` and is over in a few minutes. If something goes wrong it prints what macOS
has to say about it. Its parts can be run one by one:

```sh
sudo target/release/quell-check install "target/bundle/Quell Microphone.driver"
target/release/quell-check list      # what Core Audio knows about the two devices
target/release/quell-check sound     # plays numbered samples, records them and counts
sudo target/release/quell-check remove
```

`sound` records, so macOS asks whether the terminal may use the microphone.

## How the driver works

Core Audio gets two devices from it: the microphone, and a hidden output that Quell plays into. What
is played at one sample time is recorded 256 frames later.

**One time line.** Both devices take the time from the clock of the Mac, counted from the moment
that the driver was loaded, and every time stamp is computed from that moment, so no error adds up.
The clock never stops and never starts over. That way both devices agree without having to talk to
each other.

**A ring that cannot repeat itself.** Between the two lies a ring of 0.7 seconds. Each slot holds a
sample and the round in which it was written, both in one atomic number. A reader sees whether a
slot is from this round, and otherwise takes silence. So nobody hears old sound when Quell pauses,
ends or crashes; any number of apps can record at once; and nobody ever waits for a lock.

**Old sound stays out.** Core Audio itself keeps what Quell plays in a buffer of a third of a
second, and takes it from there again if Quell is late with the next block, or hangs. The driver
compares what it gets with what it got one round before, and makes silence of what is the same to
the last bit. A tone that fits into that buffer without a remainder, of 750 Hz for example, does not
get through for that reason. Voices do.

**A fixed delay of 256 frames**, 5.3 ms. Core Audio plays ahead of time and records behind it, so
none at all would do if every thread were always on time. This is by how much Quell may be late
before there is a gap. The microphone reports it, so that apps can take it into account.

**One channel.** So have the microphones of Macs, headsets and earphones, and call apps are at home
with it. Of two channels, some apps would take the left one and others the sum.

**48 kHz and nothing else.** Call apps work with it, and Core Audio converts for the others, as it
does for headsets, which have but one rate as well. A choice would have to change both devices at
once, in the middle of a call.

**It can be the default microphone, but never becomes it by itself.** Many apps only offer the
default one, so people need the choice. macOS likes to switch to a new device on its own, therefore
`install` watches for a second and switches back. The hidden output can neither be chosen nor become
the default.

**No volume, no mute button.** Some call apps turn microphones up and down by themselves. This one
they leave alone.

**Installed by a script with an administrator's rights.** `install` copies the driver to a place
that root can read, and runs one script by way of AppleScript's `do shell script … with
administrator privileges`, which shows Apple's own dialog. Every word of the command is quoted by
AppleScript itself, and what the script deletes is written out in it. While the person types the
password, the copy lies where other programs can write. So the script also gets a digest of the
driver, taken from the app before, and refuses anything else. It makes the new driver ready next to
the folder, checks its signature, and only then swaps it in, since macOS refuses files whose
contents have changed in place. Then it ends Core Audio's server, by force if it does not listen
within three seconds; launchd starts it again at once. (`launchctl kickstart -k` is refused since
macOS 14.4.) Helpers of the newer kind need a Developer ID, and the older function for this is
deprecated.

**The version is part of the model.** The app has to know whether Core Audio runs the driver that is
installed or still an older one. Core Audio does not pass on the firmware version of a device. So
the hidden output says that its model is "QuellMicrophoneFeed 0.1.0".

No line of it was copied or translated from another driver. BlackHole, the best known one, is under
the GPL, and Quell is under MIT.

## If the microphone does not appear

1. `quell-check list` tells whether Core Audio has the driver, and in which version.
2. Restart the Mac. Core Audio looks for drivers only when it starts, and Apple's own instructions
   ask for a restart.
3. Look at what is installed, and at what the system says. A driver that has been loaded greets with
   "Quell Microphone 0.1.0 is loaded":

   ```sh
   codesign --verify --strict --verbose=2 "/Library/Audio/Plug-Ins/HAL/Quell Microphone.driver"
   sudo log show --last 10m --info --predicate \
       'eventMessage CONTAINS[c] "quell" OR process CONTAINS "Core Audio" OR process == "amfid"'
   ```

4. Take it away and install it anew. On macOS 26 this has [helped with others][sonarworks], too,
   even with one that has a Developer ID.

By hand, the driver comes off a Mac like this:

```sh
sudo rm -rf "/Library/Audio/Plug-Ins/HAL/Quell Microphone.driver"
sudo killall coreaudiod
```

If there is only silence, no app is playing into the feed, or macOS does not let the recording app
use microphones (*System Settings > Privacy & Security > Microphone*).

## What macOS asks of people

Quell is signed, but ad hoc: there is no Apple Developer ID behind it. What follows is what Apple
and others have written about that by December 2026. On GitHub's Macs, with macOS 15, 26 and 27, the
driver installs, updates and works, but those Macs have System Integrity Protection turned off and
do not mark what they download. So this part is still to be seen on an ordinary Mac.

### The first start

A browser marks what it downloads, and macOS refuses to open an app with that mark unless Apple
knows who made it. People can overrule that, once for each download:

- **macOS 12:** Control-click Quell, choose *Open*, and *Open* again. Or, after a refusal, go to
  *System Preferences > Security & Privacy > General* and press *Open Anyway*.
- **macOS 13 and 14:** The same, but the button is in *System Settings > Privacy & Security*.
- **macOS 15, 26 and 27:** The Control-click no longer helps. Open Quell, and press *Done*, not
  *Move to Trash*, when macOS refuses. Within an hour go to *System Settings > Privacy & Security*,
  scroll down to *Security*, press *Open Anyway*, type the password and confirm.

If macOS calls the app damaged and there is no *Open Anyway*, its signature is broken or missing.
That is a fault of the build, which `codesign --verify --deep --strict Quell.app` shows.

Programs like `curl` do not mark what they download, so an app that was installed by a script opens
at once.

### Afterwards

1. **The driver:** one dialog for the password of an administrator, with Quell's reason in it. Its
   title says that *osascript* wants to make changes, for that is the program that asks. macOS does
   not check the driver as a download, since the mark is not copied along.
2. **The microphone:** macOS asks once whether Quell may use it, and once more for every other app
   that records, as with any microphone.
3. **After an update of the app**, macOS asks for the microphone again. It knows an app with an ad
   hoc signature only by its exact contents.

### Does macOS load such a driver at all?

Two projects write that it does, each on the Mac on which the driver was built: [Orra][orra] on
Apple silicon, and the [driver for a Xone:4D][xone] on an Intel Mac with macOS 15.7, without any
change to System Integrity Protection. A driver out of a download differs from theirs only by the
mark of the download, and `install` does not copy that. [Noican][noican] on the other hand writes
that macOS 15 and newer take only drivers with a Developer ID, but not how that was found out. Apple
promises neither. GitHub's Macs cannot settle it, for their protection is off.

If `state()` is `Refused`, that Mac does not take it. What is left then is a driver with a Developer
ID, or a virtual cable that has one, such as [BlackHole][blackhole].

### What a certificate would change

|                              | Ad hoc, as it is now         | A certificate of one's own | Developer ID and notarization   |
| ---------------------------- | ---------------------------- | -------------------------- | ------------------------------- |
| Price                        | nothing                      | nothing                    | [99 US dollars a year][program] |
| First start after a download | detour by the settings       | the same detour            | one question: *Open?*           |
| Microphone after an update   | macOS asks again             | stays allowed              | stays allowed                   |
| The driver                   | most likely loads            | most likely loads          | loads as Apple intends it       |
| Homebrew's own collection    | [does not take it][homebrew] | does not take it           | takes it                        |

A certificate of one's own is worth having even without Apple. It costs nothing, and spares people a
question with every update. It has to stay the same for good, and to be kept as a secret of the
repository.

For a Developer ID, `APPLE_SIGNING_IDENTITY` is all that has to be set here; `bundle.sh` then adds
the time stamp and the hardened runtime that notarization asks for. Tauri notarizes the app together
with the driver inside if it finds `APPLE_ID`, `APPLE_PASSWORD` and `APPLE_TEAM_ID`.

## Known risks

- Restarting Core Audio while sound was playing is said to have crashed [a Mac with a T2 chip][t2],
  according to one report. Quell only does it when people install, update or remove the driver.
- The sound check counts single samples, so it finds gaps on a Mac that is very busy, and one of
  GitHub's is. When an app is late there, Core Audio repeats what it played a third of a second
  before, for a hundredth of a second: its own buffer still holds that.

## Sources

- Apple: [Creating an Audio Server Driver Plug-in][apple-plug-in],
  [Safely open apps on your Mac][apple-open], [Updates to runtime protection in macOS
  Sequoia][apple-sequoia]
- The Eclectic Light Company: [Gatekeeper and notarization in Sequoia][light-sequoia], [Living
  with(out) notarization][light-without], [What's happening with code signing and future
  macOS?][light-future], [How can you run code that hasn't been notarised?][light-run]
- Tauri: [macOS code signing][tauri]
- Unit 42: [Which downloads get the mark][unit42]
- Projects that found out about the microphone: [the question that comes back][yarg] with every ad
  hoc signature, and [the one that never comes][codync] without the entitlement

[apple-open]: https://support.apple.com/en-us/102445
[apple-plug-in]: https://developer.apple.com/documentation/coreaudio/creating-an-audio-server-driver-plug-in
[apple-sequoia]: https://developer.apple.com/news/?id=saqachfa
[blackhole]: https://github.com/ExistentialAudio/BlackHole
[codync]: https://github.com/leepokai/Codync/issues/44
[homebrew]: https://docs.brew.sh/Acceptable-Casks
[light-future]: https://eclecticlight.co/2026/01/17/whats-happening-with-code-signing-and-future-macos/
[light-run]: https://eclecticlight.co/2026/08/11/how-can-you-run-code-that-hasnt-been-notarised/
[light-sequoia]: https://eclecticlight.co/2024/08/10/gatekeeper-and-notarization-in-sequoia/
[light-without]: https://eclecticlight.co/2024/10/01/living-without-notarization/
[noican]: https://github.com/lightsound/noican-driver
[orra]: https://github.com/db-ol/Orra
[program]: https://developer.apple.com/programs/enroll/
[sonarworks]: https://support.sonarworks.com/hc/en-us/community/posts/35929512552978-Fixing-CoreAudio-driver-went-missing
[t2]: https://github.com/bitgapp/eqMac/issues/1051
[tauri]: https://v2.tauri.app/distribute/sign/macos/
[unit42]: https://unit42.paloaltonetworks.com/gatekeeper-bypass-macos/
[xone]: https://github.com/Mehdalon/xone4d-mac-driver
[yarg]: https://github.com/YARC-Official/YARG/issues/1695
