// The first run: short stations along the way of the sound, from the microphone
// past the threshold to the call app.

import { ask, forget } from "./ask.js";
import { copy } from "./controls.js";
import { EXAMPLE } from "./example.js";
import { isCalled, isEverywhere, isHearing, isLooking, microphoneOf } from "./facts.js";
import { Hearing } from "./hearing.js";
import { LiveWater } from "./live-water.js";
import { axisOf, whenLaidOut } from "./look.js";
import { showNotice } from "./notice.js";
import { byId, mark, write } from "./parts.js";
import { Recording } from "./recording.js";
import { keepRoom } from "./room.js";
import { LOOKING, errorOf, setupOf } from "./trouble.js";
import { IS_MUTED, listens, whenClosed } from "./words.js";

const READY = {
  driver: "It is on your Mac now. You won’t have to do this again.",
  cable: "That is what VB-Audio calls the microphone that Quell speaks into. It is there, and you have nothing to do.",
};

const page = byId("first");
const title = byId("first-title");
const note = byId("first-note");
const allow = byId("first-allow");
const next = byId("first-next");
const microphones = byId("first-microphones");
const water = new LiveWater(byId("first-water"));
const example = new Recording(byId("first-example"), "lake");
const hearing = new Hearing();
keepRoom(byId("first-notice"), water);
whenLaidOut(example.host, () => example.show({ ...EXAMPLE, cleaned: 1 - axisOf(page) }));

let state;
let at = 0;
let isPutOff = false; // until the next start
let putOff = () => {};

byId("first-skip").addEventListener("click", finish);
byId("first-back").addEventListener("click", () => go(at - 1));
next.addEventListener("click", () => (stationsOf(state).length === at + 1 ? finish() : go(at + 1)));
allow.addEventListener("click", listen);
microphones.addEventListener("change", ({ target }) => ask("choose_input", { id: target.value }));

/** On Linux the Quell microphone is always there. */
const stationsOf = ({ microphone }) => (microphone.method === "builtin" ? ["microphone", "app"] : ["microphone", "quell", "app"]);

/** Whether the guide is still to be read. */
export const isDue = ({ settings }) => !settings.first_run_done && !isPutOff;

/** `handler` is called when somebody has put it off. */
export const onPutOff = (handler) => (putOff = handler);

function listen() {
  ask("set_live", { on: true });
}

function remember() {
  ask("set_setting", { name: "first_run_done", value: true });
}

/** Whoever has not let Quell listen is asked again another time. Once the guide is done, Quell goes on by itself at the start. */
function finish() {
  if (state.live.on) return remember();
  isPutOff = true;
  putOff();
}

function go(to) {
  forget();
  at = to;
  render(state);
  title.focus();
}

export function recolour() {
  water.recolour();
  example.recolour();
}

export function hear(meter) {
  water.add(meter);
  if (hearing.add(meter)) show();
}

export function render(now) {
  const wasOn = state?.live.on;
  state = now;
  hearing.follow(state);
  water.flowing = isHearing(state);
  show();
  // Whoever has put the guide off and lets Quell listen after all has no need of it any more.
  if (isPutOff && !wasOn && state.live.on) remember();
}

function show() {
  const stations = stationsOf(state);
  const station = stations[at];
  const { heading, words, notice, isDone, isReady = isDone } = STATIONS[station]();
  mark(page, "data-station", station);
  mark(page, "data-done", isDone);
  for (const item of page.querySelectorAll("li[data-station]")) {
    const { station: name } = item.dataset;
    item.hidden = !stations.includes(name);
    mark(item, "aria-current", name === station ? "step" : "false");
  }
  write(title, heading);
  write(note, words ?? "");
  note.classList.toggle("sign", isDone && Boolean(words));
  showNotice(byId("first-notice"), notice ?? null);
  // It makes room for the first sound of one's own.
  example.host.classList.toggle("gone", isHearing(state) || Boolean(notice?.wall));

  const asks = station === "microphone" && !state.live.on;
  if (!asks && document.activeElement === allow) title.focus();
  allow.hidden = byId("first-promise").hidden = !asks;
  write(byId("first-promise").firstElementChild, listens(state));
  microphones.hidden = station !== "microphone" || asks;
  showMicrophones();
  byId("first-apps").hidden = station !== "app";
  byId("first-back").hidden = at === 0;
  write(next, station === "app" ? "Done" : isReady ? "Next" : "Later");
  next.classList.toggle("main", isDone || station === "app");
}

