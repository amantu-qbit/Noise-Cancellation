// A recording as a piece of water: rough as it came in, still once it is clean.

import { Engraving, POINTS, layRows, linesFor } from "./engraving.js";
import { clamp, inksOf, reducedMotion, whenLaidOut } from "./look.js";

const PEAKS = 400; // of a whole recording
const RANGE = 50; // dB from the loudest sound there can be to one that is not shown
const TURNING = 320; // milliseconds in which the water changes between before and after
const GROWING = 9; // columns over which the newest sound of a recording rises
const FRONT = 100; // pixels over which rough water passes into still where it is being cleaned
const TO_COME = 0.2; // loudness of the noise that stands for sound which is not known yet
const STEP = 4; // columns; what is painted anew begins at a multiple of them
const NEAR = "100px"; // from the view; a list can hold many more recordings than are seen

const hill = (distance, width) => Math.exp(-((distance / width) ** 2));

// Peaks only say how loud it was. How that is spread over the lines:
const KINDS = {
  // the lake, with two crests that wander about as those of a voice do;
  lake: {
    rows: linesFor,
    column: 3.5,
    spread(loudness, { depth }, column) {
      const low = hill(depth - 0.74 - 0.08 * Math.sin(column * 0.05), 0.17);
      const high = 0.6 * hill(depth - 0.4 - 0.07 * Math.sin(column * 0.037 + 2), 0.13);
      return loudness * Math.min(1, low + high) * (0.82 + 0.18 * Math.sin(column * 0.23 + depth * 40));
    },
  },
  // a band, of whose lines more are reached the louder it is; a low one has a single line.
  band: {
    rows: (height) => (height < 40 ? 1 : Math.round(height / 8)),
    column: 2,
    level: true,
    spread: (loudness, { depth }) => loudness * clamp(1.08 - ((2 * depth - 1) / (0.3 + 0.8 * loudness)) ** 2),
  },
};

/** By how much louder the loudest part was made. Without this, a voice would hide the noise taken out beside it. */
function liftOf(before, after) {
  const top = after.indexOf(Math.max(...after));
  return Math.max(0, (20 * Math.log10(after[top] / before[top] || 1)) / RANGE);
}

/** How many peaks at the beginning are still the same. */
function unchanged(before, now) {
  let count = 0;
  while (count < before.length && before[count] === now[count]) count++;
  return count;
}

/** How loud it is around one place among the peaks. Like the meter this follows the ear, or most recordings would look empty. */
function loudnessAt(peaks, at) {
  const first = Math.floor(at);
  if (first >= peaks.length) return 0;
  const share = at - first;
  const [a, b, c, d] = [first - 1, first, first + 1, first + 2].map((index) => peaks[Math.min(peaks.length - 1, Math.max(0, index))]);
  const peak = (a * (1 - share) + b * 2 + c * (1 + share) + d * share) / (4 + share);
  return peak > 0 ? Math.max(0, 1 + (20 * Math.log10(peak)) / RANGE) : 0;
}

export class Recording {
  #kind;
  #inks;
  #canvas = document.createElement("canvas");
  #context = this.#canvas.getContext("2d", { alpha: false });
  #size = null; // in pixels of the canvas; null while its page is hidden
  #near = false; // whether it is in view, or nearly
  #request = 0;
  #end;

  // Until there is something to show, the water is still.
  #before = [];
  #after = [];
  #cleaned = 1; // share of the recording that has been cleaned
  #side;
  #calm = 1; // 1 where the clean side is shown, 0 for the other, and on the way in between
  #turning = { from: 1, to: 1, start: -Infinity };

  // What is on the canvas already.
  #cut; // what the lines have been cut from: { before, after, toCome, lift }
  #rough = []; // and how rough every column is

