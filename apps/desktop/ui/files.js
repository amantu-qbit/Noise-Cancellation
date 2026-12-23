// Recordings that are cleaned: each lies in a strip of water that turns calm
// from left to right while Quell works on it.

import { ask } from "./ask.js";
import { onChoice, onSeek } from "./controls.js";
import { EXAMPLE } from "./example.js";
import { unsavedOf } from "./facts.js";
import { reducedMotion } from "./look.js";
import { byId, mark, say, write } from "./parts.js";
import { Recording } from "./recording.js";
import { keepRoom } from "./room.js";
import { duration, timesQuieter } from "./words.js";

const REGRET = 8000; // milliseconds in which a clean recording can be put back on the list
const CLOSING = 200; // milliseconds in which the gap closes that a file has left

const rows = new Map(); // by the id of the file
const still = new Recording(byId("files-water"), "lake");
const held = new Recording(byId("drop-water"), "lake"); // what is seen while files are held over the window

let side = "after";
let state;

byId("files-pick").addEventListener("click", () => ask("files_pick"));
byId("files-save").addEventListener("click", save);
onChoice(byId("files-side"), (on) => {
  side = on ? "after" : "before";
  if (state.playing) ask("file_side", { side });
  render(state);
});
keepRoom(byId("files-empty").querySelector("p"), still);
keepRoom(byId("drop").querySelector("p"), held);
held.show({ ...EXAMPLE, cleaned: 0.5 });

export function recolour() {
  for (const picture of [still, held, ...rows.values()]) picture.recolour();
}

/** Leaving the page ends what plays there, also what has only just been asked for. */
export const leave = () => ask("file_stop");

/** How many clean recordings would be lost if the app ended now. */
export const countUnsaved = () => unsavedOf(state).filter(({ id }) => !rows.get(id).isOff).length;

/** Save all clean recordings but those that somebody does not want any more. Resolves to their number. */
export function save() {
  for (const row of rows.values()) if (row.isOff) row.giveUp();
  return ask("files_save");
}

export function render(next) {
  state = next;
  const { files, playing, settings } = state;
  if (playing) side = playing.side;
  for (const [id, row] of rows) {
    if (files.some((file) => file.id === id)) continue;
    row.remove();
    rows.delete(id);
  }
  for (const file of files) {
    if (!rows.has(file.id)) rows.set(file.id, new Row(file));
    rows.get(file.id).show(file, playing?.id === file.id);
  }

  mark(byId("files-side"), "aria-checked", side === "after");
  mark(byId("files-side"), "data-filled", playing !== null);
  byId("files-side").hidden = !files.some((file) => file.state === "done");
  const unsaved = countUnsaved();
  byId("files-unsaved").hidden = unsaved === 0;
  write(byId("files-unsaved").children[1], `kept until you ${settings.keep_in_tray ? "quit Quell" : "close this window"}`);
  byId("files-save").hidden = unsaved < 2;
  byId("files-empty").hidden = files.length > 0;
  byId("files-list").hidden = files.length === 0;
}

/** How far the file that plays has come. */
export function follow({ id, position }) {
  rows.get(id)?.follow(position);
}

class Row {
  isOff = false; // off the list, but it can still be put back
  #element = byId("file-row").content.firstElementChild.cloneNode(true);
  #picture;
  #file;
  #plays = false;
  #position = 0;
  #regret = 0;

