// Sound cut the way engravers cut water: level lines that noise breaks into
// chop and that a voice thickens, like something reflected in them. The live
// picture, the recording and the files are all drawn with this one hand.

/** How many points of a line are worked out for every column of sound. */
export const POINTS = 2;

// What is kept for every point of every row.
const LIFT = 0; // how far chop raises the line
const WEIGHT = 1; // how much heavier or lighter that makes the stroke
const CAP = 2; // weight of the loose stroke above the line
const CAP_LIFT = 3; // how far chop raises that one
const SWELL = 4; // half the thickness a voice gives the line
const FIELDS = 5;

function hash(a, b) {
  let h = Math.imul(a ^ 0x9e3779b9, 0x85ebca6b) ^ Math.imul(b + 0x7f4a7c15, 0xc2b2ae35);
  h = Math.imul(h ^ (h >>> 15), 0x2c1b3c6d);
  return ((h ^ (h >>> 12)) >>> 20) / 4096;
}

/**
 * Where the lines lie. `level` keeps them at equal distances; otherwise the eye
 * is low over the water and they draw together towards the horizon.
 */
export function layRows({ count, height, scale, level = false }) {
  const top = (level ? 12 : 7) * scale;
  const reach = height - top - (level ? 5 : 13) * scale;
  const [near, bend] = level ? [1, 0] : [0.36, 0.64];
  return Array.from({ length: count }, (_, row) => {
    const depth = row / (count - 1);
    const line = (level ? 0.9 : 0.55 + 0.75 * depth) * scale;
    return {
      depth,
      // On whole pixels, so that still water is sharp on any screen.
      y: Math.round(top + reach * (near * depth + bend * depth * depth)) + (line < 1.5 ? 0.5 : 0),
      gap: (reach * (near + 2 * bend * depth)) / (count - 1),
      line,
      period: level ? 3.2 : 2.6 + 4.2 * depth,
      phase: hash(row, 7) * 9,
    };
  });
}

/** The height of a small steep wave, 0 to 1: pointed crests, round troughs. */
function crest(column, row, { period, phase }, salt) {
  const at = column / period + phase * salt + 0.35 * Math.sin(column * 0.21 + row * 1.7 + salt);
  const height = 0.25 + 0.75 * hash(Math.round(at), row * 31 + salt);
  return height * (1 - Math.abs(Math.sin(Math.PI * at)) ** 0.8);
}

export class Engraving {
  /** `length`: how many points of a line are kept; older ones are overwritten. */
  constructor(rows, length) {
    this.rows = rows;
    this.length = length;
    this.cuts = new Float32Array(rows.length * length * FIELDS);
    this.xs = new Float32Array(length);
    this.rough = new Float32Array(length);
  }

  /** The lines that pass through `top` to `bottom` have this stretch of the height for themselves. */
  through(top, bottom) {
    const { y, gap } = this.rows.at(-1);
    const edges = [0, ...this.rows.slice(1).map((row, at) => (this.rows[at].y + row.y) / 2), y + gap / 2];
    return [edges.findLast((edge) => edge <= top) ?? top, edges.find((edge) => edge >= bottom) ?? bottom];
  }

  /** Work out one point of every row from the loudness (0 to 1) of voice and noise there. */
  cut(point, voice, noise) {
    const { rows, cuts } = this;
    const column = point / POINTS;
    let at = this.#index(point);
    for (let row = 0; row < rows.length; row++, at += FIELDS) {
      const { gap, line } = rows[row];
      const force = noise[row] ** 0.9;
      const wave = crest(column, row, rows[row], 1);
      const spray = crest(column + 1.3, row, rows[row], 2);
      cuts[at + LIFT] = -force * gap * 2.2 * wave;
      cuts[at + WEIGHT] = force * (2.2 * wave - 0.7);
      cuts[at + CAP] = Math.max(0, force * 1.5 - 0.12) * Math.max(0, spray - 0.28) * 3.2 * line;
      cuts[at + CAP_LIFT] = -force * gap * 1.2 * spray;
      cuts[at + SWELL] = gap * 0.46 * voice[row] ** 1.1;
    }
  }

