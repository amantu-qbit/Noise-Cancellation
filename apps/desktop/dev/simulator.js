// A simulated engine for working on the interface in a browser. It behaves
// like the real one as far as the window can tell.
//
// What it plays can be chosen in the address:
//   ?platform=windows|macos|linux   whose texts and set-up steps to show
//   ?first=1                        begin with the first run
//   ?on=1                           begin with the engine running
//   ?files=1                        begin with files in every state
//   ?trial=1                        begin with a finished recording
//   ?microphone=missing|needs_restart|outdated|plays_system
//                                   what is the matter with the Quell microphone
//   ?install=fails                  nobody types the password
//   ?error=permission|microphone_lost|no_microphone|busy|no_output
//                                   what keeps the engine from running
//   ?sound=muted|quiet|noise        no sound at all, nobody talks, only noise
//   ?refuse=NAME                    the call NAME fails
//   ?theme=light|dark
//   ?still=1                        freeze time, for screenshots
//
// In the console, `engine.state` can be changed; `engine.tell()` tells it.

const query = new URLSearchParams(location.search);
const platform = query.get("platform") ?? "macos";
const still = query.has("still");
const matter = query.get("microphone");
const sound = query.get("sound");

const ERRORS = {
  permission: "Quell is not allowed to use the microphone.",
  microphone_lost: "The microphone “Jabra Evolve2 65” was disconnected.",
  no_microphone: "No microphone is connected.",
  busy: "Another app is using this microphone exclusively.",
  no_output: "The output “Jabra Evolve2 65” was disconnected.",
};

const DEVICES = {
  windows: { microphone: "Microphone Array (Realtek Audio)", speakers: "Speakers (Realtek Audio)", call: "CABLE Output (VB-Audio Virtual Cable)", method: "cable" },
  macos: { microphone: "MacBook Pro Microphone", speakers: "MacBook Pro Speakers", call: "Quell Microphone", method: "driver" },
  linux: { microphone: "Built-in Audio Analog Stereo", speakers: "Built-in Audio Analog Stereo", call: "Quell Microphone", method: "builtin" },
}[platform];

// Smooth, repeatable noise.
const wave = (t, seed) =>
  Math.sin(t * 1.7 + seed) * 0.5 + Math.sin(t * 3.1 + seed * 2.3) * 0.3 + Math.sin(t * 7.3 + seed * 5.1) * 0.2;
const talking = (t) => {
  const phrase = Math.sin(t * 0.55) + 0.5 * Math.sin(t * 1.3 + 1);
  if (phrase < -0.25) return 0;
  return Math.max(0, 0.55 + 0.45 * Math.sin(t * 9.5 + 2 * Math.sin(t * 2.1)));
};
const peaks = (seconds, clean, seed = 0) =>
  Array.from({ length: 400 }, (_, i) => {
    const t = (i / 400) * seconds + seed * 13;
    const voice = 0.75 * talking(t) * (0.7 + 0.3 * wave(t * 6, seed));
    const noise = 0.16 + 0.07 * wave(t * 11, seed + 4) + (Math.sin(t * 5.3 + seed) > 0.93 ? 0.35 : 0);
    return Math.min(1, Math.max(0.004, clean ? voice : Math.hypot(voice, noise)));
  });

const nothing = { before: [], after: [] };
const pictures = new Map([[null, nothing]]);
const file = (id, name, more) => ({
  id, name, duration: null, state: "waiting", progress: 0, error: null, removed_db: null, saved: false, ...more,
});

