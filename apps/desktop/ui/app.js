// Puts the pages together: hands them the engine's state and knows which one is open.

import { call, on } from "./bridge.js";
import * as files from "./files.js";
import * as first from "./first.js";
import * as live from "./live.js";
import { byId, mark } from "./parts.js";
import * as settings from "./settings.js";
import * as trial from "./trial.js";

const pages = { live, trial, files, settings, first };
const darkSystem = matchMedia("(prefers-color-scheme: dark)");
let state;
let open;

function show(name, focus = `${name}-title`) {
  if (name === open) return;
  const left = open;
  const inPages = byId("pages").contains(document.activeElement);
  open = name;
  for (const page of Object.keys(pages)) byId(page).hidden = page !== name;
  byId("pages").hidden = name === "first";
  for (const button of byId("pages").children) {
    // The trial belongs to the live page.
    mark(button, "aria-current", button.dataset.open === (name === "trial" ? "live" : name) ? "page" : "false");
  }
  scrollTo(0, 0);
  if (!left) return;
  pages[left].leave?.();
  // What had the focus is gone with its page.
  if (!inPages) byId(focus).focus();
}

function render(next) {
  state = next;
  colour();
  for (const page of Object.values(pages)) page.render(state);
  const { first_run_done } = state.settings;
  if (!open) {
    show(first_run_done ? "live" : "first");
    document.body.hidden = false;
  } else if (open === "first" && first_run_done) show("live");
}

function colour() {
  const { theme } = state.settings;
  const wanted = theme === "system" ? (darkSystem.matches ? "dark" : "light") : theme;
  if (document.documentElement.dataset.theme === wanted) return;
  document.documentElement.dataset.theme = wanted;
  for (const page of Object.values(pages)) page.recolour?.();
}
darkSystem.addEventListener("change", colour);

document.addEventListener("click", ({ target }) => {
  const button = target.closest("[data-open]");
  if (button) show(button.dataset.open, button.dataset.focus);
});
document.addEventListener("keydown", ({ key }) => {
  if (key === "Escape" && open === "trial") show("live", "open-trial");
});

// The engine takes in the files that are dropped. The window shows that it is ready for them.
function drag(what) {
  byId("drop").hidden = what !== "enter";
  if (what !== "drop") return;
  if (open === "first") call("set_setting", { name: "first_run_done", value: true });
  show("files");
}

await Promise.all([
  on("state", render),
  on("playback", files.follow),
  on("meter", (meter) => pages[open]?.hear?.(meter)),
  on("drag", drag),
]);
await call("greet");
