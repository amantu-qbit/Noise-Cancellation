// A simulated engine for working on the interface in a browser. It behaves
// like the real one as far as the window can tell.
//
// What it plays can be chosen in the address:
//   ?platform=windows|macos|linux   whose texts and set-up steps to show
//   ?first=1                        begin with the first run
//   ?on=1                           begin with Quell switched on
//   ?call=1|later                   an app records from the Quell microphone, from the
//                                   beginning or after four seconds
//   ?watched=0                      believe that nobody looks at the window
//   ?files=1                        begin with files in every state
//   ?trial=1                        begin with a finished recording
//   ?microphone=missing|installing|needs_restart|refused|outdated|plays_system
//                                   what is the matter with the Quell microphone
//   ?every=0|refused|taken          the Quell microphone isn't the default of the system because
//                                   the person doesn't want that, or the system doesn't, or
//                                   because another app insists on another one after four seconds
//   ?included=0                     the setup of the cable hasn't come along with Quell
//   ?install=fails                  nobody types the password or installs the cable
//   ?error=asking|permission|busy|other|no_microphone|microphone_lost|no_output
//                                   what goes wrong as soon as somebody needs the sound
//   ?echo=deaf                      what the loudspeakers play can't be recorded
//   ?sound=muted|quiet|noise        no sound at all, nobody talks, only noise
//   ?slow=1                         it takes three seconds to find the devices
//   ?refuse=NAME                    the call NAME fails
//   ?lag=60                         so many milliseconds pass until a call arrives, and
//                                   meanwhile one state after the other is told
//   ?theme=light|dark
//
// In the console, `engine.state` can be changed; `engine.tell()` tells it, and
// `engine.close()` does what happens when somebody closes the window.

const query = new URLSearchParams(location.search);
const platform = query.get("platform") ?? "macos";
const matter = query.get("microphone");
const wrong = query.get("error");
const every = query.get("every");
const sound = query.get("sound");
const lag = Number(query.get("lag"));

const HEADSET = "Jabra Evolve2 65";
const DEVICES = {
  windows: { microphone: "Microphone Array (Realtek Audio)", speakers: "Speakers (Realtek Audio)", call: "CABLE Output (VB-Audio Virtual Cable)", method: "cable" },
  macos: { microphone: "MacBook Pro Microphone", speakers: "MacBook Pro Speakers", call: "Quell Microphone", method: "driver" },
  linux: { microphone: "Built-in Audio Analog Stereo", speakers: "Built-in Audio Analog Stereo", call: "Quell Microphone", method: "builtin" },
}[platform];

// Smooth, repeatable noise.
const wave = (t, seed) =>
  Math.sin(t * 1.7 + seed) * 0.5 + Math.sin(t * 3.1 + seed * 2.3) * 0.3 + Math.sin(t * 7.3 + seed * 5.1) * 0.2;
// Phrases, words and syllables.
const talking = (t) => {
  const phrase = Math.sin(t * 0.55) + 0.5 * Math.sin(t * 1.3 + 1);
  const word = Math.sin(t * 4.1 + 1.4 * Math.sin(t * 0.7));
  if (phrase < -0.25 || word < -0.8) return 0;
  return 0.75 + 0.25 * Math.sin(t * 17 + 2 * Math.sin(t * 2.1));
};
/** How much of a voice there is in a band: the mouth lets two of them through, which move. */
const formants = (t, band) =>
  Math.exp(-(((band - 8 - 3 * Math.sin(t * 2)) / 9) ** 2)) + 0.6 * Math.exp(-(((band - 25 - 4 * Math.sin(t * 1.4)) / 8) ** 2));
const peaks = (seconds, clean, seed = 0) =>
  Array.from({ length: 400 }, (_, i) => {
    const t = (i / 400) * seconds + seed * 13;
    // The voice of the clean side is louder, as that of a quiet microphone would be.
    const voice = 0.4 * talking(t) * (0.6 + 0.4 * wave(t * 6, seed));
    const noise = 0.06 + 0.03 * wave(t * 11, seed + 4) + (Math.sin(t * 5.3 + seed) > 0.93 ? 0.15 : 0);
    return Math.max(0.001, clean ? 2.4 * voice : Math.hypot(voice, noise));
  });

/** What is known of both sides at a share of the way. The clean one comes a little later. */
function pictureOf([before, after], share) {
  const there = Math.round(before.length * share);
  return { before: before.slice(0, there), after: after.slice(0, share < 1 ? Math.max(0, there - 4) : there) };
}

