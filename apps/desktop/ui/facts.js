// What follows from the state, for more than one page.

const PATIENCE = 5000; // milliseconds that the engine may take to find the devices after the start

/** Whether Quell hears the microphone, even if nobody can hear Quell yet. */
export const isHearing = ({ live }) => live.on && (live.status === "running" || live.error?.code === "no_output");

/** Whether an app gets what it hears from Quell, on or off. */
export const isCalled = ({ live, microphone }) => microphone.in_use && live.output === null;

/** Whether something is being done that Quell only has to wait for: the system asks a question, or adds the microphone. */
export const isUnderWay = ({ live, microphone }) =>
  live.error?.code === "asking" || (live.error?.code === "no_output" && microphone.state === "installing");

/** Whether the engine does not know any device yet. Nothing can be said about them then, not even that there are none. */
export const isLooking = ({ live, devices }) =>
  !live.error && devices.inputs.length + devices.outputs.length === 0 && performance.now() < PATIENCE;

/** Calls `handler` when that may have changed without any news from the engine. */
export const onPatienceLost = (handler) => setTimeout(handler, PATIENCE - performance.now());

/** The id of the microphone in use: the chosen one, or else that of the system. */
export const microphoneOf = ({ live, devices }) => live.input ?? devices.inputs.find((device) => device.default)?.id;

/** Clean recordings that are gone when the app ends. */
export const unsavedOf = ({ files }) => files.filter((file) => file.state === "done" && !file.saved);

/**
 * The engine tells everything that goes wrong in one place. In the window `live.error` is what keeps
 * the call from being heard, and `complaint` that a trial or a file could not be recorded or played.
 */
export function sortOut(state) {
  const { live, microphone } = state;
  const isComplaint = live.error && (live.on ? live.status !== "error" : !microphone.in_use);
  if (!isComplaint) return { ...state, complaint: null };
  return { ...state, complaint: live.error, live: { ...live, error: null, status: live.on ? live.status : "off" } };
}
