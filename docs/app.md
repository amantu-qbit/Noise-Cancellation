# Guide to the app

Quell stands between your microphone and your call. It takes the noise and the
echo of your loudspeakers out, makes your voice sound better, and hands it to a
second microphone. While Quell runs, that one is the default microphone of your
computer, so that every app hears it.

[Install](#install) · [Set it up](#set-it-up) · [In your call
app](#in-your-call-app) · [The window](#the-window) · [Recordings](#recordings)
· [Privacy](#privacy) · [When something does not
work](#when-something-does-not-work) · [Remove it](#remove-it)

## Install

Every file is on the [page of the latest
release](https://github.com/amantu-qbit/quell/releases/latest).

Windows and macOS warn about programs whose maker has not bought a certificate.
Quell has none yet, so both will warn you, and both let you go on. If you would
rather not take our word for it, [check the file](#check-a-file) first.

### Windows

Windows 10 or 11.

1. Open `Quell-windows-x64-setup.exe`, or on a computer with an ARM processor
   `Quell-windows-arm64-setup.exe`.
2. If a blue window says *Windows protected your PC*, click *More info*, then
   *Run anyway*.

It is installed for you alone and needs no administrator. If Windows blocks it
without offering a way on, *Smart App Control* is switched on, which only lets
programs with a certificate start. We do not advise switching that off for
Quell.

### macOS

macOS 14.2 or newer, on Apple silicon or Intel.

1. Open `Quell-macos.dmg` and drag Quell into the Applications folder.
2. Open Quell. macOS says that it can't check it. Click *Done*.
3. Open System Settings, *Privacy & Security*, scroll down and click *Open
   Anyway*. The button is there for an hour after step 2.

On macOS 14 it is shorter: hold Control, click Quell, and choose *Open*.

### Linux

Any desktop with PipeWire or PulseAudio, which is nearly all of them.

Debian 12 or newer, Ubuntu 22.04 or newer, Mint and others of the family:

```bash
sudo apt install ./Quell-linux-x86_64.deb
```

Fedora and its relatives:

```bash
sudo dnf install ./Quell-linux-x86_64.rpm
```

Everything else, without installing anything:

```bash
chmod +x Quell-linux-x86_64.AppImage && ./Quell-linux-x86_64.AppImage
```

For ARM computers the names end in `aarch64` instead of `x86_64`.

### Check a file

Every release has a file `SHA256SUMS.txt`. With the [command line program of
GitHub](https://cli.github.com) you can go further and prove that a file was
built from this repository, by its workflow, and by nobody else:

```bash
gh attestation verify Quell-macos.dmg --repo amantu-qbit/quell
```

## Set it up

The first time, Quell walks you through it.

**Your microphone.** Pick the one you talk into, and say something: you will
see your voice, dark, among the thin ridges of the noise. A Mac asks whether
Quell may use the microphone.

**The Quell microphone.** Other apps can only hear what the system shows them
as a microphone, so there has to be one that Quell can speak into.

|  |  |
| --- | --- |
| **Linux** | Quell makes it whenever it starts. There is nothing to do. |
| **macOS** | One click and your password, once. Quell then puts a small driver of its own into `/Library/Audio/Plug-Ins/HAL`. For a second or two all sound of the Mac stops, because the sound system has to start anew. |
| **Windows** | One click, once. Windows asks whether VB-Audio may change your computer: their driver [VB-CABLE](https://vb-audio.com/Cable/), which comes with Quell, carries the sound. If Quell says so, restart the computer. |

*VB-CABLE by VB-Audio ([www.vb-cable.com](https://www.vb-cable.com)) is
donationware: if you find it useful, please support it.* VB-Audio says that it
works on ARM computers as well. We have not tried that.

**The echo of your loudspeakers.** To take out what your loudspeakers play,
Quell has to know what that is. A Mac asks whether Quell may *record system
audio*; nothing else of what the Mac plays is used or kept. If you say no,
everything works except for the echo. Windows and Linux do not ask.

## In your call app

Most apps use the default microphone of the computer until you tell them
otherwise. While Quell runs, that is its own, so **there is nothing to do**:
Discord, Zoom, Teams, your browser and your games hear your clean voice. When
you quit Quell, your own microphone is the default again. If your computer
switches to a new headset, Quell listens to that one. And if Quell cannot use
your microphone, your apps get it back after a few seconds.

**If you once picked a certain microphone in an app**, it keeps to that. Choose
*Default* there, or the one that Quell speaks into: on Windows its name is
**CABLE Output (VB-Audio Virtual Cable)**, on macOS and Linux **Quell
Microphone**. Once is enough. This table says where, and also where to switch
off the noise removal of the app itself: once is enough there, too, and twice
makes a voice thin.

| App | Microphone | Its own noise removal |
| --- | --- | --- |
| Zoom | Settings, Audio, Microphone | Settings, Audio, Microphone modes: Original sound for musicians |
| Teams | Settings, Devices, Microphone | Settings, Devices, Noise suppression: off |
| Google Meet | Settings, Audio, Microphone | Settings, Audio, Noise cancellation: off |
| Slack | Preferences, Audio & video, Microphone | Preferences, Audio & video, noise suppression: off |
| Discord | User Settings, Voice & Video | User Settings, Voice & Video, Noise Suppression: None |
| Webex | Settings, Audio, Microphone | Settings, Audio, Smart audio: Music mode |
| Telegram | Settings, Speakers and Camera, Microphone | cannot be switched off |
| Signal | Settings, Calls, Microphone | has no switch |

These names change now and then, and we have not tried every version of every
app.

WhatsApp says that it does not work with virtual microphones.

## The window

On the left of the picture is what your microphone hears: thin magenta ridges
are noise, dark shapes are your voice. At the upright line Quell takes the
noise out, and what is right of it goes to the others.

- **Off and On.** While Quell is off, others hear your microphone as it is,
  noise and all. Your call goes on, so you can switch at any time.
- **The diamond on the line** sets how much is taken out. At the top nothing
  but your voice is left. Further down some of the room stays, which sounds
  more natural when it is not very loud.
- **Take out loudspeaker echo** is for calls without headphones: the others no
  longer hear themselves coming out of your loudspeakers. With headphones on
  you can leave it on: Quell notices that there is no echo.
- **Make my voice sound better** evens out what your microphone does to your
  voice. Quell listens to how you sound, and takes away boom and mud, softens a
  sharp s and brings you to the same comfortable loudness, whether you sit
  close or lean back. The loudness is right after a few seconds of talking, the
  rest after about ten. A good microphone is left almost as it is. This is
  meant for one person at one microphone, not for music.
- **Only my voice** is for a room with other people, a television or music. It
  is off at first. Quell learns how loud you are, and goes silent when nothing
  but voices that are much softer than yours can be heard. That works best with
  the microphone close to you, as on a headset. Somebody right beside you is
  still heard, and so is everybody while you talk yourself. If you whisper all
  of a sudden, you are cut off, and a word that begins very softly may lose a
  little of its beginning. *Files* are cleaned without it.
- **Use Quell in every app** makes the Quell microphone the default one of your
  computer while Quell runs. Switch it off if you would rather pick it in each
  app by hand. If another program insists on a microphone of its own, Quell
  gives way and switches this off by itself.
- **Hear yourself** plays to you what the others get. Put headphones on first:
  loudspeakers may howl, because Quell leaves your own voice alone then.
- **Hear the difference** records you for six seconds and lets you flip between
  before and after.
- **Clean sound goes to** is *Your call app*, unless you want it to go to
  another output, such as a cable of your own.

You can close the window. Quell stays next to the clock, or in the menu bar of
a Mac, and goes on working. The settings have a switch for that, and one for
starting Quell with the computer.

### Every noise, or only steady noise

By default Quell takes out **every noise**: typing, dogs, music, the murmur of
a café. That is done by a small neural network. **Steady noise only**, in the
settings, does without it: fans, hiss and traffic go, sudden noises stay, and
the computer has less to do.

It does not take out other people who talk near you. To Quell that is a voice
like yours. If they are farther away than you, switch on *Only my voice*.

## Recordings

Drop audio or video files on the page *Files*, or choose them. Quell cleans
them one after the other, shows how much quieter the noise has become, and lets
you compare before you save. The originals stay as they are. What you have not
saved is gone when you quit Quell.

It reads WAV, MP3, M4A and AAC, FLAC, Ogg Vorbis, Opus, AIFF and CAF, the sound
of MP4 and MKV videos, and saves WAV.

## Privacy

- The microphone is open only while an app uses the microphone of Quell, while
  the window is on show, or while you record a trial or have chosen another
  output. Otherwise it is closed, and the light that some systems show for it
  is off.
- Nothing leaves your computer. Quell has no account, sends no statistics, and
  does not look for updates by itself.
- Recordings are cleaned in a private folder, which is emptied when you quit
  Quell.

## What it costs

- **Time.** The others hear you a little later: by about 65 to 85 milliseconds
  on Linux and macOS, and by about 165 on Windows, some 100 of which pass in
  VB-CABLE. Up to 50 more come on top if that is what it takes to catch the
  echo of your loudspeakers. A computer that is so busy with other work that it
  keeps holding up the sound needs another 10 to 50, and 75 at the most, or your
  voice would break off each time. On Linux up to 50 more can wait for the
  device then.
- **Work.** Cleaning your voice takes less than 1 % of one processor core
  during a call, and nothing in between. Passing the sound on comes on top, and
  drawing the window while it is on show takes more than either.
- When an app begins to use the microphone, it takes a third to half a second
  until the first sound comes. With a Bluetooth headset it can be longer.

## When something does not work

**The others do not hear me.** Is Quell running? Its microphone is silent, or
on Linux not there at all, while it is not. Does the call app use the default
microphone or that of Quell, and is it not muted there? Does the picture move
while you talk? If it stays flat, choose another microphone in Quell, or look
whether yours has a switch.

**The others still hear noise.** The heading should say *Quell is on*. Look
which microphone the call app uses. It should be *Default* or that of Quell,
and *Use Quell in every app* should be on.

**The others hear themselves.** Switch *Take out loudspeaker echo* on. On a Mac
look into System Settings, *Privacy & Security*, *Screen & System Audio
Recording*: Quell has to be allowed to record system audio there. It does not
work with a headset or device that is microphone and loudspeaker in one, but
with those there is rarely an echo. The first words of an echo may still get
through while Quell learns your room, or when you pull out your headphones.

**I hear myself, and the others hardly hear me.** Another program plays your
microphone back to you: *Listen to this device* in Windows, a program for
recording, or that of your mixer or headset. To Quell this is an echo, and it
takes your voice out with it. Switch that off, or *Take out loudspeaker echo*.

**The others hear what my computer plays.** On Windows this happens when the
cable has become the output for everything. Quell warns you then and opens the
sound settings: choose your own loudspeakers there.

**Quell does not hear my microphone.** The system may forbid it: on Windows
under *Privacy & security*, *Microphone*, on macOS under *Privacy & Security*,
*Microphone*. An app that uses the microphone for itself alone has to be
closed.

**Only one of the inputs of my interface is heard.** Quell uses the first two
inputs. Later ones often carry what the computer plays, and nobody in a call
should hear that.

**The microphone of Quell is not in the list of my call app.** Restart the call
app: many look only once. On Windows, restart the computer if you have just added
the microphone.

**macOS does not load the microphone.** The driver is not signed by a known
developer. We have seen it work on macOS 15 to 27, but not on every Mac. A free
cable driver such as [BlackHole](https://existential.audio/blackhole/) can take
its place: choose it under *Clean sound goes to*, and as the microphone in your
call app.

**All apps are silent, and Quell is not running.** It has ended without tidying
up, and its microphone is still the default one. Start Quell and quit it again:
it remembers which one was yours.

**My voice sounds thin, or its beginnings are soft.** Switch off the noise
removal of the call app itself. Move the diamond down a little. If you like the
sound of your microphone as it is, switch *Make my voice sound better* off.

If none of this helps, [tell us about
it](https://github.com/amantu-qbit/quell/issues), with your system
and the app you were calling with.

## Remove it

**Windows**: Settings, Apps, Quell, *Uninstall*. The cable is VB-Audio's: to
remove it as well, first press *Remove it* below the microphone in the settings
of Quell, and then *Remove Driver*.

**macOS**: first Settings, *Remove it* below the Quell microphone, then drag
Quell from the Applications folder into the Bin.

**Linux**:

```bash
sudo apt remove quell
```

or

```bash
sudo dnf remove quell
```

Its settings are kept in `%APPDATA%\io.github.amantu-qbit.quell` on Windows,
`~/Library/Application Support/io.github.amantu-qbit.quell` on macOS and
`~/.config/io.github.amantu-qbit.quell` on Linux.
