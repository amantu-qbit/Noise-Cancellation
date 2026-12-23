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

/** Two lines above the horizon: whose sound it is, and what it is like. `null` if there is nothing to say. */
export function caption(element, words) {
  element.hidden = !words;
  if (!words) return;
  write(element.children[0], words[0]);
  write(element.children[1], words[1]);
}
