// Small things the pages have in common.

export const byId = (id) => document.getElementById(id);

// The state comes in up to 30 times a second while something plays, so the
// page is only touched where something has changed.
export function write(element, text) {
  if (element.textContent !== text) element.textContent = text;
}
export function mark(element, attribute, value) {
  if (element.getAttribute(attribute) !== String(value)) element.setAttribute(attribute, value);
}

/** Tell those who listen to the page what others see. */
export function say(text) {
  byId("spoken").textContent = "";
  setTimeout(() => write(byId("spoken"), text), 60); // or the same words would not be said twice
}

/** A switch between two words; `flip(on)` is called when somebody presses it. */
export function onFlip(element, flip) {
  element.addEventListener("click", () => flip(element.getAttribute("aria-checked") !== "true"));
}

const SEEK_KEYS = { ArrowRight: 1, ArrowUp: 1, ArrowLeft: -1, ArrowDown: -1, PageUp: 5, PageDown: -5, Home: -Infinity };

/** A stretch of time with the role of a slider; `seek(share)` is called for the place somebody picks. */
export function onSeek(element, seek) {
  const seconds = (end) => Number(element.getAttribute(`aria-value${end}`));
  element.addEventListener("pointerdown", ({ button, clientX }) => {
    const { left, width } = element.getBoundingClientRect();
    if (button === 0 && element.getAttribute("role") === "slider") seek((clientX - left) / width);
  });
  element.addEventListener("keydown", (event) => {
    const steps = SEEK_KEYS[event.key];
    if (!steps) return;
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
  #known;

  constructor(select, choose) {
    this.#select = select;
    this.#text = select.parentElement.querySelector("span");
    select.addEventListener("change", () => choose(select.value || null));
  }

  /** `options`: `{ id, text }`; an id of null stands for the usual choice. */
  show(options, chosen, text) {
    const known = JSON.stringify(options);
    if (known !== this.#known) {
      this.#known = known;
      this.#select.replaceChildren(...options.map((option) => new Option(option.text, option.id ?? "")));
    }
    if (this.#select.value !== (chosen ?? "")) this.#select.value = chosen ?? "";
    write(this.#text, text);
  }
}

/** A heading, a text and what can be done, in elements that are already there. */
export function showNotice(element, notice) {
  element.hidden = !notice;
  const known = JSON.stringify(notice);
  if (!notice || element.dataset.known === known) return;
  element.dataset.known = known;
  element.querySelector("h2, h3").textContent = notice.title;
  element.querySelector("p").textContent = notice.text;
  element.querySelector(".actions").replaceChildren(...notice.actions.map(toButton));
}

function toButton({ text, main = false, run }) {
  const button = document.createElement("button");
  button.type = "button";
  button.className = main ? "button main" : "button";
  button.textContent = text;
  button.addEventListener("click", () => run(button));
  return button;
}

/** Let a button say for a moment what has come of it. */
export function answer(button, text) {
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