  /**
   * Draw the points `from` to `to`. `place(point)` says where a point lies,
   * `roughness(x)` how much of the chop is left there (0 to 1); `voice` scales
   * the reflections. The last point is one behind the first on screen as well.
   */
  draw(context, { from, to, place, roughness, lines, reflections, voice = 1 }) {
    const { rows, cuts, xs, rough } = this;
    const count = to - from + 1;
    let anyChop = false;
    for (let i = 0; i < count; i++) {
      xs[i] = place(from + i);
      rough[i] = roughness(xs[i]);
      anyChop ||= rough[i] > 0;
    }

    context.fillStyle = lines;
    context.beginPath();
    for (let row = 0; row < rows.length; row++) {
      const { y, line } = rows[row];
      const start = row * FIELDS;
      for (let i = 0; i < count; i++) {
        const at = this.#index(from + i) + start;
        const middle = y + cuts[at + LIFT] * rough[i];
        const half = (line / 2) * (1 + cuts[at + WEIGHT] * rough[i]);
        if (i === 0) context.moveTo(xs[i], middle - half);
        else context.lineTo(xs[i], middle - half);
      }
      for (let i = count - 1; i >= 0; i--) {
        const at = this.#index(from + i) + start;
        const middle = y + cuts[at + LIFT] * rough[i];
        const half = (line / 2) * (1 + cuts[at + WEIGHT] * rough[i]);
        context.lineTo(xs[i], middle + half);
      }
      if (anyChop) this.#drawCaps(context, from, count, row);
    }
    context.fill();

    context.fillStyle = reflections;
    context.beginPath();
    for (let row = 0; row < rows.length; row++) this.#drawSwells(context, from, count, row, voice);
    context.fill();
  }

  /** Loose strokes between the lines, only where the water is rough. */
  #drawCaps(context, from, count, row) {
    const { cuts, xs, rough } = this;
    const { y, gap } = this.rows[row];
    const start = row * FIELDS;
    for (let i = 0; i < count - 1; i++) {
      const a = this.#index(from + i) + start;
      const b = this.#index(from + i + 1) + start;
      const left = (cuts[a + CAP] * rough[i] * rough[i]) / 2;
      const right = (cuts[b + CAP] * rough[i + 1] * rough[i + 1]) / 2;
      if (left + right < 0.1) continue;
      const leftY = y - gap * 0.52 + cuts[a + CAP_LIFT] * rough[i];
      const rightY = y - gap * 0.52 + cuts[b + CAP_LIFT] * rough[i + 1];
      context.moveTo(xs[i], leftY - left);
      context.lineTo(xs[i + 1], rightY - right);
      context.lineTo(xs[i + 1], rightY + right);
      context.lineTo(xs[i], leftY + left);
    }
  }

  /** The reflections. Chop throws their upper edge about more than the lower one. */
  #drawSwells(context, from, count, row, voice) {
    const { cuts, xs, rough } = this;
    const { y, gap, line } = this.rows[row];
    const start = row * FIELDS;
    let open = -1;
    for (let i = 0; i <= count; i++) {
      const swells = i < count && cuts[this.#index(from + i) + start + SWELL] * voice > 0.05 * line;
      if (swells && open < 0) open = i;
      if (swells || open < 0) continue;
      const first = Math.max(0, open - 1);
      const last = Math.min(count - 1, i);
      open = -1;
      for (let step = first; step <= 2 * last - first + 1; step++) {
        const under = step > last;
        const point = under ? 2 * last + 1 - step : step;
        const at = this.#index(from + point) + start;
        const swell = cuts[at + SWELL] * voice;
        const body = Math.min(1, swell / (0.1 * gap));
        const lift = cuts[at + LIFT] * rough[point];
        const edge = under
          ? y + lift * 0.35 + swell + 0.4 * line * body
          : y + lift * (0.35 + 0.45 * body) - swell - 0.4 * line * body;
        if (step === first) context.moveTo(xs[point], edge);
        else context.lineTo(xs[point], edge);
      }
    }
  }

  #index(point) {
    return (((point % this.length) + this.length) % this.length) * this.rows.length * FIELDS;
  }
}
