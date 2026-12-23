// Words stand in a picture as lettering does on a chart: the lines that would run
// through them leave room, whole lines and not pieces of them.

import { whenLaidOut } from "./look.js";

/**
 * Tell the style of `words` how far above and below them the room for them
 * reaches in `picture`, which fills the box they stand in. Lines may come as near as
 * `spare`, a share of the size of the letters, to their edges. Returns what does it
 * again, for words that move.
 */
export function keepRoom(words, picture, spare = 0) {
  const keep = () => {
    if (!picture.engraving) return;
    const { top, bottom } = words.getBoundingClientRect();
    const { top: edge } = picture.host.getBoundingClientRect();
    const into = spare * parseFloat(getComputedStyle(words).fontSize);
    const [from, to] = picture.engraving.through(top - edge + into, bottom - edge - into);
    words.style.setProperty("--above", `${top - edge - from}px`);
    words.style.setProperty("--below", `${to - bottom + edge}px`);
  };
  for (const box of [words, words.parentElement]) whenLaidOut(box, keep);
  return keep;
}
