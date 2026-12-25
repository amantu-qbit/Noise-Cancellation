# What the window and the engine say to each other

The window (`ui`: HTML, CSS and plain JavaScript modules) talks to the Rust side through
`ui/bridge.js`: `call(name, args)` returns a promise, `on(name, handler)` listens. In a browser
`dev/simulator.js` takes the place of the engine.

The window decides nothing and remembers nothing but what is on the screen, such as which page is
open. It draws the state that it is told, and asks for changes. When a change has come about, the
state says so.

## Events

| Event | What it brings |
|---|---|
| `state` | The whole state, whenever any of it changes. The first one is the answer to `greet` |
| `meter` | About 30 times a second while Quell is on and hears the microphone: when `live.status` is `running`, and also when it is `error` with the code `no_output`. None while the window is hidden |
| `playback` | `{ id, position }` while a file plays, position from 0 to 1 |
| `quit` | Somebody wants to quit, from the menu of the icon or with Command-Q, while clean recordings are not saved. The window asks, and calls `quit()` if that is the answer |
| `drag` | `enter`, `leave` or `drop`: files are held over the window. Dropped files are added by the Rust side |

States come in the order in which things happen, about 30 times a second at the most.

## The state

| Field | Meaning |
|---|---|
| `version`, `platform` | Of the app; `windows`, `macos` or `linux` |
| `live.on` | What the person wants: the noise out, or left in. Apps that use the Quell microphone get sound in both cases, so nobody falls silent who switches it off in the middle of a call |
| `live.status` | What is the case: `off`, `waiting`, `starting`, `running`, `error`. `waiting`: it is on, but nobody needs the microphone, so it is closed until an app uses the Quell microphone. While the window is on show and `live.on` is true, the microphone is open, because the window shows what Quell hears |
| `live.error` | `null` or `{ code, message }`. Codes: `permission`, `asking` (macOS shows its question about the microphone), `no_microphone`, `microphone_lost`, `no_output`, `busy`, `other`. The message is a sentence for the person, and names the device if there is one. The engine keeps trying: when the reason is gone, the error goes as well. There may be an error while `live.on` is false: the trial or a file could not be recorded or played, which the next action takes away, or an app uses the Quell microphone and gets no sound. And there may be one while `live.status` is `running`: others hear the person, but something else went wrong, such as playing a file or listening. The next action takes that away, too |
| `live.input` | Id of the chosen microphone, or `null` for the one the system uses. While `every_app_active` is true that is the one it used before; the one in question is marked `default` in `devices.inputs` in any case |
| `live.output` | `null` for the Quell microphone, or else the id of an output that the clean sound is played to |
| `live.every_app` | What the person wants: the Quell microphone is the default one of the system while Quell runs, so that every app uses it that was not told to use a certain one. On at first. Quell itself switches it off if somebody makes another microphone the default twice within ten seconds, by hand or with a program. One that has just been plugged in does not count as the second time |
| `live.every_app_active` | Whether it is the default right now. If `every_app` is true and this is not, there may be a reason that the state tells: the clean sound goes to an output (`live.output`), the Quell microphone is not `ready`, there is no other microphone, or `live.error` says why nothing can be recorded, also while `live.on` is false. In that last case the place is given back after three seconds, so that apps can use the usual microphone themselves, and taken again as soon as recording works. If none of these is the case for more than some seconds, the system has refused, and the person has to pick the Quell microphone by hand |
| `live.limit_db` | The most by which noise is lowered, 6 to 60. 60 stands for all of it |
| `live.echo`, `live.echo_active` | Take out what the loudspeakers play; whether that is really happening. It is not if they cannot be recorded, stand still, or are heard earlier than Quell can know what they play |
| `live.voice` | Make the voice sound better than the microphone lets it: a more natural tone, and a level that is neither too low nor too high. On at first. The engine adapts to the voice and the microphone while somebody speaks: the level is right after about three seconds, the tone after about ten. What it has learned about each microphone it keeps until the app ends. Files are cleaned in the same way if it is on when the work on them begins |
| `live.only_mine` | Hold back others in the room while the person pauses, if they are well softer than that one, and a television or a song as well. Off at first. It takes half a second of speech until the engine knows how loud the person is. Files are cleaned without it: there everybody may matter |
| `live.model` | `neural`: every noise. `statistical`: steady noise only, with a fraction of the work |
| `live.listening` | The person hears the clean sound. Ends with `live.on`, when the window closes, and when there is nothing to listen with, which `live.error` then says. If the person has already heard something, that takes five seconds without an output, since outputs often come back; until then it stays true without an error |
| `names.input`, `names.output` | Names of the chosen devices, also while they are not connected. `null` if none was chosen or the name is not known |
| `devices.inputs[]`, `devices.outputs[]` | `{ id, name, default, kind }`. Kinds: `builtin`, `headset`, `usb`, `bluetooth`, `virtual`, `other`. The Quell microphone is never among them |
| `microphone.state` | Of the microphone that other apps pick: `ready`, `missing`, `installing`, `needs_restart`, or `refused`: macOS does not load it, not even after a restart, so all that is left is to remove it or to try once more |
| `microphone.name` | What it is called in other apps |
| `microphone.in_use` | Whether an app records from it right now |
| `microphone.method` | `builtin` (Linux: made on the fly, always there), `driver` (macOS: installed once, with a password), `cable` (Windows: a free cable driver by somebody else, whose setup comes with the app) |
| `microphone.outdated` | macOS: a newer one has come with the app. `microphone_install` puts it in place |
| `microphone.included` | Whether the app has brought along what `microphone_install` needs. `false` on Windows if the setup of the cable is missing, as in a build without `tauri.cable.conf.json`: then the person has to get it |
| `microphone.plays_system` | Windows: the computer plays its own sound into the cable by mistake, so the person does not hear it and everybody in a call does. Quell puts that right by itself once per start. So this is true only if that was not possible, or if somebody has done it again, and then it is for the sound settings |
| `trial` | `{ state, seconds, position, side, before[], after[] }`. States: `idle`, `recording`, `ready`, `playing`. Position from 0 to 1. Sides: `before`, `after` |
| `files[]` | `{ id, name, duration, state, progress, error, removed_db, saved, before[], after[] }`. States: `waiting`, `working`, `done`, `failed`. The duration in seconds is `null` until it is known. What is not `saved` is gone when the app ends. A file that is `done` may have an `error` as well, if it could be read only in part |
| `playing` | `null` or `{ id, side }`: the file that plays |
| `settings` | `{ autostart, keep_in_tray, start_on, theme, first_run_done }`. Themes: `system`, `light`, `dark` |

