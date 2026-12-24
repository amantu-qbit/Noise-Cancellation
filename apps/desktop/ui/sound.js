// What has been heard in the last seconds, point after point of the picture: how
// loud the voice and the noise were in every band. The meter tells it about 30
// times a second; smooth curves lead from one time to the next.

import { POINTS } from "./engraving.js";

const BANDS = 48;
const LENGTH = 1024; // points that are remembered; more than ever fit in the window
const SWELLING = 0.38; // the part of a change in the voice that is taken up at once
const SPEAKING = 0.9; // probability of speech from which on it can be told how much louder a voice was made
const FAINTEST = 0.01; // loudness that would not bend a line by a pixel

const indexOf = (point) => (((point % LENGTH) + LENGTH) % LENGTH) * BANDS;

/** One curve for every band. */
class Curves {
  points = new Float32Array(LENGTH * BANDS);
  last = new Float32Array(BANDS);
  #before = new Float32Array(BANDS);
  #slope = new Float32Array(BANDS); // where the curve passes `before`

  clear() {
    for (const values of [this.points, this.last, this.#before, this.#slope]) values.fill(0);
  }

  /**
   * From the last loudness the curve goes on to `next`, `coming` points later. Only now is it known at
   * what slope it passes the last one, so the `count` points that lead there, behind `base`, are set.
   */
  extend(band, next, base, count, coming) {
    const [from, to] = [this.#before[band], this.last[band]];
    const start = this.#slope[band];
    const end = (next - from) / Math.max(1, count + coming);
    for (let i = 1; i <= count; i++) {
      const t = i / count;
      const curve = from + (to - from) * t * t * (3 - 2 * t) + count * t * (1 - t) * (start * (1 - t) - end * t);
      this.points[indexOf(base + i) + band] = Math.max(0, curve);
    }
    this.#before[band] = to;
    this.#slope[band] = end;
    this.last[band] = next;
  }
}

export class Sound {
  newest = 0; // the last column whose curves are drawn
  audible = 0; // the last column in which there was any sound
  #next = 0; // the column of the last meter
  #lift = 0; // by how much louder a voice comes out than it went in
  #spoken = new Float32Array(BANDS); // the voice, evened out once
  #voice = new Curves();
  #noise = new Curves();

  /** Everything before the next meter was silence. */
  clear() {
    this.#lift = 0;
    this.#spoken.fill(0);
    this.#voice.clear();
    this.#noise.clear();
    this.#next = this.newest;
    this.audible = -Infinity;
  }

  /** What was measured at `column`. */
  add({ before, after, speech }, column) {
    // Where a voice is loudest, there is hardly any noise in it. Without this, a voice that is made louder would
    // hide the noise taken out beside it, and one that is made softer would look like noise.
    if (speech > SPEAKING) {
      const top = after.indexOf(Math.max(...after));
      this.#lift += (after[top] - before[top] - this.#lift) * 0.1;
    }
    const count = (this.#next - this.newest) * POINTS;
    const coming = (column - this.#next) * POINTS;
    const base = this.newest * POINTS;
    for (let band = 0; band < BANDS; band++) {
      const kept = after[band];
      const spoken = Math.max(0, (kept - 0.08) / 0.92);
      const taken = Math.sqrt(Math.max(0, before[band] ** 2 - Math.max(0, kept - this.#lift) ** 2));
      // Noise breaks: quickly up, slowly down. A voice swells, so it is evened out twice.
      this.#spoken[band] += (spoken - this.#spoken[band]) * SWELLING;
      const voice = this.#voice.last[band];
      const noise = this.#noise.last[band];
      this.#voice.extend(band, voice + (this.#spoken[band] - voice) * SWELLING, base, count, coming);
      this.#noise.extend(band, noise + (taken - noise) * (taken > noise ? 0.8 : 0.45), base, count, coming);
    }
    this.newest = this.#next;
    this.#next = column;
    if (before.some((loudness) => loudness > FAINTEST)) this.audible = column;
  }

  /** The voice and the noise at a point, in `count` rows from high, far away, to low, near. */
  rowsAt(point, count) {
    return [this.#voice, this.#noise].map(({ points }) => {
      const at = indexOf(point);
      return Float32Array.from({ length: count }, (_, row) => {
        const from = Math.floor(((count - 1 - row) * BANDS) / count);
        const to = Math.floor(((count - row) * BANDS) / count);
        let sum = 0;
        for (let band = from; band < to; band++) sum += points[at + band];
        return sum / (to - from);
      });
    });
  }
}
