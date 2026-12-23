// Hear the difference: record six seconds, then switch between before and after
// while they play. The recording lies in the lake from edge to edge.

import { call } from "./bridge.js";
import { byId, mark, onFlip, onSeek, say, write } from "./parts.js";
import { Recording } from "./recording.js";

const page = byId("trial");
const playhead = page.querySelector(".playhead");
const scale = byId("trial-scale");
const playButton = byId("trial-play");
const againButton = byId("trial-again");
const picture = new Recording(byId("trial-water"), "lake");

let trial;
let side = "after";
let round = false; // play from the beginning again when the end is reached

function play(position) {
  round = true;
  call("trial_play", { side, position });
}
function stop() {
  round = false;
  call("trial_stop");
}
function turn(to) {
  side = to;
  if (trial.state === "playing") call("trial_side", { side });
  else show();
}

byId("trial-record").addEventListener("click", () => call("trial_record"));
againButton.addEventListener("click", () => (trial.state === "recording" ? stop() : call("trial_record")));
playButton.addEventListener("click", () => (trial.state === "playing" ? stop() : play(trial.position)));
onFlip(byId("trial-side"), (on) => turn(on ? "after" : "before"));
// The water is a switch as well, too large to miss with the eyes on something else.
byId("trial-water").addEventListener("click", () => isRecorded() && turn(side === "after" ? "before" : "after"));
onSeek(scale, play);

const isRecorded = () => trial.state === "ready" || trial.state === "playing";

export const recolour = () => picture.recolour();

/** Leaving the page ends what is going on there. */
export function leave() {
  if (trial.state === "playing" || trial.state === "recording") stop();
}

export function render(state) {
  const was = trial?.state;
  const atEnd = trial?.position > 0.9; // or else it has stopped for another reason
  trial = state.trial;
  if (trial.state === "playing") side = trial.side;
  else if (was === "playing" && round && atEnd) play(0);
  show();
  if (!was || was === trial.state) return;
  if (trial.state === "recording") {
    say("Recording");
    againButton.focus();
  } else if (was === "recording" && isRecorded()) {
    turn("after");
    say("Recorded. Play it, and switch between before and after.");
    playButton.focus();
  } else if (was === "recording") byId("trial-record").focus();
}

function show() {
  const { state: is, seconds, position, before, after } = trial;
  const recording = is === "recording";
  const recorded = isRecorded();
  mark(page, "data-state", is);
  mark(byId("trial-side"), "aria-checked", side === "after");
  byId("trial-side").hidden = !recorded;
  byId("trial-notice").hidden = recorded || recording;
  playButton.hidden = !recorded;
  write(playButton.querySelector("span"), is === "playing" ? "Stop" : "Play");
  mark(playButton.querySelector("use"), "href", is === "playing" ? "#stop" : "#play");
  againButton.hidden = !recorded && !recording;
  byId("trial-hint").hidden = !recorded;
  write(againButton, recording ? "Stop" : "Record again");
  write(byId("trial-note"), noteOf(recording, recorded));
  picture.show({ before, after, cleaned: 1, side: recording ? "before" : side });

  playhead.hidden = !recorded && !recording;
  playhead.style.setProperty("--position", position);
  scale.style.setProperty("--position", position);
  scale.style.setProperty("--seconds", seconds);
  scale.tabIndex = recorded ? 0 : -1;
  mark(scale, "aria-disabled", !recorded);
  mark(scale, "aria-valuemax", seconds);
  mark(scale, "aria-valuenow", (position * seconds).toFixed(1));
  mark(scale, "aria-valuetext", `${(position * seconds).toFixed(1)} seconds`);
}

function noteOf(recording, recorded) {
  if (recording) return `Speak now, ${Math.ceil(trial.seconds * (1 - trial.position))} seconds left`;
  if (recorded) return side === "after" ? "What others hear" : "What your microphone heard";
  return "How you sound, before and after";
}
