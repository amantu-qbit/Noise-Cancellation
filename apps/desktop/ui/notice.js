// A notice says what is the matter and offers what can be done about it.

import { mark } from "./parts.js";
import { unbroken } from "./words.js";

/**
 * `notice`: `{ title, text, steps, notes, actions, wall, busy }`, or null. All but the
 * title may be missing. An action is `{ text, run, main }`, where `run` is given its
 * button, or `{ text, open }` with the name of a page. A `wall` leaves nothing of the
 * picture behind it, because nothing gets there. `busy`: it only takes some time.
 */
export function showNotice(element, notice) {
  const known = JSON.stringify(notice);
  if (element.dataset.known === known) return;
  element.dataset.known = known;
  // The button that was just pressed may be gone.
  const lost = element.contains(document.activeElement);
  element.hidden = !notice;
  element.classList.toggle("wall", Boolean(notice?.wall));
  element.classList.toggle("busy", Boolean(notice?.busy));
  element.replaceChildren(...(notice ? partsOf(notice, element.dataset.heading ?? "h2") : []));
  if (notice) mark(element, "aria-label", notice.title);
  if (lost) (element.querySelector("h2, h3") ?? element.closest(".page").querySelector("h1")).focus();
}

function partsOf({ title, text, steps, notes = [], actions = [] }, heading) {
  const sentence = (name, words) => make(name, unbroken(words));
  const parts = [sentence(heading, title)];
  parts[0].tabIndex = -1;
  if (text) parts.push(sentence("p", text));
  if (steps) parts.push(make("ol", ...steps.map((step) => sentence("li", step))));
  parts.push(...notes.map((note) => sentence("small", note)));
  if (actions.length) {
    const row = make("div", ...actions.map(toButton));
    row.className = "actions";
    parts.push(row);
  }
  return parts;
}

function toButton({ text, run, open, main = false }) {
  const button = make("button", text);
  button.type = "button";
  button.className = main ? "button main" : "link";
  if (open) button.dataset.open = open;
  else button.addEventListener("click", () => run(button));
  return button;
}

function make(name, ...content) {
  const element = document.createElement(name);
  element.append(...content);
  return element;
}