  constructor(host, kind) {
    this.host = host;
    this.engraving = null; // how it is cut, once it has been laid out
    this.#kind = KINDS[kind];
    this.#inks = inksOf(host);
    host.append(this.#canvas);
    const leave = whenLaidOut(host, () => this.#lay());
    const view = new IntersectionObserver((news) => {
      this.#near = news.at(-1).isIntersecting;
      this.#paintAll();
    }, { root: host.closest(".scroll"), rootMargin: NEAR });
    view.observe(host);
    this.#end = () => (leave(), view.disconnect());
  }

  /** `before` and `after`: peaks, which grow while it is recorded and cleaned; `cleaned`: how far that has come. */
  show({ before, after, cleaned, side }) {
    if (before === this.#before && after === this.#after && cleaned === this.#cleaned && side === this.#side) return;
    [this.#before, this.#after, this.#cleaned] = [before, after, cleaned];
    if (side !== this.#side) {
      const atOnce = this.#side === undefined || reducedMotion.matches;
      this.#side = side;
      this.#turning = { from: this.#calm, to: side === "after" ? 1 : 0, start: atOnce ? -Infinity : performance.now() };
    }
    this.#ask();
  }

  recolour() {
    this.#inks = inksOf(this.host);
    this.#paintAll();
  }

  /** It is not needed any more. */
  end() {
    this.#end();
    cancelAnimationFrame(this.#request);
  }

  /** However often there is news, one picture is painted for one of the screen, and none that nobody sees. */
  #ask() {
    if (this.#size && this.#near) this.#request ||= requestAnimationFrame((now) => this.#paint(now));
  }

  #paintAll() {
    if (!this.#size || !this.#near) return;
    this.#rough = [];
    this.#paint(performance.now());
  }

  /** Begin anew, even at the same size: some web views forget what is on a canvas while its page is hidden. */
  #lay() {
    const { clientWidth, clientHeight } = this.host;
    this.#size = null;
    if (!clientWidth || !clientHeight) return;
    const scale = devicePixelRatio;
    const [width, height] = [clientWidth, clientHeight].map((length) => Math.round(length * scale));
    Object.assign(this.#canvas, { width, height });
    Object.assign(this.#canvas.style, { width: `${width / scale}px`, height: `${height / scale}px` });
    const slice = Math.max(2, Math.round(this.#kind.column * scale));
    const columns = Math.ceil(width / slice);
    this.#size = { height, slice, columns, front: (FRONT * scale) / slice };
    const rows = layRows({ count: this.#kind.rows(clientHeight), height, scale, level: this.#kind.level });
    this.engraving = new Engraving(rows, columns * POINTS + 1, scale);
    this.#cut = null;
    this.#paintAll();
  }

  /** From peaks to lines. Returns the first and the last column that look different now. */
  #cutAnew() {
    const { rows, length } = this.engraving;
    const [before, after, toCome] = [this.#before, this.#after, this.#cleaned < 1 ? TO_COME : 0];
    const lift = liftOf(before, after);
    const known = this.#cut?.toCome === toCome && this.#cut.lift === lift ? this.#cut : null;
    this.#cut = { before, after, toCome, lift };
    const same = known ? Math.min(unchanged(known.before, before), unchanged(known.after, after)) : 0;
    const most = known ? Math.max(known.before.length, known.after.length, before.length, after.length) : PEAKS;
    if (same === most) return [Infinity, -1];

    const pointOf = (peak) => (peak / (PEAKS - 1)) * (length - 1);
    const from = Math.max(0, Math.floor(pointOf(same - 2))); // each peak has a say in the loudness around it
    const to = Math.min(length - 1, Math.ceil(pointOf(most)));
    let first = from;
    for (let point = from; point <= to; point++) {
      const column = point / POINTS;
      const at = (point / (length - 1)) * (PEAKS - 1);
      const raw = at < before.length ? loudnessAt(before, at) : toCome;
      const kept = Math.min(raw, Math.max(0, loudnessAt(after, at) - lift));
      const taken = Math.sqrt(raw ** 2 - kept ** 2);
      const changed = this.engraving.cut(
        point,
        rows.map((row) => this.#kind.spread(clamp(kept * 1.3 - 0.16), row, column)),
        rows.map(({ depth }) => taken * (0.8 + 0.2 * Math.sin(column * 0.13 + depth * 23))),
      );
      first = Math.min(first, changed);
    }
    return [first / POINTS, to / POINTS];
  }

  /** How rough the water is at a column: still where nothing has been recorded yet, and where it is clean. */
  #roughness(column) {
    const { columns, front } = this.#size;
    const passed = (share, width) => clamp((share * (columns + width) - column) / width);
    const there = this.#cleaned < 1 ? 1 : passed(this.#before.length / PEAKS, GROWING);
    return there * (1 - passed(this.#cleaned, front) * this.#calm);
  }

  /** Paint what has changed. */
  #paint(now) {
    this.#request = 0;
    if (!this.#size) return; // its page has been hidden since then
    const { from, to, start } = this.#turning;
    const passed = clamp((now - start) / TURNING);
    this.#calm = from + (to - from) * (1 - (1 - passed) ** 3);
    if (passed < 1) this.#ask();

    const { height, slice, columns } = this.#size;
    let [first, last] = this.#cutAnew();
    for (let column = 0; column <= columns; column++) {
      const rough = this.#roughness(column);
      if (rough === this.#rough[column]) continue;
      this.#rough[column] = rough;
      first = Math.min(first, column);
      last = Math.max(last, column);
    }
    if (first > last) return;
    first = Math.max(0, Math.floor((first - 1) / STEP) * STEP);
    last = Math.min(columns, Math.ceil((last + 1) / STEP) * STEP);
    this.#context.fillStyle = this.#inks.paper;
    this.#context.fillRect(first * slice, 0, (last - first) * slice, height);
    this.engraving.draw(this.#context, {
      from: first * POINTS,
      to: last * POINTS,
      place: (point) => (point / POINTS) * slice,
      roughness: (x) => this.#roughness(x / slice),
      inks: this.#inks,
    });
  }
}