  constructor(file) {
    this.#file = file;
    byId("files-list").append(this.#element);
    this.#picture = new Recording(this.#part("water"), "band");
    const { id, name } = file;
    const reveal = state.platform === "macos" ? "Show in Finder" : "Show in folder";
    write(this.#part("name"), name);
    mark(this.#part("name"), "title", name);
    write(this.#part("reveal"), reveal);
    mark(this.#part("reveal"), "aria-label", `${reveal}, ${name}`);
    mark(this.#part("save"), "aria-label", `Save as…, ${name}`);
    mark(this.#part("cancel"), "aria-label", `Cancel, ${name}`);
    mark(this.#part("back"), "aria-label", `Put it back, ${name}`);
    mark(this.#part("remove"), "aria-label", `Remove ${name} from the list`);
    mark(this.#part("remove"), "title", "Remove from the list");
    this.#part("play").addEventListener("click", () => (this.#plays ? ask("file_stop") : this.#play(this.#position)));
    this.#part("save").addEventListener("click", () => ask("file_save", { id }));
    this.#part("reveal").addEventListener("click", () => ask("file_reveal", { id }));
    this.#part("cancel").addEventListener("click", () => ask("file_remove", { id }));
    this.#part("remove").addEventListener("click", () => this.#takeOff());
    this.#part("back").addEventListener("click", () => this.#putBack());
    onSeek(this.#part("strip"), (position) => this.#play(position));
  }

  show(file, plays) {
    const was = this.#file.state;
    this.#file = file;
    if (this.#plays && !plays) this.#position = 0;
    this.#plays = plays;
    const { name, state: is, before, after, progress, saved } = file;
    const done = is === "done" && !this.isOff;
    const busy = is === "waiting" || is === "working";
    mark(this.#element, "data-state", this.isOff ? "off" : is);
    this.#part("play").hidden = this.#part("save").hidden = !done;
    this.#part("reveal").hidden = !done || !saved;
    this.#part("cancel").hidden = !busy;
    this.#part("remove").hidden = busy || this.isOff;
    this.#part("back").hidden = !this.isOff;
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

  /** It is off the list for good. The files below it close the gap. */
  remove() {
    const { nextElementSibling: next, previousElementSibling: previous } = this.#element;
    if (this.#element.contains(document.activeElement)) ((next ?? previous)?.querySelector("[data-part=name]") ?? byId("files-title")).focus();
    clearTimeout(this.#regret);
    this.#picture.end();
    this.#element.inert = true;
    const { height, paddingTop } = getComputedStyle(this.#element);
    const gap = [{ height, paddingTop }, { height: 0, paddingTop: 0 }];
    const closing = this.#element.animate(gap, { duration: reducedMotion.matches ? 0 : CLOSING, easing: "ease-out" });
    closing.finished.finally(() => this.#element.remove());
  }

  /** Whatever cannot be had again can be put back for a while. */
  #takeOff() {
    if (this.#file.state !== "done" || this.#file.saved) return this.giveUp();
    if (this.#plays) ask("file_stop");
    this.isOff = true;
    this.#wait();
    render(state);
    this.#part("back").focus();
    say(`${this.#file.name} is off the list`);
  }

  #putBack() {
    clearTimeout(this.#regret);
    this.isOff = false;
    render(state);
    this.#part("play").focus();
  }

  /** While somebody points at the row, it does not go, or another one would come under the pointer. */
  #wait() {
    this.#regret = setTimeout(() => (this.#element.matches(":hover") ? this.#wait() : this.giveUp()), REGRET);
  }

  giveUp() {
    ask("file_remove", { id: this.#file.id });
  }

  #play(position) {
    ask("file_play", { id: this.#file.id, side, position: position < 0.999 ? position : 0 });
  }

  /** What there is to say about the file, and about the strip for those who can't see it. */
  #tell() {
    const { name, state: is, duration: length, progress, removed_db, error, saved } = this.#file;
    const strip = this.#part("strip");
    const percent = Math.round(progress * 100);
    const time = `${duration(this.#position * length)} of ${duration(length)}`;
    const facts = {
      waiting: ["waiting its turn"],
      working: [`cleaning, ${percent} %`],
      done: [removed_db !== null && timesQuieter(removed_db), saved && "saved"],
      failed: [error],
    }[is];
    const known = this.#plays ? time : [length !== null && duration(length), ...facts].filter(Boolean).join(", ");
    write(this.#part("facts"), this.isOff ? "off the list." : is === "done" && error ? `${known}. ${error}` : known);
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
