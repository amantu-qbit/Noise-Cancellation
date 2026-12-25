// The page the window opens with: the switch, the living picture, the devices.

import { ask } from "./ask.js";
import { Picker, copy, onChoice } from "./controls.js";
import { hasGivenWay, isCalled, isEverywhere, isHearing, isLooking, isUnderWay, shouldBeEverywhere } from "./facts.js";
import { isDue as isGuideDue } from "./first.js";
import { Hearing } from "./hearing.js";
import { LiveWater } from "./live-water.js";
import { showNotice } from "./notice.js";
import { byId, caption, mark, say, write } from "./parts.js";
import { keepRoom } from "./room.js";
import { Staff } from "./staff.js";
import { errorOf, leakOf, setupOf, strayOf } from "./trouble.js";
import { showWhere } from "./where.js";
import { IS_MUTED, unbroken } from "./words.js";

const CALL_APP = "Your call app";
const TROUBLES = { no_output: "Quell isn’t heard", other: "Quell has stopped" };
const REFUSED = 5000; // milliseconds after which the system will not make the Quell microphone that of every app any more
const DEAF = 2000; // milliseconds until Quell has had the time to find the loudspeakers

const page = byId("live");
const water = new LiveWater(byId("live-water"));
const staff = new Staff(byId("staff"), water);
const hearing = new Hearing();
const input = new Picker(byId("input"), (id) => ask("choose_input", { id }));
const output = new Picker(byId("output"), (id) => ask("choose_output", { id }));

let state;
let title;
let callMicrophone; // the name of the one that the call app has to pick, if the sound goes there
let echoSince = 0; // when the echo began to be taken out
let muted = false;
let refusing = null; // runs while every app should use Quell and does not
let isRefused = false;
let hasSteppedBack = false; // Quell itself has switched "every app" off
let isByHand = false; // the person has

onChoice(byId("power"), (on) => ask("set_live", { on }));
byId("echo").addEventListener("change", ({ target }) => ask("set_echo", { on: target.checked }));
byId("voice").addEventListener("change", ({ target }) => ask("set_voice", { on: target.checked }));
byId("only-mine").addEventListener("change", ({ target }) => ask("set_only_mine", { on: target.checked }));
byId("every").addEventListener("change", ({ target }) => {
  isByHand = !target.checked;
  ask("set_every_app", { on: target.checked });
});
byId("listening").addEventListener("change", ({ target }) => ask("set_listening", { on: target.checked }));
byId("call-copy").addEventListener("click", ({ currentTarget }) => copy(callMicrophone, currentTarget));
byId("call-where").addEventListener("click", ({ currentTarget }) => showWhere(callMicrophone, isEverywhere(state), currentTarget));
byId("call-renew").querySelector("button").addEventListener("click", () => ask("microphone_install"));
keepRoom(byId("live-notice"), water);
keepRoom(byId("live-lettering"), water);

const retry = () => ask("set_live", { on: true });

export const recolour = () => water.recolour();

export function render(next) {
  if (next.live.echo && !state?.live.echo) echoSince = performance.now();
  watchEverywhere(next);
  state = next;
  hearing.follow(state);
  const { live } = state;
  callMicrophone = callMicrophoneOf(state);
  const setup = live.output === null ? setupOf(state) : null;
  const notice = errorOf(live.error, state, live.on ? retry : null) ?? setup ?? strayOf(state) ?? leakOf(state);

  showTitle();
  const status = isUnderWay(state) ? "starting" : live.status;
  mark(page, "data-status", status);
  mark(page, "data-on", live.on);
  mark(byId("power"), "aria-checked", live.on);
  // While no sound flows the switch is not filled, even though it is on.
  mark(byId("power"), "data-filled", live.on && (status === "running" || status === "error"));
  water.flowing = isHearing(state);
  staff.show(live);
  showNotice(byId("live-notice"), notice);
  byId("live-lettering").hidden = live.status !== "off" || notice !== null;
  write(byId("live-lettering"), isCalled(state) ? "letting it through" : "not listening");
  showSound();
  showDevices();
  showCall();
}

/** The Quell microphone, as long as there is sound to be had from it, or a cable driver that takes its place. */
function callMicrophoneOf({ live, microphone, devices, platform }) {
  if (live.output === null) return microphone.state === "ready" && !hasGivenWay({ live, microphone }) ? microphone.name : null;
  const cable = devices.outputs.find(({ id, kind }) => id === live.output && kind === "virtual");
  return platform === "macos" && cable ? cable.name : null; // elsewhere its two ends have different names
}

/** `seen`: whether the page is open. */
export function hear(meter, seen) {
  water.add(meter);
  if (!hearing.add(meter)) return;
  showSound();
  if (seen && hearing.isMuted && !muted) say(IS_MUTED);
  muted = hearing.isMuted;
}

function showTitle() {
  const { on, error } = state.live;
  const before = title;
  title = !on ? "Quell is off" : isUnderWay(state) ? "Almost there" : !error ? "Quell is on" : (TROUBLES[error.code] ?? "Quell can’t hear you");
  write(byId("live-title"), title);
  // The guide speaks for itself.
  if (!before || before === title || isGuideDue(state)) return;
  const more = error?.message ?? (!on && isCalled(state) ? "The call hears the noise, too." : "");
  say(`${title}. ${more}`);
}

