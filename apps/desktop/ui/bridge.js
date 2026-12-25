// The way from the window to the engine and back. What goes this way is
// described in ../README.md.
//
// Inside the app every call goes to the Rust side. In an ordinary browser a
// simulated engine takes its place (../dev/simulator.js), so that the interface
// can be worked on without building the app.

const tauri = globalThis.__TAURI__;
const backend = tauri ? app() : (await import("../dev/simulator.js")).default;

function app() {
  // This is an app and no page: it has no menu with "back" and "reload".
  addEventListener("contextmenu", (event) => event.preventDefault());
  document.addEventListener("visibilitychange", () => tauri.core.invoke("set_watched", { on: !document.hidden }));
  const listen = (name, handler) => tauri.event.listen(name, (event) => handler(event.payload));
  const CLOSE = "tauri://close-requested";
  return {
    call: (name, args) => tauri.core.invoke(name, args),
    on: (name, handler) => {
      if (name === "close") return listen(CLOSE, () => handler());
      if (name !== "drag") return listen(name, handler);
      // The page itself never learns of files that come from outside.
      const whats = ["enter", "leave", "drop"];
      return Promise.all(whats.map((what) => listen(`tauri://drag-${what}`, () => handler(what))));
    },
    // Tauri leaves the closing to the page as long as something there listens for it on behalf of the window.
    hold: () => tauri.event.listen(CLOSE, () => {}, { target: { kind: "Window", label: "main" } }),
  };
}

// Pictures are sent only when they have changed. Here they are kept, and put
// where they belong: into the trial and the files.
const EMPTY = { before: [], after: [] };
const pictures = new Map();
function complete(state) {
  for (const { id, before, after } of state.pictures) pictures.set(id, { before, after });
  const drawn = new Map([[null, state.trial], ...state.files.map((file) => [file.id, file])]);
  for (const [id, thing] of drawn) Object.assign(thing, pictures.get(id) ?? EMPTY);
  for (const id of pictures.keys()) if (!drawn.has(id)) pictures.delete(id);
  return state;
}

// A choice is shown as soon as it is made. States that are under way at that
// moment do not know of it yet, so for a while it is laid over all that come,
// unless the engine refuses it.
const PLACES = {
  set_echo: ({ on }) => ["live", "echo", on],
  set_voice: ({ on }) => ["live", "voice", on],
  set_only_mine: ({ on }) => ["live", "only_mine", on],
  set_every_app: ({ on }) => ["live", "every_app", on],
  set_limit: ({ db }) => ["live", "limit_db", db],
  set_listening: ({ on }) => ["live", "listening", on],
  set_model: ({ model }) => ["live", "model", model],
  choose_input: ({ id }) => ["live", "input", id],
  choose_output: ({ id }) => ["live", "output", id],
  trial_side: ({ side }) => ["trial", "side", side],
  file_side: ({ side }) => ["playing", "side", side],
  set_setting: ({ name, value }) => ["settings", name, value],
};
const UNDER_WAY = 1000; // milliseconds after which every state knows of a choice
const choices = new Map(); // by the name of their place
let told; // what the engine has said last
let hear;

function tell() {
  const state = { ...told };
  for (const [part, name, value] of choices.values()) {
    if (state[part]) state[part] = { ...state[part], [name]: value };
  }
  hear(state);
}

/** Lay a choice over what the engine says, and return what takes it away again. */
function lay(choice) {
  const place = choice.slice(0, 2).join();
  const end = () => {
    if (choices.get(place) !== choice) return;
    choices.delete(place);
    tell();
  };
  choices.set(place, choice);
  tell();
  setTimeout(end, UNDER_WAY);
  return end;
}

/**
 * Ask the engine to do something. Resolves when it has been done, or for most
 * things as soon as they are on their way. Rejects with a sentence that can be
 * shown to the person.
 */
export async function call(name, args = {}) {
  const takeAway = PLACES[name] && lay(PLACES[name](args));
  try {
    return await backend.call(name, args);
  } catch (sentence) {
    takeAway?.();
    throw sentence;
  }
}

let holding = null; // ends the holding

/** As long as `isHeld`, the window does not close. Whoever hears "close" has to see to it. */
export function holdWindow(isHeld) {
  if (isHeld === Boolean(holding)) return;
  if (isHeld) holding = backend.hold();
  else {
    holding.then((end) => end());
    holding = null;
  }
}

/**
 * Hear about something from the engine: "state", "meter", "playback" or "drag"; or
 * from the window: "close" when somebody closes it, with whether it is held open.
 */
export function on(name, handler) {
  if (name === "close") return backend.on(name, () => handler(Boolean(holding)));
  if (name !== "state") return backend.on(name, handler);
  hear = handler;
  return backend.on(name, (state) => {
    told = complete(state);
    tell();
  });
}
