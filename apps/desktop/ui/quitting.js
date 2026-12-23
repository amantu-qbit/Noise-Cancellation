// Quitting. Clean recordings that nobody has saved are gone then, so it asks first.

import { ask } from "./ask.js";
import { countUnsaved, save } from "./files.js";
import { byId, write } from "./parts.js";
import { capital, count } from "./words.js";

const sheet = byId("quitting");

export function quit() {
  const unsaved = countUnsaved();
  if (unsaved === 0) return ask("quit");
  write(byId("quitting-title"), `${capital(count(unsaved, "clean recording is", "clean recordings are"))} not saved yet`);
  if (!sheet.open) sheet.showModal();
}

byId("quitting-save").addEventListener("click", async () => {
  // Whoever closes the question for the folder is back at this one.
  const saved = await save();
  if (saved === undefined) sheet.close(); // and the sentence can be read that says why
  else if (saved > 0) ask("quit");
});
byId("quitting-anyway").addEventListener("click", () => ask("quit"));