const nothing = { before: [], after: [] };
const pictures = new Map([[null, nothing]]);
const file = (id, name, more) => ({
  id, name, duration: null, state: "waiting", progress: 0, error: null, removed_db: null, saved: false, ...more,
});

const inputs = [
  { id: "in-1", name: DEVICES.microphone, default: true, kind: "builtin" },
  { id: "in-2", name: HEADSET, default: false, kind: "headset" },
  { id: "in-3", name: "Shure MV7", default: false, kind: "usb" },
];
const outputs = [
  { id: "out-1", name: DEVICES.speakers, default: true, kind: "builtin" },
  { id: "out-2", name: HEADSET, default: false, kind: "headset" },
  ...(matter === "refused" ? [{ id: "out-3", name: "BlackHole 2ch", default: false, kind: "virtual" }] : []),
];
const headsetIsGone = wrong === "microphone_lost" || wrong === "no_output";
const there = (devices) => devices.filter(({ name }) => !headsetIsGone || name !== HEADSET);

const state = {
  version: "0.2.2",
  platform,
  live: {
    on: query.has("on"), status: "off", error: null,
    input: wrong === "microphone_lost" ? "in-2" : null,
    output: wrong === "no_output" ? "out-2" : null,
    every_app: every !== "0", every_app_active: false,
    limit_db: 60, echo: true, echo_active: false, voice: true, only_mine: false, model: "neural", listening: false,
  },
  names: { input: null, output: null },
  devices: { inputs: wrong === "no_microphone" ? [] : there(inputs), outputs: there(outputs) },
  microphone: {
    state: ["missing", "installing", "needs_restart", "refused"].includes(matter) ? matter : "ready",
    name: matter === "missing" ? "Quell Microphone" : DEVICES.call,
    method: DEVICES.method,
    in_use: query.get("call") === "1",
    outdated: matter === "outdated",
    included: query.get("included") !== "0",
    plays_system: matter === "plays_system",
  },
  trial: { state: "idle", seconds: 6, position: 0, side: "after" },
  files: [],
  playing: null,
  settings: {
    autostart: false, keep_in_tray: true, start_on: true,
    theme: query.get("theme") ?? "system", first_run_done: !query.has("first"),
  },
};
if (query.has("trial")) {
  state.trial.state = "ready";
  pictures.set(null, { before: peaks(6, false), after: peaks(6, true) });
}
if (query.has("files")) {
  state.files = [
    file(1, "Interview with Maya, café.m4a", { duration: 1284, state: "done", progress: 1, removed_db: 27 }),
    file(2, "Podcast 12, raw.wav", { duration: 2710, state: "done", progress: 1, removed_db: 19, saved: true }),
    file(3, "Lecture 04.wav", { duration: 3120, state: "working", progress: 0.42 }),
    file(4, "voice-memo-0212.mp3", { duration: 47 }),
    file(5, "holiday.pages", { state: "failed", error: "This is not an audio file Quell can read." }),
  ];
  pictures.set(1, { before: peaks(40, false, 1), after: peaks(40, true, 1) });
  pictures.set(2, { before: peaks(50, false, 5), after: peaks(50, true, 5) });
  pictures.set(3, pictureOf([peaks(60, false, 2), peaks(60, true, 2)], 0.42));
}

const listeners = { state: new Set(), meter: new Set(), playback: new Set(), drag: new Set(), close: new Set(), quit: new Set() };
const emit = (name, payload) => listeners[name].forEach((handler) => handler(structuredClone(payload)));
const wait = (ms) => new Promise((done) => setTimeout(done, ms));

// Pictures are told only when they have changed, just like in the app.
let seen = new Map();
function changed() {
  judge();
  const news = [...pictures].filter(([id, picture]) => seen.get(id) !== picture);
  seen = new Map(pictures);
  emit("state", { ...state, pictures: news.map(([id, picture]) => ({ id, ...picture })) });
}

// Whether the engine can do what the person wants.
const PROBLEMS = {
  asking: "macOS is asking whether Quell may use the microphone.",
  permission: "Quell is not allowed to use the microphone.",
  busy: "Another app is using this microphone exclusively.",
  other: "The device does not answer.",
};
let watched = query.get("watched") !== "0" && !document.hidden;
let open = false; // whether the microphone is
let opening = null;
let tried = false; // whether it was, and nothing came of it
let givingWay = null; // runs while the apps get no sound from the Quell microphone
let silent = false; // after three seconds of that they have the usual microphone back, and Quell goes on trying
let complaint = null; // why nothing has come of what the person has just asked for

