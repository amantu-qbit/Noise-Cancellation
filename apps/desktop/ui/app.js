// Puts the pages together: hands them the engine's state, knows which one is
// open, and shows on every page how things are.

import { ask, complain, forget, onRefusal } from "./ask.js";
import { call, holdWindow, on } from "./bridge.js";
import { onPatienceLost, sortOut } from "./facts.js";
import * as files from "./files.js";
import * as first from "./first.js";
import * as live from "./live.js";
import { byId, mark, write } from "./parts.js";
import { quit } from "./quitting.js";
import * as settings from "./settings.js";
import * as trial from "./trial.js";
import { troubleOf } from "./trouble.js";
import { unbroken } from "./words.js";

const pages = { live, trial, files, settings, first };
const nav = byId("pages");
const darkSystem = matchMedia("(prefers-color-scheme: dark)");
const systemColours = matchMedia("(forced-colors: active)");
let state;
let open;
let isPast = false; // whether the complaint is about something on a page that has been left

function show(wanted, focus) {
  // The guide takes the place of the live page until it has been read.
  const name = wanted === "live" && first.isDue(state) ? "first" : wanted;
  if (name === open) return;
  const left = open;
  const inNav = nav.contains(document.activeElement);
  open = name;
  for (const page of Object.keys(pages)) byId(page).hidden = page !== name;
  nav.hidden = name === "first";
  for (const button of nav.children) {
    // The trial belongs to the live page.
    mark(button, "aria-current", button.dataset.open === (name === "trial" ? "live" : name) ? "page" : "false");
  }
  scrollTo(0, 0);
  forget();
  if (state.complaint) {
    isPast = true;
    state.complaint = null;
    pages[left]?.render(state);
  }
  byId(name).querySelector("header").prepend(byId("news"));
  showNews();
  if (!left) return;
  pages[left].leave?.();
  // What had the focus is gone with its page.
  if (!inNav || nav.hidden) byId(focus ?? `${name}-title`).focus();
}

function render(next) {
  state = sortOut(next);
  if (!state.complaint) isPast = false;
  else if (isPast) state.complaint = null;
  colour();
  for (const page of Object.values(pages)) page.render(state);
  if (!open) {
    show("live");
    document.body.hidden = false;
  } else if (open === "first" && !first.isDue(state)) show("live");
  else showNews();
  // Without an icon to come back to, closing the window ends the app. Then it first asks about what would be lost.
  holdWindow(!state.settings.keep_in_tray && files.countUnsaved() > 0);
}

/** Whether Quell is on, off or in trouble; and in words what is wrong, unless the page says it itself. */
function showNews() {
  const trouble = troubleOf(state);
  const is = trouble ? "trouble" : state.live.on ? "on" : "off";
  mark(byId("sign"), "data-is", is);
  mark(byId("sign"), "aria-label", `Live, ${trouble ?? `Quell is ${is}`}`);
  const said = byId(open).querySelector(".notice:not([hidden])")?.getAttribute("aria-label");
  byId("trouble").hidden = !trouble || trouble === said || open === "first";
  write(byId("trouble").querySelector("span"), unbroken(trouble?.replace(/\.?$/, ".") ?? ""));
  const complaint = state.complaint?.message;
  complain(complaint && complaint !== said ? complaint : "");
}

function colour() {
  // Whoever needs the colours of the system gets a picture that goes with them.
  const theme = systemColours.matches ? "system" : state.settings.theme;
  const wanted = theme === "system" ? (darkSystem.matches ? "dark" : "light") : theme;
  if (document.documentElement.dataset.theme === wanted) return;
  document.documentElement.dataset.theme = wanted;
  // Nobody can miss a window that changes from day to night.
  byId("drop").dataset.theme = wanted === "dark" ? "light" : "dark";
  for (const page of Object.values(pages)) page.recolour?.();
}
for (const system of [darkSystem, systemColours]) system.addEventListener("change", () => state && colour());

// Many people press everything twice. The second press would hit what the first has put in its place.
document.addEventListener(
  "click",
  (event) => {
    if (event.detail > 1 && event.target.closest("button")) event.stopPropagation();
  },
  { capture: true },
);

document.addEventListener("click", ({ target }) => {
  const button = target.closest("[data-open]");
  if (button) show(button.dataset.open, button.dataset.focus);
});
document.addEventListener("keydown", ({ key }) => {
  if (key === "Escape" && open === "trial") show("live", "open-trial");
});

// Whoever comes back to the window may have installed the microphone meanwhile.
addEventListener("focus", async () => {
  if (!state || state.microphone.state === "ready") return;
  await call("microphone_check").catch(() => {});
  render(state); // if it is still not there, that is worth a word
});

// The engine takes in the files that are dropped. The window shows that it is ready for them.
function drag(what) {
  if (what === "enter") for (const sheet of document.querySelectorAll("dialog[open]")) sheet.close();
  byId("drop").hidden = what !== "enter";
  if (what === "drop") show("files");
}

function hear(meter) {
  // The living picture goes on unseen, or it would begin anew whenever its page is opened.
  live.hear(meter, open === "live");
  if (open === "first") first.hear(meter);
}

/** Nothing that can be heard goes on behind a closed window. `isHeld`: it is still open, because something would be lost. */
function close(isHeld) {
  pages[open].leave?.();
  if (state.live.listening) ask("set_listening", { on: false });
  if (isHeld) quit();
}

const renderAgain = () => state && render(state);
onRefusal(renderAgain);
onPatienceLost(renderAgain);
first.onPutOff(renderAgain);
await Promise.all([on("state", render), on("playback", files.follow), on("meter", hear), on("drag", drag), on("close", close), on("quit", quit)]);
await ask("greet");
