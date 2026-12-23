// Whatever the person asks the engine for is asked here. If it refuses, its
// sentence is shown in the one place there is for that.

import { call } from "./bridge.js";
import { byId, write } from "./parts.js";

let undo = () => {};
let refusal = "";
let complaint = "";

const show = () => write(byId("refusal"), refusal || complaint);

/** `handler` has every control show again what is the case. */
export const onRefusal = (handler) => (undo = handler);

/** Take back what was said about an earlier refusal. */
export function forget() {
  refusal = "";
  show();
}

/** Some things go wrong only after the engine has taken them on. `sentence` is what it says then, or empty. */
export function complain(sentence) {
  complaint = sentence;
  show();
}

/** Resolves to the answer of the engine, or to nothing if it refuses. */
export async function ask(name, args) {
  forget();
  try {
    return await call(name, args);
  } catch (sentence) {
    refusal = sentence;
    show();
    undo();
  }
}