`before` and `after` are up to 400 peaks for a picture of the recording, as amplitudes from 0 to 1.
They grow while it is recorded or cleaned. (On the way they travel separately, as `pictures`, and only
when they have changed; `bridge.js` puts them in their places.)

A `meter` is `{ input, output, removed, speech, before[48], after[48] }`. The first two are levels in dB
of full scale, from -90 to 0; `removed` says by how many dB the noise is lowered; `speech` is from 0 to 1.
The bands go from 80 Hz to 12 kHz. Their loudness is linear in dB: 0 stands for -85 dB, 1 for -20 dB.

## Calls

A call resolves when it is done, or for most things as soon as they are on their way. It rejects with a
sentence for the person.

| Call | What it does |
|---|---|
| `greet()` | The window is there: it is told the state, and from then on whatever is new |
| `set_live({ on })`, `set_limit({ db })`, `set_echo({ on })`, `set_voice({ on })`, `set_only_mine({ on })`, `set_model({ model })`, `set_listening({ on })` | |
| `set_every_app({ on })` | Make the Quell microphone the default of the system, or give that place back. It is given back as well whenever Quell ends. What has come of it is in `live.every_app_active` |
| `choose_input({ id })`, `choose_output({ id })` | `null` as in the state |
| `trial_record()` | Records for `trial.seconds`, also while Quell is off |
| `trial_play({ side, position })`, `trial_side({ side })`, `trial_stop()`, `trial_clear()` | The side changes while it plays, without a gap |
| `microphone_install()`, `microphone_remove()` | macOS: ask for a password, and resolve when it is there or gone. Reject if nobody types it. Linux: at once. Windows: run the setup of the cable, after Windows has asked; to remove it, the person presses a button in the window of the setup. Reject if it has not come along |
| `microphone_check()` | Look now whether it is there. When this resolves, the state says so |
| `files_pick()`, `files_add({ paths })`, `file_remove({ id })` | The first one opens a dialog. Removing also ends the work on a file |
| `file_play({ id, side, position })`, `file_side({ side })`, `file_stop()` | |
| `file_save({ id })` | Asks where to. Resolves to whether it was saved |
| `files_save()` | Asks for a folder, and saves all clean files that are not saved yet. Resolves to their number |
| `file_reveal({ id })` | Shows a saved file in its folder |
| `set_setting({ name, value })` | |
| `quit()` | Ends the app, for desktops that have no place for its icon |
| `open_link({ what })` | `cable`, `source`, `releases`, `help`, `sound_settings`, `privacy_settings` |

## Working on the interface

Serve this folder with any web server and open `ui/index.html` in a browser: the simulated engine
answers, and the address can put it into every state (`dev/simulator.js` lists them). Two scripts
need [Playwright](https://playwright.dev):

- `node dev/check.mjs [chromium|webkit|firefox] [part of a name]` checks what must never break. CI
  runs it in Chromium and WebKit.
- `node dev/shots.mjs FOLDER [scene ...]` takes the pictures for the README.