/** What there is to say about the sound at the moment. */
function showSound() {
  const { live } = state;
  caption(byId("live-heard"), isHearing(state) ? ["Your microphone hears", hearing.heard] : (STILL[live.status] ?? null));
  caption(byId("live-sent"), sentOf(state));
  const isDeaf = live.status === "running" && live.echo && !live.echo_active && performance.now() - Math.max(hearing.since, echoSince) > DEAF;
  write(byId("echo-hint"), isDeaf ? "Can’t hear the loudspeakers just now" : "So that others don’t hear themselves");
}

const STILL = {
  waiting: ["Your microphone is", "ready for your next call"],
  starting: ["Your microphone is", "starting"],
};

function sentOf({ live, microphone }) {
  const isStray = strayOf(state) !== null;
  const others = live.output === null || callMicrophone || isStray ? "Others hear" : "What comes out";
  if (isStray) return [others, "nothing at the moment"];
  if (hasGivenWay(state) && !isCalled(state)) return [others, "you without Quell"];
  if (live.status === "running") return [others, hearing.sent];
  if (!live.on && !isCalled(state)) return null;
  if (live.error) return [others, live.output === null && microphone.state !== "ready" ? "nothing yet" : "nothing at the moment"];
  return live.on ? null : [others, "the noise, too"];
}

function showDevices() {
  const { live, devices, names } = state;
  const usual = devices.inputs.find((device) => device.default)?.name;
  const sameAsComputer = usual
    ? { name: `Same as the computer (${usual})`, text: usual }
    : { name: "Same as the computer", text: isLooking(state) ? "Looking for it" : "No microphone" };
  choose(input, sameAsComputer, devices.inputs, live.input, names.input);
  choose(output, { name: CALL_APP, text: CALL_APP }, devices.outputs, live.output, names.output);
  // Then there is no telling when somebody needs the sound.
  byId("output-hint").hidden = live.output === null;

  const possible = isHearing(state) || (live.on && !live.error);
  byId("echo").checked = live.echo;
  byId("voice").checked = live.voice;
  byId("only-mine").checked = live.only_mine;
  byId("listening").checked = live.listening;
  byId("listening").disabled = !possible;
  write(byId("listening-hint"), possible ? "Put on headphones first" : "When Quell hears you");
}

/** `usual`: `{ name, text }` of what is used unless a device is `chosen`. One that is gone keeps its place, and its name. */
function choose(picker, usual, devices, chosen, known) {
  const options = [{ id: null, name: usual.name }, ...devices.map(({ id, name }) => ({ id, name }))];
  if (chosen && !devices.some(({ id }) => id === chosen)) options.push({ id: chosen, name: `${known ?? "The chosen one"}, not connected` });
  picker.show(options, chosen, chosen ? options.find(({ id }) => id === chosen).name : usual.text);
}

/** Notice what the state alone does not tell: that Quell has given in to somebody else, or the system does not give in to Quell. */
function watchEverywhere(next) {
  const { every_app: on } = next.live;
  if (on) hasSteppedBack = isByHand = false;
  else if (state?.live.every_app && !isByHand) {
    hasSteppedBack = true;
    say(STEPPED_BACK);
  }
  if (!shouldBeEverywhere(next)) {
    clearTimeout(refusing);
    refusing = null;
    isRefused = false;
  } else {
    refusing ??= setTimeout(() => {
      isRefused = true;
      showCall();
    }, REFUSED);
  }
}

const STEPPED_BACK = "Another microphone was chosen for all apps, so Quell has stepped back";

/** What there is to know about the switch for every app. */
function everywhereOf() {
  const { live, devices } = state;
  if (!live.every_app) return hasSteppedBack ? STEPPED_BACK : "Then you don’t have to pick it";
  if (live.output !== null) return "Not while the clean sound goes somewhere else";
  if (isEverywhere(state)) return "If an app uses another one, pick this one there";
  if (devices.inputs.length === 0 && !isLooking(state)) return "As soon as a microphone is connected";
  if (live.error) return "Until Quell hears you, your apps use your own microphone";
  return isRefused ? "Your system doesn’t allow it. Pick it in your app yourself." : "This takes a moment";
}

function showCall() {
  const { live, microphone } = state;
  byId("call").hidden = !callMicrophone && microphone.state !== "ready";
  write(byId("call-label"), !callMicrophone ? "The Quell microphone" : isEverywhere(state) ? "Microphone of every app" : "In your call app, pick");
  byId("every").closest("label").hidden = microphone.state !== "ready";
  byId("every").checked = live.every_app;
  write(byId("every-hint"), everywhereOf());
  write(byId("call-name"), callMicrophone ? unbroken(callMicrophone) : "is silent now");
  byId("call-links").hidden = !callMicrophone;
  byId("call-use").hidden = !isCalled(state);
  // Renewing it would cut off whoever is talking.
  byId("call-renew").hidden = !microphone.outdated || microphone.in_use;
  byId("call-outdated").hidden = !microphone.outdated || !microphone.in_use;
}