// What each station says. `isDone`: there is nothing left to do there. `isReady`: one can go on all the same.
const STATIONS = {
  microphone() {
    const { live } = state;
    if (!live.on) {
      return {
        heading: "May Quell listen?",
        words: "Quell takes the noise out of your microphone, so that others hear you, and not the noise around you. And it adapts to your voice and your microphone, to make you sound better.",
        isDone: false,
      };
    }
    const heading = "Which microphone do you use?";
    if (!isHearing(state)) return { heading, notice: errorOf(live.error, state, listen), isDone: false };
    if (hearing.isMuted) return { heading, words: IS_MUTED, isDone: false, isReady: true };
    return { heading, words: hearing.hasSpoken ? "Quell hears you" : "Say something", isDone: hearing.hasSpoken, isReady: true };
  },

  quell() {
    const { microphone } = state;
    const heading = "A microphone for your call app";
    if (isLooking(state)) return { heading, notice: LOOKING, isDone: false };
    const setup = setupOf(state);
    return { heading, notice: setup ?? { title: microphone.name, text: READY[microphone.method] }, isDone: !setup };
  },

  app() {
    const { microphone, live, settings } = state;
    const setup = setupOf(state);
    if (isCalled(state) && !live.error && !setup) {
      if (!live.on) {
        return {
          heading: "Your call hears you",
          words: "But it hears the noise, too, as long as Quell is off.",
          notice: { title: "Let Quell take the noise out", text: listens(state), actions: [{ text: "Switch Quell on", main: true, run: listen }] },
          isDone: false,
        };
      }
      const closing = settings.keep_in_tray ? ` You can close this window now. ${whenClosed(state)}.` : "";
      return { heading: "It works", words: `Your call hears you, without the noise.${closing}`, isDone: true };
    }
    if (isEverywhere(state) && !setup) {
      return {
        heading: "Every app uses Quell now",
        words: "Your call app, your browser and your games hear your clean voice as long as Quell runs.",
        notice: {
          title: "Only where you have picked a microphone yourself",
          text: `Go to the settings of that app once, and pick Default or ${microphone.name}.`,
          actions: [{ text: "Copy the name", run: (button) => copy(microphone.name, button) }],
          wall: true,
        },
        isDone: true,
      };
    }
    const heading = "Pick it in your call app";
    if (isLooking(state)) return { heading, notice: LOOKING, isDone: false };
    if (setup) {
      const then = live.every_app ? "every app uses Quell by itself" : "choose the new microphone in the settings of your call app";
      const text = `The next page shows what to do. After that, ${then}.`;
      return { heading, notice: { title: setup.title, text, wall: true }, isDone: false };
    }
    return {
      heading,
      notice: {
        title: microphone.name,
        text: "Choose this microphone in the settings of your call app. As soon as a call uses it, you will see it here.",
        actions: [{ text: "Copy the name", run: (button) => copy(microphone.name, button) }],
        wall: true,
      },
      isDone: false,
    };
  },
};

function showMicrophones() {
  const { inputs } = state.devices;
  const chosen = microphoneOf(state);
  const choices = () => [...microphones.querySelectorAll("input")];
  const known = JSON.stringify(inputs.map(({ id, name }) => [id, name]));
  if (microphones.dataset.known !== known) {
    microphones.dataset.known = known;
    const focused = microphones.contains(document.activeElement) && document.activeElement.value;
    microphones.replaceChildren(
      ...inputs.map(({ id, name }) => {
        const choice = byId("microphone-choice").content.firstElementChild.cloneNode(true);
        choice.querySelector("input").value = id;
        write(choice.querySelector("span"), name);
        return choice;
      }),
    );
    if (focused) [focused, chosen].reduce((found, id) => found ?? choices().find(({ value }) => value === id), undefined)?.focus();
  }
  for (const input of choices()) input.checked = input.value === chosen;
}
