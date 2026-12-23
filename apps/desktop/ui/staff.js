// The staff that stands in the water at the threshold. The higher its mark, the
// more of the noise is held back.

import { ask } from "./ask.js";
import { mark, write } from "./parts.js";
import { keepRoom } from "./room.js";
import { amount } from "./words.js";

const LEAST = 6;
const MOST = 60; // stands for all of it
const SPARE = 0.2; // of the size of letters: room above and below them that lines may enter
const EXPLAINED = 4000; // milliseconds for which it says what a change has done
const STEPS = { ArrowUp: 3, ArrowRight: 3, ArrowDown: -3, ArrowLeft: -3, PageUp: 12, PageDown: -12, Home: -MOST, End: MOST };

export class Staff {
  #element;
  #water;
  #slider;
  #text;
  #value = MOST;
  #model;
  #dragging = false;
  #sending = 0; // the value that the engine will be told of with the next frame
  #explaining = 0;
  #keepRoom;

  constructor(element, water) {
    this.#element = element;
    this.#water = water;
    this.#slider = element.querySelector("[role=slider]");
    this.#text = element.querySelector("p");
    this.#keepRoom = keepRoom(this.#text, water, SPARE);
    element.addEventListener("pointerdown", (event) => this.#grab(event));
    this.#slider.addEventListener("keydown", (event) => {
      if (!STEPS[event.key]) return;
      event.preventDefault();
      this.#choose(this.#value + STEPS[event.key]);
    });
  }

  /** What the engine works with; not while the mark is being moved. */
  show({ limit_db, model }) {
    this.#model = model;
    if (!this.#dragging && !this.#sending) this.#move(limit_db);
  }

  #grab(event) {
    if (event.button !== 0) return;
    event.preventDefault();
    this.#slider.focus({ preventScroll: true });
    this.#dragging = true;
    this.#element.setPointerCapture(event.pointerId);
    const follow = ({ clientY }) => {
      const { top, height } = this.#slider.parentElement.getBoundingClientRect();
      this.#choose(LEAST + (1 - (clientY - top) / height) * (MOST - LEAST));
    };
    const release = () => {
      this.#dragging = false;
      this.#element.removeEventListener("pointermove", follow);
    };
    follow(event);
    this.#element.addEventListener("pointermove", follow);
    this.#element.addEventListener("lostpointercapture", release, { once: true });
  }

  #choose(db) {
    const value = Math.round(Math.min(MOST, Math.max(LEAST, db)));
    if (value === this.#value) return;
    this.#move(value);
    this.#explain();
    cancelAnimationFrame(this.#sending);
    this.#sending = requestAnimationFrame(() => {
      this.#sending = 0;
      ask("set_limit", { db: value });
    });
  }

  #move(db) {
    this.#value = db;
    const { does, leaves } = amount(db, this.#model);
    this.#element.style.setProperty("--height", (db - LEAST) / (MOST - LEAST));
    mark(this.#slider, "aria-valuenow", db);
    mark(this.#slider, "aria-valuetext", `${does}. ${leaves}`);
    write(this.#text.children[0], does);
    write(this.#text.children[1], leaves);
    this.#water.rest = ((MOST - db) / (MOST - LEAST)) ** 1.2;
    this.#keepRoom();
  }

  #explain() {
    const effect = this.#text.children[1];
    effect.hidden = false;
    clearTimeout(this.#explaining);
    this.#explaining = setTimeout(() => (effect.hidden = true), EXPLAINED);
  }
}
