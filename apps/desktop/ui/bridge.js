// The way from the window to the engine and back. What goes this way is
// described in ../README.md.
//
// Inside the app every call goes to the Rust side. In an ordinary browser a
// simulated engine takes its place (dev/simulator.js), so that the interface
// can be worked on without building the app: serve this folder and open it.

const tauri = globalThis.__TAURI__;
const backend = tauri ? app() : (await import("./dev/simulator.js")).default;

function app() {
  // This is an app and no page: it has no menu with "back" and "reload".
  addEventListener("contextmenu", (event) => event.preventDefault());
  document.addEventListener("visibilitychange", () => tauri.core.invoke("set_watched", { on: !document.hidden }));
  const listen = (name, handler) => tauri.event.listen(name, (event) => handler(event.payload));
  return {
    call: (name, args) => tauri.core.invoke(name, args),
    on: (name, handler) => {
      if (name !== "drag") return listen(name, handler);
      // The page itself never learns of files that come from outside.
      const whats = ["enter", "leave", "drop"];
      return Promise.all(whats.map((what) => listen(`tauri://drag-${what}`, () => handler(what))));
    },
  };
}

// Pictures are sent only when they have changed. Here they are kept, and put
// where they belong: into the trial and the files.
const pictures = new Map();
function complete(state) {
  for (const { id, before, after } of state.pictures) pictures.set(id, { before, after });
  const drawn = new Map([[null, state.trial], ...state.files.map((file) => [file.id, file])]);
  for (const [id, thing] of drawn) Object.assign(thing, pictures.get(id) ?? { before: [], after: [] });
  for (const id of pictures.keys()) if (!drawn.has(id)) pictures.delete(id);
  return state;
}

/**
 * Ask the engine to do something. Resolves when it has been done, or for most
 * things as soon as they are on their way. Rejects with a sentence that can be
 * shown to the person.
 */
export const call = (name, args = {}) => backend.call(name, args);

/** Hear about something from the engine: "state", "meter", "playback" or "drag". */
export const on = (name, handler) =>
  backend.on(name, name === "state" ? (state) => handler(complete(state)) : handler);
