// Settings: a few plain questions, each answer kept as soon as it is given.

import { call } from "./bridge.js";
import { byId, showNotice, write } from "./parts.js";
import { setupOf, trayOf, unbroken } from "./words.js";

const page = byId("settings");

page.addEventListener("change", ({ target }) => {
  const { name, value, type, checked } = target;
  if (name === "model") call("set_model", { model: value });
  else call("set_setting", { name, value: type === "checkbox" ? checked : value });
});
for (const button of page.querySelectorAll("[data-link]")) {
  button.addEventListener("click", () => call("open_link", { what: button.dataset.link }));
}

const READY = {
  builtin: "It is there whenever Quell runs. Nothing had to be installed.",
  driver: "It is on this Mac, for every app to pick.",
  cable: "The driver by VB-Audio is installed. To remove it, run its setup once more.",
};
const REMOVE = { text: "Remove it", run: () => call("microphone_remove") };

export function render(state) {
  const { settings, live, microphone, version } = state;
  for (const input of page.querySelectorAll("input")) {
    const now = input.name === "model" ? live.model : settings[input.name];
    input.checked = input.type === "checkbox" ? now : now === input.value;
  }
  write(byId("tray-hint"), `It stays ${trayOf(state)}`);
  const { name, method } = microphone;
  showNotice(byId("settings-microphone"), setupOf(state) ?? { title: unbroken(name), text: READY[method], actions: method === "driver" ? [REMOVE] : [] });
  write(byId("version"), `Quell ${version}`);
}
