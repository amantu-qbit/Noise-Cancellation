// What follows from the state, for more than one page.

const PATIENCE = 5000; // milliseconds that the engine may take to find the devices after the start

/** Whether Quell hears the microphone, even if nobody can hear Quell yet. */
export const isHearing = ({ live }) => live.on && (live.status === "running" || live.error?.code === "no_output");

/** Whether an app gets what it hears from Quell, on or off. */
export const isCalled = ({ live, microphone }) => microphone.in_use && live.output === null;

/** Whether every app uses Quell that was not told to use a certain microphone. */
export const isEverywhere = ({ live }) => live.every_app && live.every_app_active;

/** Whether the person wants that, and only the sound itself can keep Quell from it. */
const claims = ({ live, microphone }) => live.every_app && live.output === null && microphone.state === "ready";

/** Whether Quell has given its place back to the usual microphone, because it has no sound for the apps. It goes on trying, also while it is off. */
export const hasGivenWay = (state) => claims(state) && !state.live.every_app_active && state.live.error !== null;

/** Whether there is no reason why not every app uses Quell. If that lasts, the system has refused. */
export const shouldBeEverywhere = (state) =>
  claims(state) && !state.live.every_app_active && !state.live.error && state.devices.inputs.length > 0;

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
 * people from being heard, and `complaint` that a trial or a file could not be recorded or played.
 */
export function sortOut(state) {
  const { live, microphone } = state;
  const isComplaint = live.error && (live.on ? live.status !== "error" : !microphone.in_use && !hasGivenWay(state));
  if (!isComplaint) return { ...state, complaint: null };
  return { ...state, complaint: live.error, live: { ...live, error: null, status: live.on ? live.status : "off" } };
}