const nameOf = (devices, id, known) => id && (devices.find((device) => device.id === id)?.name ?? known ?? HEADSET);

function inputProblem() {
  const { live, names, devices } = state;
  if (devices.inputs.length === 0) return { code: "no_microphone", message: "No microphone is connected." };
  if (live.input && !devices.inputs.some(({ id }) => id === live.input))
    return { code: "microphone_lost", message: `The microphone “${names.input}” was disconnected.` };
  return open && PROBLEMS[wrong] ? { code: wrong, message: PROBLEMS[wrong] } : null;
}
function outputProblem() {
  const { live, names, devices, microphone } = state;
  if (live.output && !devices.outputs.some(({ id }) => id === live.output))
    return { code: "no_output", message: `The output “${names.output}” was disconnected.` };
  return live.output || microphone.state === "ready" ? null : { code: "no_output", message: "The Quell microphone is not set up yet." };
}

function judge() {
  const { live, names, devices, microphone, trial } = state;
  names.input = nameOf(devices.inputs, live.input, names.input);
  names.output = nameOf(devices.outputs, live.output, names.output);
  const called = microphone.in_use && live.output === null;
  tried ||= open && Boolean(PROBLEMS[wrong]);
  const claims = live.every_app && every !== "refused" && known && live.output === null && microphone.state === "ready";
  if (!claims || !(inputProblem() || tried)) {
    clearTimeout(givingWay);
    givingWay = null;
    silent = false;
  } else {
    givingWay ??= setTimeout(() => {
      silent = true;
      changed();
    }, 3000);
  }
  const needed = (live.on && (watched || live.listening || live.output !== null)) || called || silent;
  if (!needed && trial.state !== "recording") {
    clearTimeout(opening);
    opening = null;
    open = false;
  } else if (!open) {
    opening ??= setTimeout(() => {
      open = true;
      opening = null;
      changed();
    }, 350);
  }
  if (!live.on) live.listening = false;
  const problem = (needed && known && (inputProblem() ?? outputProblem())) || null;
  if (problem && live.status !== "error") complaint = null;
  live.error = complaint ?? problem;
  live.status = problem || (complaint && !live.on) ? "error" : !live.on ? "off" : !needed ? "waiting" : open && known ? "running" : "starting";
  live.every_app_active = claims && !silent;
  live.echo_active = live.on && open && live.echo && query.get("echo") !== "deaf";
}
const hears = () => state.live.on && watched && open && known && !inputProblem();

// The first look for devices takes its time.
let known = !query.has("slow");
if (!known) {
  const { devices, microphone } = structuredClone(state);
  state.devices = { inputs: [], outputs: [] };
  state.microphone.state = "missing";
  setTimeout(() => {
    Object.assign(state, { devices, microphone });
    known = true;
    changed();
  }, 3000);
}
if (query.get("call") === "later") {
  setTimeout(() => {
    state.microphone.in_use = true;
    changed();
  }, 4000);
}
if (every === "taken") {
  setTimeout(() => {
    state.live.every_app = false;
    changed();
  }, 4000);
}
document.addEventListener("visibilitychange", () => {
  watched = !document.hidden;
  changed();
});

let playing = null; // { duration, position, tell }
function play(duration, position, tell) {
  playing = { duration, position: position * duration, tell };
  if (wrong !== "other") return;
  // What is played with does not answer either.
  complaint = { code: wrong, message: PROBLEMS[wrong] };
  commands.trial_stop();
  commands.file_stop();
}

let fetched = false; // whether the person has got the cable
const RECORDED = /\.(wav|mp3|m4a|m4b|aac|flac|ogg|oga|opus|aiff?|caf|mp4|mov|mkv|webm|mka|mp2)$/i;
const NO_PASSWORD = "The password of an administrator is needed once.";

