// The staff that stands in the water at the threshold. The higher its mark, the
// more of the noise is held back.

import { call } from "./bridge.js";
import { whenLaidOut } from "./look.js";
import { mark, write } from "./parts.js";
import { amountInWords } from "./words.js";

const LEAST = 6;
const MOST = 60; // stands for all of it
const LETTERS = 0.7; // of the height of a line of text that its letters take up
const STEPS = { ArrowUp: 3, ArrowRight: 3, ArrowDown: -3, ArrowLeft: -3, PageUp: 12, PageDown: -12, Home: -MOST, End: MOST };

export class Staff {
  #element;
  #water;
  #slider;
  #text;
  #value = MOST;
  #dragging = false;
  #sending = 0;

  constructor(element, water) {
    this.#element = element;
    this.#water = water;
    this.#slider = element.querySelector("[role=slider]");
    this.#text = element.querySelector("p");
    whenLaidOut(element, () => this.#makeRoom());
    element.addEventListener("pointerdown", (event) => this.#grab(event));
    this.#slider.addEventListener("keydown", (event) => {
      if (!STEPS[event.key]) return;
      event.preventDefault();
      this.#choose(this.#value + STEPS[event.key]);
    });
  }

  /** What the engine works with; not while the mark is being moved. */
  show(db) {
    if (!this.#dragging) this.#move(db);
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
    cancelAnimationFrame(this.#sending);
    this.#sending = requestAnimationFrame(() => call("set_limit", { db: value }));
  }

  #move(db) {
    this.#value = db;
    this.#element.style.setProperty("--height", (db - LEAST) / (MOST - LEAST));
    mark(this.#slider, "aria-valuenow", db);
    mark(this.#slider, "aria-valuetext", amountInWords(db));
    write(this.#text, amountInWords(db));
    this.#water.rest = ((MOST - db) / (MOST - LEAST)) ** 1.2;
    this.#makeRoom();
  }

  /** The lettering next to the mark interrupts whole lines, as it does on a chart. */
  #makeRoom() {
    const { offsetTop, offsetHeight } = this.#slider.parentElement;
    const middle = offsetTop + (offsetHeight * (MOST - this.#value)) / (MOST - LEAST);
    const half = (this.#text.offsetHeight * LETTERS) / 2;
    const [from, to] = this.#water.linesThrough(middle - half, middle + half);
    this.#text.style.setProperty("--above", `${middle - from}px`);
    this.#text.style.setProperty("--below", `${to - middle}px`);
  }
}
