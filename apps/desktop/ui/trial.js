// Hear the difference: record six seconds, then switch between before and after
// while they play. The recording lies in the lake from edge to edge.

import { ask } from "./ask.js";
import { onChoice, onSeek } from "./controls.js";
import { isHearing } from "./facts.js";
import { showNotice } from "./notice.js";
import { byId, caption, mark, say, write } from "./parts.js";
import { Recording } from "./recording.js";
import { keepRoom } from "./room.js";
import { errorOf } from "./trouble.js";
import { count } from "./words.js";

const SILENT = 0.0005; // the loudest peak of a recording in which there is nothing

const page = byId("trial");
const playhead = page.querySelector(".playhead");
const scale = byId("trial-scale");
const lever = byId("trial-side");
const playButton = byId("trial-play");
const againButton = byId("trial-again");
const picture = new Recording(byId("trial-water"), "lake");

const RECORD = {
  title: "Say a sentence, and type while you speak",
  text: "Quell records six seconds. They stay on this computer.",
  actions: [{ text: "Start recording", main: true, run: record }],
};
const HEARD_NOTHING = {
  title: "Your microphone heard nothing",
  text: "Is it muted? Some have a switch for that, on the microphone itself or on the cable.",
  actions: [{ text: "Record again", main: true, run: record }],
};

let state;
let trial;
let side = "before";
let round = false; // play from the beginning again when the end is reached

function record() {
  side = "before";
  ask("trial_record");
}
function play(position) {
  round = true;
  ask("trial_play", { side, position });
}
function stop() {
  round = false;
  ask("trial_stop");
}
function turn(to) {
  side = to;
  if (trial.state === "playing") ask("trial_side", { side });
  else show();
}

againButton.addEventListener("click", record);
playButton.addEventListener("click", () => (trial.state === "ready" ? play(trial.position) : stop()));
onChoice(lever, (on) => turn(on ? "after" : "before"));
// The picture is a switch as well, too large to miss with the eyes on something else.
byId("trial-water").addEventListener("click", () => isRecorded() && turn(side === "after" ? "before" : "after"));
onSeek(scale, play);
keepRoom(byId("trial-notice"), picture);

const heardNothing = () => trial.state === "ready" && Math.max(0, ...trial.before) < SILENT;
const isRecorded = () => trial.state === "playing" || (trial.state === "ready" && !heardNothing());

export const recolour = () => picture.recolour();

/** Leaving the page ends what is going on there, also what has only just been asked for. */
export const leave = stop;

export function render(next) {
  const was = trial?.state;
  const atEnd = trial?.position > 0.9; // or else it has stopped for another reason
  const isHere = page.contains(document.activeElement); // or else somebody has gone on to something else
  state = next;
  trial = state.trial;
  if (trial.state === "playing") side = trial.side;
  else if (was === "playing" && round && atEnd) play(0);
  show();
  if (!was || was === trial.state) return;
  if (trial.state === "recording") say("Recording. Speak now.");
  else if (was === "recording" && isRecorded()) say("Recorded. Play it, and switch between before and after.");
  if (isHere && trial.state === "recording") playButton.focus();
  else if (isHere && !isRecorded()) byId("trial-notice").querySelector("button")?.focus();
}

function show() {
  const { state: is, seconds, position, before, after } = trial;
  const recording = is === "recording";
  const recorded = isRecorded();
  const playing = is === "playing";
  mark(page, "data-state", is);
  write(byId("trial-title"), recording ? "Speak now" : "Hear the difference");
  mark(lever, "aria-checked", side === "after");
  mark(lever, "data-filled", playing);
  lever.disabled = !recorded;
  caption(byId("trial-caption"), captionOf());
  showNotice(byId("trial-notice"), noticeOf());
  picture.show({ before, after, cleaned: 1, side });

  // One button for one place: whoever presses it a moment too late does no harm.
  playButton.hidden = !recorded && !recording;
  playButton.classList.toggle("main", !recording);
  write(playButton.querySelector("span"), playing || recording ? "Stop" : "Play");
  mark(playButton.querySelector("use"), "href", playing || recording ? "#stop" : "#play");
  againButton.hidden = byId("trial-hint").hidden = !recorded;

  playhead.hidden = !recorded && !recording;
  playhead.style.setProperty("--position", position);
  scale.style.setProperty("--position", position);
  scale.style.setProperty("--seconds", seconds);
  scale.tabIndex = recorded ? 0 : -1;
  mark(scale, "aria-disabled", !recorded);
  mark(scale, "aria-valuemax", seconds);
  mark(scale, "aria-valuenow", (position * seconds).toFixed(1));
  mark(scale, "aria-valuetext", `${Math.round(position * seconds)} of ${count(seconds, "second")}`);
}

/** A trial needs nothing but a microphone: as long as that is heard, no trouble of the call matters here. */
function noticeOf() {
  if (heardNothing()) return HEARD_NOTHING;
  if (trial.state !== "idle") return null;
  const error = state.complaint ?? (isHearing(state) ? null : state.live.error);
  return errorOf(error, state, record) ?? RECORD;
}

function captionOf() {
  const { state: is, seconds, position } = trial;
  if (is === "recording") return ["Recording", `${count(Math.ceil(seconds * (1 - position)), "second")} to go`];
  if (!isRecorded()) return null;
  const others = state.live.on ? "What others hear" : "What others hear when Quell is on";
  return [
    side === "before" ? "What your microphone heard" : others,
    is === "ready" ? "press Play to hear it" : `press ${side === "before" ? "After" : "Before"} to compare`,
  ];
}