const commands = {
  greet: () => void (seen = new Map()),
  set_watched: () => {},
  set_live: ({ on }) => {
    complaint = null;
    state.live.on = on;
  },
  choose_input: ({ id }) => {
    complaint = null;
    state.live.input = id;
  },
  choose_output: ({ id }) => {
    complaint = null;
    state.live.output = id;
  },
  set_every_app: ({ on }) => void (state.live.every_app = on),
  set_limit: ({ db }) => void (state.live.limit_db = db),
  set_echo: ({ on }) => void (state.live.echo = on),
  set_voice: ({ on }) => void (state.live.voice = on),
  set_only_mine: ({ on }) => void (state.live.only_mine = on),
  set_model: ({ model }) => void (state.live.model = model),
  set_listening: ({ on }) => void (state.live.listening = on && state.live.on),

  trial_record: async () => {
    complaint = playing = state.playing = null;
    Object.assign(state.trial, { state: "recording", position: 0 });
    pictures.set(null, nothing);
    changed();
    while (!open) await wait(50);
    if (inputProblem()) {
      complaint = state.live.on ? null : inputProblem();
      return commands.trial_clear();
    }
    const sides = sound === "muted" ? [Array(400).fill(0), Array(400).fill(0)] : [peaks(6, false), peaks(6, true)];
    for (let i = 1; i <= 60; i++) {
      await wait(100);
      if (state.trial.state !== "recording") return;
      state.trial.position = i / 60;
      pictures.set(null, pictureOf(sides, i / 60));
      changed();
    }
    Object.assign(state.trial, { state: "ready", position: 0 });
  },
  trial_play: ({ side, position }) => {
    if (!pictures.get(null).after.length) return;
    complaint = state.playing = null;
    Object.assign(state.trial, { state: "playing", side, position });
    play(6, position, (at) => {
      state.trial.position = at;
      if (at >= 1) Object.assign(state.trial, { state: "ready", position: 0 });
    });
  },
  trial_side: ({ side }) => void (state.trial.side = side),
  trial_stop: () => {
    if (state.trial.state === "recording") return commands.trial_clear();
    if (state.trial.state === "playing") {
      playing = null;
      state.trial.state = "ready";
    }
  },
  trial_clear: () => {
    playing = null;
    Object.assign(state.trial, { state: "idle", position: 0 });
    pictures.set(null, nothing);
  },

  microphone_install: async () => {
    if (!state.microphone.included) throw "The virtual cable has to be installed or removed by its own installer.";
    const before = state.microphone.state;
    state.microphone.state = "installing";
    changed();
    await wait(2500);
    if (query.get("install") === "fails") {
      state.microphone.state = before;
      throw NO_PASSWORD;
    }
    Object.assign(state.microphone, { state: "ready", name: DEVICES.call, outdated: false });
  },
  microphone_remove: async () => {
    if (!state.microphone.included) throw "The virtual cable has to be installed or removed by its own installer.";
    await wait(800);
    state.microphone.state = "missing";
  },
  microphone_check: async () => {
    await wait(300);
    if (fetched && query.get("install") !== "fails") Object.assign(state.microphone, { state: "ready", name: DEVICES.call });
  },

  files_pick: () => commands.files_add({ paths: ["/Users/you/Desktop/Podcast raw.wav"] }),
  files_add: async ({ paths }) => {
    for (const path of paths) {
      const id = 1 + Math.max(0, ...state.files.map((file) => file.id));
      const readable = RECORDED.test(path);
      const fate = readable ? { duration: 214 } : { state: "failed", error: "This is not an audio file Quell can read." };
      state.files.push(file(id, path.split(/[\\/]/).pop(), fate));
      pictures.set(id, nothing);
    }
    changed();
    for (const waiting of state.files.filter((file) => file.state === "waiting")) {
      waiting.state = "working";
      const sides = [peaks(30, false, waiting.id), peaks(30, true, waiting.id)];
      while (waiting.progress < 1) {
        await wait(80);
        if (!state.files.includes(waiting)) break;
        waiting.progress = Math.min(1, waiting.progress + 0.03);
        pictures.set(waiting.id, pictureOf(sides, waiting.progress));
        changed();
      }
      Object.assign(waiting, { state: "done", removed_db: 24 });
      changed();
    }
  },
  files_save: async () => {
    const unsaved = state.files.filter((file) => file.state === "done" && !file.saved);
    unsaved.forEach((file) => (file.saved = true));
    return unsaved.length;
  },
  file_remove: ({ id }) => {
    if (state.playing?.id === id) commands.file_stop();
    state.files = state.files.filter((file) => file.id !== id);
    pictures.delete(id);
  },
  file_play: ({ id, side, position }) => {
    complaint = null;
    commands.trial_stop();
    const { duration } = state.files.find((file) => file.id === id);
    state.playing = { id, side };
    play(duration, position, (at) => {
      emit("playback", { id, position: at });
      if (at >= 1) state.playing = null;
    });
  },
  file_side: ({ side }) => void (state.playing && (state.playing.side = side)),
  file_stop: () => {
    if (state.playing) playing = state.playing = null;
  },
  file_save: async ({ id }) => {
    state.files.find((file) => file.id === id).saved = true;
    return true;
  },
  file_reveal: () => {},

  set_setting: ({ name, value }) => void (state.settings[name] = value),
  quit: () => console.info("would quit"),
  open_link: ({ what }) => {
    console.info("would open", what);
    if (what === "cable") fetched = true;
    if (what !== "sound_settings") return;
    setTimeout(() => {
      state.microphone.plays_system = false;
      changed();
    }, 3000);
  },
};

