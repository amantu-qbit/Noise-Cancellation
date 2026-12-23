// What the window says about the engine, the devices and what can go wrong.

import { call } from "./bridge.js";
import { answer } from "./parts.js";

const link = (what, text, main) => ({ text, main, run: () => call("open_link", { what }) });
const again = { text: "Try again", main: true, run: () => call("set_live", { on: true }) };

const HELP = {
  permission: {
    text: "Allow it in the privacy settings of your computer, then try again.",
    actions: [link("privacy_settings", "Open privacy settings", true), { ...again, main: false }],
  },
  no_microphone: {
    text: "Plug one in or switch your headset on, then try again.",
    actions: [again, link("sound_settings", "Open sound settings")],
  },
  microphone_lost: {
    text: "Plug it in again, or choose another microphone below.",
    actions: [again],
  },
  no_output: {
    text: "Choose below where the clean sound should go, then try again.",
    actions: [again, link("sound_settings", "Open sound settings")],
  },
  busy: {
    text: "Close that app, or choose another microphone below.",
    actions: [again],
  },
  other: {
    text: "Try again. If it keeps happening, look for help or tell us about it.",
    actions: [again, link("help", "Get help")],
  },
};

/** Why no sound flows, and what to do about it. */
export function troubleOf({ live }) {
  if (!live.error) return null;
  return { title: live.error.message, ...(HELP[live.error.code] ?? HELP.other) };
}

/** Text in which no line ends at a hyphen, as names are to be read in one piece. */
export const unbroken = (text) => text.replaceAll("-", "-\u2060");

const install = (text) => ({ text, main: true, run: () => call("microphone_install") });
const check = (text) => ({ text, run: look });

async function look(button) {
  await call("microphone_check");
  // Had it been found, this button would be gone by now.
  if (button.offsetParent) answer(button, "Not there yet");
}

const MISSING = {
  driver: {
    title: "Other apps can’t pick Quell yet",
    text: "Quell adds a microphone to your Mac that they can use. It takes one click and your password, once.",
    actions: [install("Add the Quell microphone")],
  },
  cable: {
    title: "Other apps can’t pick Quell yet",
    text: unbroken("Windows accepts an extra microphone only from a signed driver, and Quell has none of its own. VB-Audio has a free one, VB-CABLE: get it from their page, run its setup, then come back."),
    actions: [install("Open VB-Audio’s page"), check("I have installed it")],
  },
  builtin: {
    title: "The Quell microphone is not there",
    text: "Quell makes it anew whenever it starts. Check again, or close Quell and start it once more.",
    actions: [check("Check again")],
  },
};

/** What is still to be done before other apps can pick the Quell microphone. */
export function setupOf({ microphone }) {
  const { state, method } = microphone;
  if (state === "ready") return null;
  if (state === "installing")
    return { title: "Adding the Quell microphone", text: "This takes a few seconds. Your computer may ask for your password.", actions: [] };
  if (state === "needs_restart")
    return { title: "Restart the computer to finish", text: "After that, other apps can pick the Quell microphone.", actions: [check("Check again")] };
  return MISSING[method];
}

const AMOUNTS = [
  [60, "Take out all noise"],
  [42, "Take out nearly all noise"],
  [26, "Take out most noise"],
  [14, "Leave some of the room"],
  [0, "Leave most of the room"],
];

/** How much noise is taken out when it is lowered by at most `db`. */
export const amountInWords = (db) => AMOUNTS.find(([from]) => db >= from)[1];

/** From the decibels by which noise was lowered to what people can picture. */
export function timesLess(db) {
  const times = Math.round(10 ** (db / 20));
  return times < 2 ? "there was hardly any noise" : `${times} times less noise`;
}

/** Where Quell goes on working when its window is closed. */
export const trayOf = ({ platform }) => (platform === "macos" ? "in the menu bar" : "next to the clock");

export function duration(seconds) {
  const [hours, minutes, rest] = [seconds / 3600, (seconds / 60) % 60, seconds % 60].map(Math.floor);
  const two = (number) => String(number).padStart(2, "0");
  return hours ? `${hours}:${two(minutes)}:${two(rest)}` : `${minutes}:${two(rest)}`;
}
