// A recording as a piece of water: rough as it came in, still once it is clean.

import { Engraving, POINTS, layRows } from "./engraving.js";
import { inksOf, mix, reducedMotion, whenLaidOut } from "./look.js";

const PEAKS = 400; // of a whole recording
const TURNING = 320; // milliseconds in which the water changes between before and after
const PIECE = 4; // columns that are drawn in one ink
const FRONT = 9; // columns over which rough water passes into still

const clamp = (value) => Math.min(1, Math.max(0, value));
const hill = (distance, width) => Math.exp(-((distance / width) ** 2));

// Peaks only say how loud it was. How that is spread over the lines:
const KINDS = {
  // the lake, with two crests that wander about as those of a voice do;
  lake: {
    rows: (height) => Math.min(34, Math.max(14, Math.round(height / 12.5))),
    column: 3.5,
    spread(loudness, { depth }, column) {
      const low = hill(depth - 0.74 - 0.08 * Math.sin(column * 0.05), 0.17);
      const high = 0.6 * hill(depth - 0.4 - 0.07 * Math.sin(column * 0.037 + 2), 0.13);
      return loudness * Math.min(1, low + high) * (0.82 + 0.18 * Math.sin(column * 0.23 + depth * 40));
    },
  },
  // a band of a few lines, of which more are reached the louder it is.
  band: {
    rows: () => 7,
    column: 2,
    level: true,
    spread: (loudness, { depth }) => loudness * clamp(1.08 - ((2 * depth - 1) / (0.3 + 0.8 * loudness)) ** 2),
  },
};

export class Recording {
  #host;
  #kind;
  #inks;
  #canvas = document.createElement("canvas");
  #context = this.#canvas.getContext("2d", { alpha: false });
  #engraving;
  #size;

  // Until there is something to show, the water is still.
  #before = [];
  #after = [];
  #cleaned = 0; // share of the recording that has been cleaned
  #side;
  #calm = 1; // 1 where the clean side is shown, 0 for the other, and on the way in between
  #request = 0;

  constructor(host, kind) {
    this.#host = host;
    this.#kind = KINDS[kind];
    this.#inks = inksOf(host);
    host.append(this.#canvas);
    whenLaidOut(host, () => this.#lay());
  }

  /** `before` and `after`: peaks, which grow while it is recorded and cleaned; `cleaned`: how far that has come. */
  show({ before, after, cleaned, side }) {
    const known = [this.#before.length, this.#after.length, this.#cleaned].join();
    if (known !== [before.length, after.length, cleaned].join()) {
      this.#before = before;
      this.#after = after;
      this.#cleaned = cleaned;
      this.#cut();
      this.#paint();
    }
    if (side === this.#side) return;
    const first = this.#side === undefined;
    this.#side = side;
    this.#turn(side === "after" ? 1 : 0, first || reducedMotion.matches);
  }

  recolour() {
    this.#inks = inksOf(this.#host);
    this.#paint();
  }

  #turn(calm, atOnce) {
    cancelAnimationFrame(this.#request);
    const from = this.#calm;
    const start = performance.now();
    const step = (now) => {
      const passed = atOnce ? 1 : clamp((now - start) / TURNING);
      this.#calm = from + (calm - from) * (1 - (1 - passed) ** 3);
      this.#paint();
      if (passed < 1) this.#request = requestAnimationFrame(step);
    };
    step(start);
  }

  #lay() {
    const { clientWidth, clientHeight } = this.#host;
    if (!clientWidth || !clientHeight) return;
    const scale = devicePixelRatio;
    const [width, height] = [clientWidth, clientHeight].map((length) => Math.round(length * scale));
    if (this.#size?.width === width && this.#size.height === height) return;
    Object.assign(this.#canvas, { width, height });
    Object.assign(this.#canvas.style, { width: `${width / scale}px`, height: `${height / scale}px` });
    const slice = Math.max(2, Math.round(this.#kind.column * scale));
    const columns = Math.ceil(width / slice);
    this.#size = { width, height, slice, columns };
    const rows = layRows({ count: this.#kind.rows(clientHeight), height, scale, level: this.#kind.level });
    this.#engraving = new Engraving(rows, columns * POINTS + 1);
    this.#cut();
    this.#paint();
  }

  #cut() {
    if (!this.#engraving) return;
    const { rows, length } = this.#engraving;
    for (let point = 0; point < length; point++) {
      const column = point / POINTS;
      const at = (point / (length - 1)) * (PEAKS - 1);
      const raw = this.#loudness(this.#before, at, 0);
      const kept = Math.min(raw, this.#loudness(this.#after, at, Math.max(0, raw - 0.3)));
      const taken = Math.sqrt(raw ** 2 - kept ** 2);
      this.#engraving.cut(
        point,
        rows.map((row) => this.#kind.spread(clamp(kept * 1.3 - 0.16), row, column)),
        rows.map(({ depth }) => taken * (0.8 + 0.2 * Math.sin(column * 0.13 + depth * 23))),
      );
    }
  }

  /** Around one place among the peaks, quiet sound lifted as ears do it. */
  #loudness(peaks, at, unknown) {
    const first = Math.floor(at);
    if (first >= peaks.length) return unknown;
    const share = at - first;
    const [a, b, c, d] = [first - 1, first, first + 1, first + 2].map((index) => peaks[Math.min(peaks.length - 1, Math.max(0, index))]);
    return ((a * (1 - share) + b * 2 + c * (1 + share) + d * share) / (4 + share)) ** 0.6;
  }

  /** How rough the water is at a column: still where nothing has been recorded yet, and where it is clean. */
  #roughness(column) {
    const { columns } = this.#size;
    const passed = (share) => (share >= 1 ? 1 : clamp((share * columns - column) / FRONT));
    return passed(this.#before.length / PEAKS) * (1 - passed(this.#cleaned) * this.#calm);
  }

  #paint() {
    if (!this.#engraving) return;
    const { width, height, slice, columns } = this.#size;
    const { paper, ink, line, noise } = this.#inks;
    this.#context.fillStyle = paper;
    this.#context.fillRect(0, 0, width, height);
    for (let first = 0; first < columns; first += PIECE) {
      const last = Math.min(columns, first + PIECE);
      this.#engraving.draw(this.#context, {
        from: first * POINTS,
        to: last * POINTS,
        place: (point) => (point / POINTS) * slice,
        roughness: (x) => this.#roughness(x / slice),
        lines: mix(line, noise, this.#roughness((first + last) / 2)),
        reflections: ink,
      });
    }
  }
}
