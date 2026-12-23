// Figures and facts in words that people can picture.

const NUMBERS = ["no", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten"];

const AMOUNTS = [
  { from: 60, does: "Take out all noise", leaves: "Only voices are left." },
  { from: 42, does: "Take out nearly all noise", leaves: "Only a trace of the room is left." },
  { from: 26, does: "Take out most noise", leaves: "The room is there if you listen for it." },
  { from: 14, does: "Leave some of the room", leaves: "The room stays, and steps back." },
  { from: 0, does: "Leave most of the room", leaves: "The room stays, a touch quieter." },
];

/** What it means to lower noise by at most `db`: `{ does, leaves }`. */
export function amount(db, model) {
  const { does, leaves } = AMOUNTS.find(({ from }) => db >= from);
  if (model === "neural") return { does, leaves };
  return { does: does.replace("noise", "steady noise"), leaves: "Sudden noise stays, such as typing." };
}

/** From the decibels by which noise was lowered to what an ear makes of them. */
export function timesQuieter(db) {
  const times = Math.round(2 ** (db / 10));
  if (times < 2) return "there was hardly any noise";
  if (times === 2) return "noise about half as loud";
  return `noise ${times > 10 ? "more than ten" : `about ${NUMBERS[times]}`} times quieter`;
}

/** Such as "three seconds". */
export const count = (number, one, more = `${one}s`) => `${NUMBERS[number] ?? number} ${number === 1 ? one : more}`;

export const capital = (text) => text.replace(/^./, (letter) => letter.toUpperCase());

export function duration(seconds) {
  const [hours, minutes, rest] = [seconds / 3600, (seconds / 60) % 60, seconds % 60].map(Math.floor);
  const two = (number) => String(number).padStart(2, "0");
  return hours ? `${hours}:${two(minutes)}:${two(rest)}` : `${minutes}:${two(rest)}`;
}

/** Text in which no line ends inside of a short name: at a hyphen, or between quotes or brackets. */
export const unbroken = (text) =>
  text.replaceAll("-", "-\u2060").replace(/“[^”]{1,24}”|\([^)]{1,24}\)/g, (name) => name.replaceAll(" ", "\u00a0"));

export const IS_MUTED = "Nothing comes in. Is the microphone muted?";

/** The device that gets the clean sound instead of the call app. It may not be connected. */
export const outputOf = ({ live, devices, names }) =>
  unbroken(devices.outputs.find(({ id }) => id === live.output)?.name ?? names.output ?? "another device");

/** When the microphone is open. People want to know it before they allow it, so it has to be true to the word. */
export const listens = (state) =>
  state.live.output === null
    ? "Quell listens only while an app uses its microphone or while this window is open."
    : `Quell listens as long as it is on, because the clean sound goes to ${outputOf(state)}.`;

/** What becomes of Quell when its window is closed. */
export const whenClosed = ({ platform }) =>
  ({ macos: "Quell stays in the menu bar", windows: "Quell stays next to the clock", linux: "Open Quell again to get this window back" })[platform];
