// The page the window opens with: the switch, the living picture, the devices.

import { call } from "./bridge.js";
import { LiveWater } from "./live-water.js";
import { Picker, byId, copy, mark, onFlip, say, showNotice, write } from "./parts.js";
import { Staff } from "./staff.js";
import { setupOf, troubleOf, unbroken } from "./words.js";

const CALL_APP = "Your call app";
const TITLES = { off: "Quell is off", starting: "Quell is starting", running: "Quell is on" };
const TROUBLES = { no_output: "Quell can’t be heard", other: "Quell has stopped" };

const water = new LiveWater(byId("live-water"));
const staff = new Staff(byId("staff"), water);
const input = new Picker(byId("input"), (id) => call("choose_input", { id }));
const output = new Picker(byId("output"), (id) => call("choose_output", { id }));

let status;
let name;

onFlip(byId("power"), (on) => call("set_live", { on }));
byId("live-copy").addEventListener("click", ({ currentTarget }) => copy(name, currentTarget));
byId("echo").addEventListener("change", ({ target }) => call("set_echo", { on: target.checked }));
byId("listening").addEventListener("change", ({ target }) => call("set_listening", { on: target.checked }));

export const recolour = () => water.recolour();

export function render(state) {
  const { live, devices, microphone } = state;
  const running = live.status === "running";
  // With a device of the person's own choice, the Quell microphone is not needed.
  const toCallApp = live.output === null;
  const setup = toCallApp ? setupOf(state) : null;
  const notice = troubleOf(state) ?? (live.status === "off" ? setup : null);

  const title = live.error ? (TROUBLES[live.error.code] ?? "Quell can’t hear you") : TITLES[live.status];
  write(byId("live-title"), title);
  if (live.status !== status) {
    if (status) say(live.error?.message ?? title);
    if (!running) write(byId("live-note"), live.status === "off" ? "Switch it on before your call" : "");
    status = live.status;
  }
  mark(byId("live"), "data-status", live.status);
  mark(byId("power"), "aria-checked", live.on);
  water.flowing = running;
  staff.show(live.limit_db);
  showNotice(byId("live-notice"), notice);
  byId("live-lettering").hidden = live.status !== "off" || notice !== null;

  const usual = devices.inputs.find((device) => device.default);
  input.show(
    [{ id: null, text: usual ? `Same as the computer (${usual.name})` : "Same as the computer" }, ...devices.inputs.map(toOption)],
    live.input,
    (devices.inputs.find(({ id }) => id === live.input) ?? usual)?.name ?? "No microphone",
  );
  const device = devices.outputs.find(({ id }) => id === live.output);
  output.show([{ id: null, text: CALL_APP }, ...devices.outputs.map(toOption)], live.output, device?.name ?? CALL_APP);
  byId("echo").checked = live.echo;
  byId("listening").checked = live.listening;
  byId("listening").disabled = !running;
  write(byId("listening-hint"), running ? "Put on headphones first" : "While Quell is on");

  name = microphone.name;
  write(byId("live-heard"), toCallApp ? "What others hear" : "What comes out");
  byId("live-name").hidden = setup !== null && notice === setup;
  write(byId("live-name-label"), setup ? "Other apps can’t pick this yet" : toCallApp ? "There, pick this microphone" : CALL_APP);
  write(byId("live-name-value"), toCallApp ? unbroken(name) : "hears nothing from Quell now");
  byId("live-copy").hidden = !toCallApp || setup !== null;
  byId("live-setup").hidden = setup === null;
}

const toOption = ({ id, name }) => ({ id, text: name });

// How much noise is taken out, followed slowly and put into words once in a while.
const NOTES = [
  [0.16, "Taking out a lot of noise"],
  [0.05, "Taking out some noise"],
  [0, "It is quiet around you"],
];
let noise = 0;
let meters = 0;

export function hear(meter) {
  water.add(meter);
  const { before, after } = meter;
  const now = before.reduce((sum, loudness, band) => sum + Math.sqrt(Math.max(0, loudness ** 2 - after[band] ** 2)), 0) / before.length;
  noise += (now - noise) * (meters ? 0.03 : 1);
  if (meters++ % 45 === 0) write(byId("live-note"), NOTES.find(([from]) => noise >= from)[1]);
}
