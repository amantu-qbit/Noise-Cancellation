// The first run: three short steps along the way of the sound, from the
// microphone past the threshold to the call app.

import { call } from "./bridge.js";
import { LiveWater } from "./live-water.js";
import { byId, copy, mark, showNotice, write } from "./parts.js";
import { setupOf, trayOf, troubleOf, unbroken } from "./words.js";

const page = byId("first");
const next = byId("first-next");
const microphones = byId("first-microphones");
const water = new LiveWater(byId("first-water"));

const TITLES = ["Which microphone do you use?", "A microphone for your call app", "Pick it in your call app"];
const LISTEN = {
  title: "Let Quell listen",
  text: "Then say something and watch the water. Nothing you say leaves this computer.",
  actions: [{ text: "Switch the microphone on", main: true, run: () => call("set_live", { on: true }) }],
};
const READY = {
  builtin: "Quell brings a microphone of its own, which is already there. You have nothing to do.",
  driver: "It is on your Mac now. You won’t have to do this again.",
  cable: "That is what the free driver by VB-Audio calls the microphone Quell speaks into. It is there, you have nothing to do.",
};
const METERS_OF_SPEECH = 15; // half a second of it, before Quell is sure to hear somebody

let state;
let step = 0;
let speech = 0;
let known;

byId("first-skip").addEventListener("click", finish);
byId("first-back").addEventListener("click", () => go(step - 1));
next.addEventListener("click", () => (step === 2 ? finish() : go(step + 1)));
microphones.addEventListener("change", ({ target }) => call("choose_input", { id: target.value }));

function finish() {
  call("set_setting", { name: "first_run_done", value: true });
}

function go(to) {
  step = to;
  render(state);
  byId("first-title").focus();
}

export const recolour = () => water.recolour();

export function hear(meter) {
  water.add(meter);
  if (step > 0 || speech === METERS_OF_SPEECH || meter.speech < 0.5) return;
  if (++speech === METERS_OF_SPEECH) render(state);
}

export function render(now) {
  state = now;
  const running = state.live.status === "running";
  const heard = running && speech === METERS_OF_SPEECH;
  mark(page, "data-step", step);
  write(byId("first-title"), TITLES[step]);
  write(byId("first-note"), step === 0 && running ? (heard ? "Quell hears you" : "Say something and watch the water") : "");
  page.querySelectorAll("li").forEach((item, at) => mark(item, "aria-current", at === step ? "step" : "false"));
  water.flowing = running && step === 0;
  showNotice(byId("first-notice"), noticeOf(running));
  showMicrophones();

  const open = step === 0 ? !running : step === 1 && setupOf(state) !== null;
  microphones.hidden = step !== 0;
  byId("first-apps").hidden = step !== 2;
  byId("first-back").hidden = step === 0;
  write(next, step === 2 ? "Done" : open ? "Later" : "Next");
  next.classList.toggle("main", !open);
}

function noticeOf(running) {
  const { microphone, live, settings } = state;
  if (step === 0) return troubleOf(state) ?? (running || live.status === "starting" ? null : LISTEN);
  if (step === 1) return setupOf(state) ?? { title: unbroken(microphone.name), text: READY[microphone.method], actions: [] };
  const goesOn = live.on && settings.keep_in_tray ? ` Then you can close this window: Quell goes on working ${trayOf(state)}.` : "";
  return {
    title: unbroken(microphone.name),
    text: `Choose this microphone in the sound settings of your call app.${goesOn}`,
    actions: [{ text: "Copy the name", run: (button) => copy(microphone.name, button) }],
  };
}

function showMicrophones() {
  const { inputs } = state.devices;
  if (known !== JSON.stringify(inputs)) {
    known = JSON.stringify(inputs);
    microphones.replaceChildren(
      ...inputs.map(({ id, name }) => {
        const choice = byId("microphone-choice").content.firstElementChild.cloneNode(true);
        choice.querySelector("input").value = id;
        write(choice.querySelector("span"), name);
        return choice;
      }),
    );
  }
  const chosen = state.live.input ?? inputs.find((device) => device.default)?.id;
  for (const input of microphones.querySelectorAll("input")) input.checked = input.value === chosen;
}
