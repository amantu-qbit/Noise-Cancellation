// Settings: a few plain questions, each answer kept as soon as it is given.

import { ask } from "./ask.js";
import { isLooking } from "./facts.js";
import { showNotice } from "./notice.js";
import { byId, write } from "./parts.js";
import { quit } from "./quitting.js";
import { LOOKING, readyOf, setupOf } from "./trouble.js";
import { listens, whenClosed } from "./words.js";

const page = byId("settings");

page.addEventListener("change", ({ target }) => {
  const { name, value, type, checked } = target;
  if (name === "model") ask("set_model", { model: value });
  else ask("set_setting", { name, value: type === "checkbox" ? checked : value });
});
byId("quit").addEventListener("click", quit);
for (const button of page.querySelectorAll("[data-link]")) {
  button.addEventListener("click", () => ask("open_link", { what: button.dataset.link }));
}

export function render(state) {
  const { settings, live, version } = state;
  for (const input of page.querySelectorAll("input")) {
    const now = input.name === "model" ? live.model : settings[input.name];
    input.checked = input.type === "checkbox" ? now : now === input.value;
  }
  write(byId("tray-hint"), whenClosed(state));
  showNotice(byId("settings-microphone"), isLooking(state) ? LOOKING : inShort(setupOf(state) ?? readyOf(state)));
  write(byId("version"), `Quell ${version}`);
  write(byId("about-listening"), listens(state));
}

/** Steps take more room than there is. They are on the live page. */
const inShort = (notice) =>
  notice.steps ? { title: notice.title, text: notice.text, actions: [{ text: "See what to do", open: "live" }] } : notice;
