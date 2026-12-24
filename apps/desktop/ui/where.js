// Where call apps have their choice of microphone. The same table stands in the
// guide and on a sheet that can be opened at any time.

import { byId, write } from "./parts.js";
import { unbroken } from "./words.js";

const sheet = byId("where");
let opener;

for (const place of document.querySelectorAll(".apps")) place.append(byId("call-apps").content.cloneNode(true));

/** `isEverywhere`: most apps need nothing. `button` gets the focus back when the sheet is closed. */
export function showWhere(name, isEverywhere, button) {
  opener = button;
  byId("where-every").hidden = !isEverywhere;
  write(byId("where-title"), `In your call app, pick ${unbroken(name)}`);
  sheet.showModal();
  byId("where-title").focus(); // or a low window would begin at its button, at the end
}

sheet.addEventListener("close", () => opener.focus());
sheet.addEventListener("click", ({ clientY }) => {
  if (clientY && clientY < sheet.getBoundingClientRect().top) sheet.close();
});
