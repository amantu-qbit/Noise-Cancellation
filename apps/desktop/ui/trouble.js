// What can keep a person from being heard, and what can be done about it.

import { ask } from "./ask.js";
import { hasGivenWay, isLooking, isUnderWay } from "./facts.js";
import { outputOf } from "./words.js";

const ALLOW = {
  macos: "If macOS asks, press Allow. If it doesn’t, allow it in System Settings, under Privacy & Security, Microphone.",
  windows: "Allow it in the Windows settings, under Privacy & security, Microphone.",
  linux: "Allow it in the settings of your system.",
};

const link = (what, text, main) => ({ text, main, run: () => ask("open_link", { what }) });
const install = (text, main) => ({ text, main, run: () => ask("microphone_install") });
const REMOVE = { text: "Remove it", run: () => ask("microphone_remove") };

/**
 * What the engine says is wrong: `error`, unless it is only that the Quell microphone
 * is missing, which is for `setupOf`. `again` tries again what went wrong, if there is
 * anything to try.
 */
export function errorOf(error, state, again) {
  const { live, microphone, platform } = state;
  if (!error || (error.code === "no_output" && setupOf(state))) return null;
  // As long as somebody needs the sound, the engine tries again and again. It can't know when an app gives a device back.
  const goesOn = live.on || microphone.in_use || hasGivenWay(state);
  const then = goesOn ? "and Quell goes on by itself" : "then try again";
  const helps = again && (!goesOn || error.code === "busy" || error.code === "other");
  const retry = (main) => helps && { text: "Try again", main, run: again };
  const other = { text: "If it keeps happening, get help or tell us about it.", actions: [retry(true), link("help", "Get help")] };
  const { text, actions } =
    {
      // The question of a system can be on the screen, or behind another window.
      asking: { text: `Press Allow in its window, ${then}.`, actions: [] },
      permission: { text: ALLOW[platform], actions: [link("privacy_settings", "Open the settings", platform !== "macos"), retry(false)] },
      no_microphone: {
        text: `Plug one in or switch your headset on, ${then}.`,
        actions: [retry(true), link("sound_settings", "Open the sound settings")],
      },
      microphone_lost: { text: `Plug it in again, ${then}. Or choose another microphone.`, actions: [retry(true)] },
      no_output: {
        text: live.on ? `Plug it in again, ${then}. Or choose another place for the clean sound.` : `Connect headphones or loudspeakers, ${then}.`,
        actions: [retry(true)],
      },
      busy: { text: `Close that app, ${then}.`, actions: [retry(true)] },
    }[error.code] ?? other;
  return { title: error.message, text, actions: actions.filter(Boolean), wall: true, busy: isUnderWay(state) };
}

let sentForCable = false; // since then it is worth saying that it is still not there

/** For places where something would have to be said about devices that are not known yet. */
export const LOOKING = { title: "Looking for your devices", text: "This takes a moment.", busy: true };

/** What is still to be done before call apps can pick the Quell microphone. */
export function setupOf(state) {
  const { state: is, method } = state.microphone;
  if (is === "ready" || isLooking(state)) return null;
  return { wall: true, ...(is === "missing" ? MISSING[method](state) : UNFINISHED[is](state)) };
}

const CANT_PICK = "Your call can’t pick Quell yet";
const PAUSE = "The sound of your Mac stops for a moment.";
const MISSING = {
  driver: () => ({
    title: CANT_PICK,
    text: `Quell adds a microphone to your Mac for that. It takes one click and your password, once. ${PAUSE}`,
    actions: [install("Add the Quell microphone", true)],
  }),
  cable: ({ microphone }) => (microphone.included ? INCLUDED : BY_HAND)(),
  builtin: () => ({
    title: "The Quell microphone is not there",
    text: "Quell makes it whenever it starts. Try again, or quit Quell and start it once more.",
    actions: [install("Try again", true)],
  }),
};
const VB_AUDIO = "VB-CABLE by VB-Audio (www.vb-cable.com) is donationware: if you find it useful, please support it.";

/** The setup of the cable has come along with Quell. */
function INCLUDED() {
  return {
    title: CANT_PICK,
    text: "Quell adds a microphone to Windows for that. It takes one click, once. Windows asks whether VB-Audio may do it: their VB-CABLE is what carries the sound.",
    notes: [VB_AUDIO],
    actions: [install("Add the microphone", true), link("cable", "About VB-CABLE")],
  };
}

