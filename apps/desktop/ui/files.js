// Recordings that are cleaned: each lies in a strip of water that turns calm
// from left to right while Quell works on it.

import { call } from "./bridge.js";
import { byId, mark, onFlip, onSeek, say, write } from "./parts.js";
import { Recording } from "./recording.js";
import { duration, timesLess } from "./words.js";

const rows = new Map(); // by the id of the file
const still = [byId("files-water"), byId("drop-water")].map((host) => new Recording(host, "lake"));

let side = "after";
let state;

byId("files-pick").addEventListener("click", () => call("files_pick"));
onFlip(byId("files-side"), (on) => {
  side = on ? "after" : "before";
  if (state.playing) call("file_side", { side });
  render(state);
});

export function recolour() {
  for (const picture of [...still, ...rows.values()]) picture.recolour();
}

/** Leaving the page ends what plays there. */
export function leave() {
  if (state.playing) call("file_stop");
}

export function render(next) {
  state = next;
  const { files, playing } = state;
  if (playing) side = playing.side;
  mark(byId("files-side"), "aria-checked", side === "after");
  byId("files-side").hidden = !files.some((file) => file.state === "done");
  byId("files-empty").hidden = files.length > 0;
  byId("files-list").hidden = files.length === 0;

  for (const [id, row] of rows) {
    if (files.some((file) => file.id === id)) continue;
    row.remove();
    rows.delete(id);
  }
  for (const file of files) {
    if (!rows.has(file.id)) rows.set(file.id, new Row(file));
    rows.get(file.id).show(file, playing?.id === file.id);
  }
}

/** How far the file that plays has come. */
export function follow({ id, position }) {
  rows.get(id)?.follow(position);
}

class Row {
  #element = byId("file-row").content.firstElementChild.cloneNode(true);
  #picture;
  #file;
  #plays = false;
  #position = 0;

  constructor(file) {
    this.#file = file;
    byId("files-list").append(this.#element);
    this.#picture = new Recording(this.#part("water"), "band");
    const { id, name } = file;
    write(this.#part("name"), name);
    mark(this.#part("name"), "title", name);
    mark(this.#part("remove"), "aria-label", `Remove ${name} from the list`);
    write(this.#part("reveal"), state.platform === "macos" ? "Show in Finder" : "Show in folder");
    this.#part("play").addEventListener("click", () => (this.#plays ? call("file_stop") : this.#play(this.#position)));
    this.#part("save").addEventListener("click", () => call("file_save", { id }));
    this.#part("reveal").addEventListener("click", () => call("file_reveal", { id }));
    this.#part("remove").addEventListener("click", () => call("file_remove", { id }));
    onSeek(this.#part("strip"), (position) => this.#play(position));
  }

  show(file, plays) {
    const was = this.#file.state;
    this.#file = file;
    if (this.#plays && !plays) this.#position = 0;
    this.#plays = plays;
    const { name, state: is, before, after, progress } = file;
    const done = is === "done";
    mark(this.#element, "data-state", is);
    this.#part("play").hidden = this.#part("save").hidden = this.#part("reveal").hidden = !done;
    mark(this.#part("play"), "aria-label", `${plays ? "Stop" : "Play"} ${name}`);
    mark(this.#part("play").querySelector("use"), "href", plays ? "#stop" : "#play");
    this.#part("playhead").hidden = !plays;
    this.#picture.show({ before, after, cleaned: progress, side: done ? side : "after" });
    this.#tell();
    if (was !== is && done) say(`${name} is clean`);
    if (was !== is && is === "failed") say(`${name}: ${file.error}`);
  }

  follow(position) {
    this.#position = position;
    this.#tell();
  }

  recolour() {
    this.#picture.recolour();
  }

  remove() {
    const { nextElementSibling: next, previousElementSibling: previous } = this.#element;
    const focused = this.#element.contains(document.activeElement);
    this.#element.remove();
    if (focused) ((next ?? previous)?.querySelector("[data-part=name]") ?? byId("files-title")).focus();
  }

  #play(position) {
    call("file_play", { id: this.#file.id, side, position: position < 0.999 ? position : 0 });
  }

  /** What there is to say about the file, and about the strip for those who can't see it. */
  #tell() {
    const { name, state: is, duration: length, progress, removed_db, error } = this.#file;
    const strip = this.#part("strip");
    const percent = Math.round(progress * 100);
    const time = `${duration(this.#position * length)} of ${duration(length)}`;
    const long = length === null ? "" : `${duration(length)}, `;
    const facts = {
      waiting: `${long}waiting its turn`,
      working: `${long}cleaning, ${percent} %`,
      done: this.#plays ? time : `${long}${timesLess(removed_db)}`,
      failed: error,
    };
    write(this.#part("facts"), facts[is]);
    strip.hidden = is === "failed";
    strip.tabIndex = is === "done" ? 0 : -1;
    mark(strip, "role", is === "done" ? "slider" : "progressbar");
    mark(strip, "aria-label", is === "done" ? `Position in ${name}` : is === "working" ? `Cleaning ${name}` : `${name} is waiting`);
    mark(strip, "aria-valuemax", is === "done" ? length : 100);
    mark(strip, "aria-valuenow", is === "done" ? Math.round(this.#position * length) : percent);
    mark(strip, "aria-valuetext", is === "done" ? time : `${percent} %`);
    this.#part("playhead").style.setProperty("--position", this.#position);
  }

  #part(name) {
    return this.#element.querySelector(`[data-part=${name}]`);
  }
}