const state = {
  version: "0.2.0",
  platform,
  live: {
    on: false, status: "off", error: null,
    input: null, output: null,
    limit_db: 60, echo: true, echo_active: false, model: "neural", listening: false,
  },
  names: { input: null, output: null },
  devices: {
    inputs: [
      { id: "in-1", name: DEVICES.microphone, default: true, kind: "builtin" },
      { id: "in-2", name: "Jabra Evolve2 65", default: false, kind: "headset" },
      { id: "in-3", name: "Shure MV7", default: false, kind: "usb" },
    ],
    outputs: [
      { id: "out-1", name: DEVICES.speakers, default: true, kind: "builtin" },
      { id: "out-2", name: "Jabra Evolve2 65", default: false, kind: "headset" },
    ],
  },
  microphone: {
    state: ["missing", "needs_restart"].includes(matter) ? matter : "ready",
    name: matter === "missing" ? "Quell Microphone" : DEVICES.call,
    method: DEVICES.method,
    outdated: matter === "outdated",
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
  pictures.set(3, { before: peaks(60, false, 2).slice(0, 168), after: peaks(60, true, 2).slice(0, 168) });
}

const listeners = { state: new Set(), meter: new Set(), playback: new Set(), drag: new Set() };
const emit = (name, payload) => listeners[name].forEach((handler) => handler(structuredClone(payload)));
const wait = (ms) => new Promise((done) => setTimeout(done, still ? 0 : ms));

// Pictures are told only when they have changed, just like in the app.
let seen = new Map();
function changed() {
  judge();
  const news = [...pictures].filter(([id, picture]) => seen.get(id) !== picture);
  seen = new Map(pictures);
  emit("state", { ...state, pictures: news.map(([id, picture]) => ({ id, ...picture })) });
}

// Whether the engine can do what the person wants.
let begun = false;
function judge() {
  const { live, microphone, devices, names } = state;
  const named = (list, id) => list.find((device) => device.id === id)?.name;
  names.input = live.input && (named(devices.inputs, live.input) ?? names.input);
  names.output = live.output && (named(devices.outputs, live.output) ?? names.output);
  const wanted = query.get("error");
  let error = wanted && begun ? { code: wanted, message: ERRORS[wanted] } : null;
  if (!error && live.output === null && microphone.state !== "ready") {
    error = { code: "no_output", message: "The Quell microphone is not set up yet." };
  }
  if (!live.on) Object.assign(live, { status: "off", error: null, listening: false });
  else if (error) Object.assign(live, { status: "error", error });
  else Object.assign(live, { status: begun ? "running" : "starting", error: null });
  live.echo_active = live.status === "running" && live.echo;
}
const hears = () => state.live.on && begun && (state.live.status === "running" || state.live.error?.code === "no_output");

let playing = null; // { duration, position, tell }
function play(duration, position, tell) {
  playing = { duration, position: position * duration, tell };
}

const RECORDED = /\.(wav|mp3|m4a|m4b|aac|flac|ogg|oga|aiff?|caf|mp4|mov|mkv|webm|mka|mp2)$/i;
const NO_PASSWORD = "The password of an administrator is needed once.";

const commands = {
  greet: () => void (seen = new Map()),
  set_watched: () => {},
  set_live: async ({ on }) => {
    state.live.on = on;
    begun = false;
    if (!on) return;
    changed();
    await wait(350);
    begun = state.live.on;
  },
  choose_input: ({ id }) => void (state.live.input = id),
  choose_output: ({ id }) => void (state.live.output = id),
  set_limit: ({ db }) => void (state.live.limit_db = db),
  set_echo: ({ on }) => void (state.live.echo = on),
  set_model: ({ model }) => void (state.live.model = model),
  set_listening: ({ on }) => void (state.live.listening = on && state.live.on),

  trial_record: async () => {
    playing = state.playing = null;
    Object.assign(state.trial, { state: "recording", position: 0 });
    pictures.set(null, nothing);
    changed();
    const [before, after] = [peaks(6, false), peaks(6, true)];
    for (let i = 1; i <= 60; i++) {
      await wait(100);
      if (state.trial.state !== "recording") return;
      const there = Math.round((i * 400) / 60);
      state.trial.position = i / 60;
      pictures.set(null, { before: before.slice(0, there), after: after.slice(0, there) });
      changed();
    }
    Object.assign(state.trial, { state: "ready", position: 0 });
  },
  trial_play: ({ side, position }) => {
    if (!pictures.get(null).after.length) return;
    state.playing = null;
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
    if (platform === "windows") throw "The virtual cable has to be installed or removed by its own installer.";
    state.microphone.state = "installing";
    changed();
    await wait(2500);
    const fails = query.get("install") === "fails";
    Object.assign(state.microphone, fails ? { state: "missing" } : { state: "ready", name: DEVICES.call, outdated: false });
    if (fails) throw NO_PASSWORD;
  },
  microphone_remove: async () => {
    if (platform === "windows") throw "The virtual cable has to be installed or removed by its own installer.";
    await wait(800);
    state.microphone.state = "missing";
  },
  microphone_check: async () => {
    await wait(300);
    Object.assign(state.microphone, { state: "ready", name: DEVICES.call, plays_system: false });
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
      const [before, after] = [peaks(30, false, waiting.id), peaks(30, true, waiting.id)];
      while (waiting.progress < 1) {
        await wait(80);
        if (!state.files.includes(waiting)) break;
        waiting.progress = Math.min(1, waiting.progress + 0.03);
        const there = Math.round(400 * waiting.progress);
        pictures.set(waiting.id, { before: before.slice(0, there), after: after.slice(0, there) });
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
  open_link: ({ what }) => console.info("would open", what),
};

const BANDS = 48;
let time = still ? 21.35 : 0;
function tick() {
  if (!still) time += 1 / 30;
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
  const key = !sound || sound === "noise" ? Number(Math.sin(time * 5.3) > 0.93) : 0;
  const hum = { muted: 0, quiet: 0.1 }[sound] ?? 1;
  const [before, after] = [[], []];
  for (let band = 0; band < BANDS; band++) {
    const formant = Math.exp(-(((band - 9 - 3 * Math.sin(time * 2)) / 6) ** 2)) + 0.6 * Math.exp(-(((band - 24 - 4 * Math.sin(time * 1.4)) / 5) ** 2));
    const speech = voice * formant * (0.75 + 0.25 * wave(time * 4, band));
    const noise = hum * (0.26 + 0.1 * wave(time * 5, band * 1.9) + key * 0.35 * Math.exp(-(((band - 34) / 9) ** 2)) - band * 0.002);
    const kept = 10 ** (-live.limit_db / 40);
    before.push(Math.min(1, Math.hypot(speech, noise)));
    after.push(Math.min(1, Math.hypot(speech, noise * kept * 0.6)));
  }
  const floor = { muted: -90, quiet: -68 }[sound] ?? -42;
  emit("meter", {
    input: Math.max(-90, floor + 24 * voice + 9 * key + (hum ? 2 * wave(time * 3, 1) : 0)),
    output: voice > 0.05 ? -43 + 24 * voice : Math.max(-90, floor - Math.min(live.limit_db, 48)),
    removed: hum ? Math.min(live.limit_db, 24 + 4 * wave(time, 3)) : 0,
    speech: Math.min(1, voice * 1.4),
    before, after,
  });
}
setInterval(tick, 1000 / 30);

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

if (query.has("on") || query.has("error")) void commands.set_live({ on: true }).then(changed);
globalThis.engine = { state, tell: changed };

export default {
  call: async (name, args) => {
    if (!commands[name]) throw `There is no call ${name}.`;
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
};