const BANDS = 48;
let time = 0;
function tick() {
  time += 1 / 30;
  if (playing) {
    playing.position += 1 / 30;
    const at = Math.min(1, playing.position / playing.duration);
    const { tell } = playing;
    if (at >= 1) playing = null;
    tell(at);
    changed();
  }
  if (!hears()) return;
  const { live } = state;
  const voice = sound ? 0 : talking(time);
  const knock = Math.sin(time * 5.3);
  const key = !sound || sound === "noise" ? Number(knock > 0.93) : 0;
  const hum = { muted: 0, quiet: 0.1 }[sound] ?? 1;
  // Noise is sometimes taken for a voice, but only for a moment.
  const mistaken = hum * (key && knock > 0.96 ? 0.9 : 0.3 + 0.3 * wave(time * 9, 7));
  const [before, after] = [[], []];
  for (let band = 0; band < BANDS; band++) {
    const speech = 0.8 * voice * formants(time, band) * (0.8 + 0.2 * wave(time * 4, band));
    const noise = hum * (0.26 + 0.1 * wave(time * 5, band * 1.9) + key * 0.35 * Math.exp(-(((band - 34) / 9) ** 2)) - band * 0.002);
    const kept = 10 ** (-live.limit_db / 40);
    before.push(Math.min(1, Math.hypot(speech, noise)));
    after.push(Math.min(1, Math.hypot(speech * (live.voice ? 1.12 : 1), noise * kept * 0.6)));
  }
  const floor = { muted: -90, quiet: -68 }[sound] ?? -42;
  emit("meter", {
    input: Math.max(-90, floor + 24 * voice + 9 * key + (hum ? 2 * wave(time * 3, 1) : 0)),
    output: voice > 0.05 ? -43 + 24 * voice : Math.max(-90, floor - Math.min(live.limit_db, 48)),
    removed: hum ? Math.min(live.limit_db, 24 + 4 * wave(time, 3)) : 0,
    speech: Math.min(1, Math.max(mistaken, voice * 1.4)),
    before, after,
  });
}
setInterval(tick, 1000 / 30);
if (lag) setInterval(changed, 1000 / 30);

// Files that are held over the page, or dropped onto it.
let within = 0; // how many elements deep
addEventListener("dragenter", () => within++ || emit("drag", "enter"));
addEventListener("dragleave", () => --within || emit("drag", "leave"));
addEventListener("dragover", (event) => event.preventDefault());
addEventListener("drop", (event) => {
  event.preventDefault();
  within = 0;
  emit("drag", "drop");
  void commands.files_add({ paths: [...event.dataTransfer.files].map((file) => file.name) });
});

let held = false; // whether the page sees to it what happens when the window is closed
function close() {
  emit("close");
  if (held) return;
  if (!state.settings.keep_in_tray) return commands.quit();
  watched = false;
  changed();
}

/** Something that the person has asked for has come to nothing. */
function complain(problem) {
  complaint = problem;
  changed();
}

globalThis.engine = { state, tell: changed, complain, close, quit: () => emit("quit") };

export default {
  call: async (name, args) => {
    if (!commands[name]) throw `There is no call ${name}.`;
    if (lag && name !== "greet") await wait(lag);
    if (query.get("refuse") === name) throw "The system refused.";
    try {
      return structuredClone(await commands[name](args));
    } finally {
      changed();
    }
  },
  on: async (name, handler) => {
    listeners[name].add(handler);
    return () => listeners[name].delete(handler);
  },
  hold: async () => {
    held = true;
    return () => (held = false);
  },
};