function BY_HAND() {
  return {
    title: CANT_PICK,
    text: "It takes a free cable driver by VB-Audio, and about two minutes, once.",
    steps: [
      "Get VB-CABLE from VB-Audio’s page, and unpack it.",
      "Right-click VBCABLE_Setup_x64.exe and run it as administrator.",
      "Restart the computer.",
    ],
    notes: [
      VB_AUDIO,
      ...(sentForCable ? ["It is not there yet. If you have just installed it, restart the computer."] : []),
    ],
    actions: [
      { text: "Open VB-Audio’s page", main: true, run: () => ask("open_link", { what: "cable" }).then(() => (sentForCable = true)) },
    ],
  };
}
const UNFINISHED = {
  installing: ({ platform }) => ({
    title: "Adding the Quell microphone",
    text: `This takes a few seconds.${platform === "macos" ? " Your Mac asks for your password." : platform === "windows" ? " Say yes when Windows asks." : ""}`,
    busy: true,
  }),
  needs_restart: () => ({ title: "Restart the computer once", text: "After that, your apps can use the Quell microphone." }),
  refused: () => ({
    title: "macOS does not load the Quell microphone",
    text: "A free cable driver such as BlackHole can take its place: choose it under “Clean sound goes to”, and as the microphone in your call app.",
    actions: [install("Try once more", true), REMOVE],
  }),
};

/** An app waits for sound from the Quell microphone, but the clean sound is played somewhere else. */
export function strayOf(state) {
  if (!state.microphone.in_use || state.live.output === null) return null;
  return {
    title: "Your call hears nothing",
    text: `The clean sound goes to ${outputOf(state)}, not to your call app.`,
    actions: [{ text: "Send it to your call app", main: true, run: () => ask("choose_output", { id: null }) }],
    wall: true,
  };
}

/** The computer plays what it should play to the person into the microphone of the call. */
export function leakOf({ microphone }) {
  if (!microphone.plays_system) return null;
  return {
    title: "Your call hears what this computer plays",
    text: "Windows sends its sound into the cable, so everybody in the call hears it, and you don’t. Choose your own loudspeakers in the sound settings.",
    actions: [link("sound_settings", "Open the sound settings", true)],
  };
}

/** The microphone for other apps when all is well with it, and what can be changed about it. */
export function readyOf({ microphone }) {
  const { name, method, outdated, in_use } = microphone;
  const text = {
    builtin: "It is there whenever Quell runs. Nothing had to be installed.",
    driver: `It is on your Mac, for every app to pick.${outdated ? " A newer one has come with this version of Quell." : ""}`,
    cable: "A virtual cable carries the sound to your apps.",
  }[method];
  if (method === "cable" && name.includes("VB-Audio Virtual Cable")) return cableOf(microphone);
  if (method !== "driver") return { title: name, text };
  // Both would cut off whoever is talking.
  if (in_use) return { title: name, text, notes: [`You can ${outdated ? "renew or remove" : "remove"} it after your call.`] };
  return {
    title: name,
    text,
    notes: [`${outdated ? "Renewing or removing" : "Removing"} it stops the sound of your Mac for a moment.`],
    actions: [outdated && install("Renew it"), REMOVE].filter(Boolean),
  };
}

function cableOf({ name, included, in_use }) {
  const text = "VB-CABLE by VB-Audio (www.vb-cable.com) carries the sound. It is donationware: if you find it useful, please support it.";
  const about = link("cable", "About VB-CABLE");
  if (!included) return { title: name, text, notes: ["To remove it, run its setup once more."], actions: [about] };
  if (in_use) return { title: name, text, notes: ["You can remove it after your call."], actions: [about] };
  return { title: name, text, notes: ["To remove it, press Remove Driver in the window of its setup."], actions: [REMOVE, about] };
}

/** What is wrong, in one sentence, or null. */
export function troubleOf(state) {
  if (isUnderWay(state)) return null;
  const setup = state.live.error && setupOf(state);
  return (errorOf(state.live.error, state) ?? setup ?? strayOf(state) ?? leakOf(state))?.title ?? null;
}
