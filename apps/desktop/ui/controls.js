// The controls that a browser does not have, or not like this.

import { mark, say, write } from "./parts.js";

/**
 * A switch between two words. Pressing a word chooses it; `choose(on)` is called
 * if it is not the one that is chosen already. Keys, and tools for people who
 * can't see the words, have nowhere to press: for them it flips.
 */
export function onChoice(element, choose) {
  element.addEventListener("click", ({ detail, clientX }) => {
    const on = element.getAttribute("aria-checked") === "true";
    const { left, width } = element.getBoundingClientRect();
    const wanted = detail === 0 ? !on : clientX > left + width / 2;
    if (wanted !== on) choose(wanted);
  });
}

const SEEK_KEYS = { ArrowRight: 1, ArrowUp: 1, ArrowLeft: -1, ArrowDown: -1, PageUp: 5, PageDown: -5, Home: -Infinity, End: Infinity };

/**
 * A stretch of time; `seek(share)` is called for the place somebody picks, as long
 * as it is a slider that works. A finger that only wants to scroll makes no click.
 */
export function onSeek(element, seek) {
  const works = () => element.matches("[role=slider]:not([aria-disabled=true])");
  const seconds = (end) => Number(element.getAttribute(`aria-value${end}`));
  element.addEventListener("click", ({ clientX }) => {
    const { left, width } = element.getBoundingClientRect();
    if (works()) seek((clientX - left) / width);
  });
  element.addEventListener("keydown", (event) => {
    const steps = SEEK_KEYS[event.key];
    if (!steps || !works()) return;
    event.preventDefault();
    const length = seconds("max");
    const step = length > 60 ? 5 : 0.5;
    seek(Math.min(0.99, Math.max(0, (seconds("now") + steps * step) / length)));
  });
}

/** The system's own menu lies unseen over text of ours, which can be set with more care. */
export class Picker {
  #select;
  #text;
  #options;
  #chosen;
  #known;

  constructor(select, choose) {
    this.#select = select;
    this.#text = select.parentElement.querySelector("span");
    select.addEventListener("change", () => choose(select.value || null));
    for (const press of ["pointerdown", "keydown"]) select.addEventListener(press, () => this.#fill());
  }

  /** `options`: `{ id, name }`; an id of null stands for the usual choice. `text`: what is chosen, in short. */
  show(options, chosen, text) {
    this.#options = options;
    this.#chosen = chosen ?? "";
    // It may be open. If its options moved now, somebody would choose another one than he points to.
    if (document.activeElement !== this.#select || this.#select.value !== this.#chosen) this.#fill();
    write(this.#text, text);
    mark(this.#text, "title", text); // which may be cut off
  }

  #fill() {
    const known = JSON.stringify(this.#options);
    if (known !== this.#known) {
      this.#known = known;
      this.#select.replaceChildren(...this.#options.map(({ id, name }) => new Option(name, id ?? "")));
    }
    if (this.#select.value !== this.#chosen) this.#select.value = this.#chosen;
  }
}

/** Copy a text, and have the button say for a moment what has come of it. */
export async function copy(text, button) {
  const done = await navigator.clipboard?.writeText(text).then(
    () => true,
    () => false,
  );
  answer(button, done || copyFromField(text) ? "Copied" : "That didn’t work");
}

/** Some web views keep the clipboard from pages that come with an app, but not from what is selected. */
function copyFromField(text) {
  const focused = document.activeElement;
  const field = Object.assign(document.createElement("textarea"), { value: text, className: "unseen" });
  document.body.append(field);
  field.focus();
  field.select();
  const done = document.execCommand("copy");
  field.remove();
  focused?.focus();
  return done;
}

function answer(button, text) {
  say(text);
  if (button.dataset.label) return;
  button.dataset.label = button.textContent;
  button.style.minWidth = `${button.offsetWidth}px`;
  button.textContent = text;
  setTimeout(() => {
    button.textContent = button.dataset.label;
    delete button.dataset.label;
  }, 2000);
}
