# Changes

## 0.4.0 (26 December 2026)

- **Fewer mouse clicks get through.** The neural network is twice as deep and newly trained. In
  recordings of 569 people who clicked with their own mice, 8.8 % of the clicks between words are still
  clearly heard with echo removal, instead of 12.8 %, and 8.6 % instead of 11.9 % without it. Loud ones
  still come through at times: about one in five of the loudest.
- High voices, such as those of children, lose much less, and so do soft consonants in languages other
  than English. Less is left of fans, and without echo removal of music and barking as well.
- After a bump against the microphone a very quiet voice is back sooner.
- The network takes about 60 % more time. In the app that is still less than 1 % of one processor core.
- **Servers:** a core carries about a third fewer streams with the neural model, and each needs 16 KiB
  more memory. So `quelld` accepts 130 streams per worker thread unless told otherwise, not 200, and 60
  instead of 100 on processors without AVX2. `--max-streams` still sets any other number.
- With noise removal limited to 24 dB, speech in noise scores slightly worse than before (PESQ 2.52
  instead of 2.56). Next to loudspeakers whose echo is three times as strong as the voice, the voice
  breaks off a little more often.

## 0.3.0 (25 December 2026)

- **Only my voice**, a new switch for a room with other people, a television or music. Quell goes silent
  while nothing but voices much softer than yours can be heard. It is off at first, and works best with
  the microphone close to you. Somebody right beside you is still heard, and so is everybody while you
  talk yourself. It is `--only-near` on the command line, `only_near` on the server and in the Rust
  library, and `quell_set_only_near` in the C library.
- *Hear the difference*: right after a change of what is taken out, on a computer that stood still for a
  moment, the sound after could be a hundredth of a second out of step with the sound before.

## 0.2.2 (25 December 2026)

- **Your voice stays whole when you wear headphones.** While others talked, the echo removal took
  short pieces out of your voice, several times a minute, because it expected an echo even where there
  was none. Now Quell notices that your microphone does not hear what is played, and leaves your voice
  alone. With loudspeakers it takes fewer pieces out as well. If you pull the headphones out in the
  middle of a call, it takes a second or two until the echo is gone.
- *Hear yourself* no longer cuts pieces out of the voice of somebody who wears headphones.
- When you speak more softly for a while, your voice no longer drops and jumps back. After a bump
  against the microphone a quiet voice is soon as loud as before. A sudden shout no longer sounds
  crushed. In return, somebody else in the room who talks a little more softly than you is heard
  better than before.
- Without the voice enhancement the app no longer clips a loud voice either.
- Fewer holes in the sound on a busy computer. Quell remembers for longer that it was held up and keeps
  a little more sound in reserve, and hides the holes that are left. On a computer that is never that
  busy nothing gets slower.
- Windows: Quell loses nothing of what you say when the computer holds it up for a moment, and what the
  others hear has fewer holes. They hear you about 10 milliseconds later for that.
- Linux: a busy computer tears fewer holes into your voice.
- macOS: after a moment in which the computer could not keep up, the recording of what the loudspeakers
  play could stay silent, and the others heard their echo from then on. Quell notices that now and
  begins a new recording.
- Microphones on an interface with an open second input: sentences no longer begin too softly after a
  pause, and hum on that input no longer makes your voice louder and softer. A voice that a device
  delivers twice, once upside down, no longer comes and goes.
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
