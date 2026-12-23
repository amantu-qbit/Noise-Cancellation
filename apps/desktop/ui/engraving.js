// Sound cut the way engravers cut water: level lines that noise breaks into
// chop and that a voice thickens, like something reflected in them. The living
// picture, the recording and the files are all drawn with this one hand.

/** How many points of a line are worked out for every column of sound. */
export const POINTS = 2;

// What is kept for every point of every row.
const LIFT = 0; // how far chop raises the line
const WEIGHT = 1; // how much heavier or lighter that makes the stroke
const SWELL = 2; // half the thickness a voice gives the line; below 0 as long as it is not worth drawing
const NOISE = 3; // how loud the noise is
const FIELDS = 4;

const PIECE = 4 * POINTS; // points of a line that are drawn in one shade
const TINGED = 16; // times the loudness of noise is the share of its colour in a line

// A reflection that is thin and short would look like dirt on its line. These are shares of the line's thickness.
const FAINT = 0.45; // what one has to reach for a while, or else twice as much
const WHILE = 12; // points
const POINTED = 0.1; // where one that is drawn ends

function hash(a, b) {
  let h = Math.imul(a ^ 0x9e3779b9, 0x85ebca6b) ^ Math.imul(b + 0x7f4a7c15, 0xc2b2ae35);
  h = Math.imul(h ^ (h >>> 15), 0x2c1b3c6d);
  return ((h ^ (h >>> 12)) >>> 20) / 4096;
}

/** How many lines suit a picture of this height, in CSS pixels. */
export const linesFor = (height) => Math.min(34, Math.max(9, Math.round(height / 12.5)));

/**
 * Where the lines lie. `level` keeps them at equal distances; otherwise the eye
 * is low over the water and they draw together towards the horizon.
 */
export function layRows({ count, height, scale, level = false }) {
  const top = (level ? 12 : 7) * scale;
  const reach = height - top - (level ? 5 : 13) * scale;
  const [near, bend] = level ? [1, 0] : [0.36, 0.64];
  const between = Math.max(1, count - 1);
  return Array.from({ length: count }, (_, row) => {
    const depth = row / between;
    const line = (level ? 0.9 : 0.55 + 0.75 * depth) * scale;
    return {
      depth,
      // On whole pixels, so that still water is sharp on any screen.
      y: Math.round(top + reach * (near * depth + bend * depth * depth)) + (line < 1.5 ? 0.5 : 0),
      gap: (reach * (near + 2 * bend * depth)) / between,
      line,
      period: level ? 3.2 : 2.6 + 4.2 * depth,
      phase: hash(row, 7) * 9,
    };
  });
}

/** The height of a small steep wave, 0 to 1: pointed crests, round troughs. */
function crest(column, row, { period, phase }) {
  const wander = column * 0.21 + row * 1.7 + 1;
  const at = column / period + phase + 0.35 * Math.sin(wander);
  const nearest = Math.round(at);
  const height = 0.25 + 0.75 * hash(nearest, row * 31 + 1);
  // The point that comes nearest to a crest takes its place, or the line would cut it off.
  const step = (1 / period + 0.35 * 0.21 * Math.cos(wander)) / POINTS;
  if (Math.abs(at - nearest) < Math.abs(step) / 2) return height;
  return height * (1 - Math.abs(Math.sin(Math.PI * at)) ** 0.8);
}

export class Engraving {
  /** `length`: how many points of a line are kept; older ones are overwritten. `scale`: pixels of the picture to one of the page. */
  constructor(rows, length, scale) {
    this.rows = rows;
    this.length = length;
    this.scale = scale;
    this.cuts = new Float32Array(rows.length * length * FIELDS);
    this.xs = new Float32Array(length);
    this.rough = new Float32Array(length);
    this.shades = new Uint8Array(rows.length);
  }

  /** In pixels of the page: the lines that pass through `top` to `bottom` have this stretch of the height for themselves. Chop goes up. */
  through(top, bottom) {
    const edges = [0, ...this.rows.map(({ y, gap }) => (y + 0.3 * gap) / this.scale)];
    return [edges.findLast((edge) => edge <= top) ?? top, edges.find((edge) => edge >= bottom) ?? bottom];
  }

  /**
   * Work out one point of every row from the loudness (0 to 1) of voice and noise there; one point
   * after the other. Returns the first point that looks different now, which may be an earlier one.
   */
  cut(point, voice, noise) {
    const { rows, cuts } = this;
    let at = this.#index(point);
    let first = point;
    for (let row = 0; row < rows.length; row++, at += FIELDS) {
      const { gap } = rows[row];
      const force = noise[row] ** 0.9;
      const wave = force && crest(point / POINTS, row, rows[row]);
      cuts[at + LIFT] = -force * gap * 2.2 * wave;
      cuts[at + WEIGHT] = force * (2.2 * wave - 0.7);
      cuts[at + SWELL] = gap * 0.46 * voice[row] ** 1.1;
      cuts[at + NOISE] = noise[row];
      first = Math.min(first, this.#holdBack(point, row));
    }
    return first;
  }

  /** Keep a reflection below 0 until it has grown or lasted enough to be drawn. Returns from where on it is. */
  #holdBack(point, row) {
    const { cuts } = this;
    const { line } = this.rows[row];
    const placeOf = (back) => this.#index(point - back) + row * FIELDS + SWELL;
    const swell = cuts[placeOf(0)];
    if (swell <= POINTED * line || cuts[placeOf(1)] > POINTED * line) return point;
    cuts[placeOf(0)] = -swell;
    let length = 0;
    while (length < WHILE && cuts[placeOf(length)] < -FAINT * line) length++;
    if (swell < 2 * FAINT * line && length < WHILE) return point;
    let back = 0;
    for (; cuts[placeOf(back)] < 0; back++) cuts[placeOf(back)] *= -1;
    return point - back;
  }

  /**
   * Draw the points `from` to `to`. `place(point)` says where a point lies,
   * `roughness(x)` how much of the chop is left there (0 to 1); `voice` scales
   * the reflections. `inks`: `lines` from still to rough, and `voice`.
   */
  draw(context, { from, to, place, roughness, inks, voice = 1 }) {
    const { rows, xs, rough } = this;
    const last = to - from;
    for (let i = 0; i <= last; i++) {
      xs[i] = place(from + i);
      rough[i] = roughness(xs[i]);
    }
    for (let i = 0; i < last; i += PIECE) this.#drawLines(context, from, i, Math.min(last, i + PIECE), inks.lines);
    context.fillStyle = inks.voice;
    context.beginPath();
    for (let row = 0; row < rows.length; row++) this.#drawSwells(context, from, last, row, voice);
    context.fill();
  }

  /** A line has the colour of noise only as far as there is some in it. */
  #drawLines(context, from, first, last, inks) {
    const { rows, cuts, rough, shades } = this;
    const middle = (first + last) >> 1;
    const at = this.#index(from + middle) + NOISE;
    for (let row = 0; row < rows.length; row++) {
      const tinge = Math.min(1, TINGED * cuts[at + row * FIELDS] * rough[middle]);
      shades[row] = Math.round(tinge * (inks.length - 1));
    }
    for (let shade = 0; shade < inks.length; shade++) {
      if (!shades.includes(shade)) continue;
      context.fillStyle = inks[shade];
      context.beginPath();
      for (let row = 0; row < rows.length; row++) if (shades[row] === shade) this.#drawLine(context, from, first, last, row);
      context.fill();
    }
  }

  /** Along the upper edge of the stroke and back along the lower one. */
  #drawLine(context, from, first, last, row) {
    const { cuts, xs, rough } = this;
    const { y, line } = this.rows[row];
    for (let step = first; step <= 2 * last - first + 1; step++) {
      const under = step > last;
      const i = under ? 2 * last + 1 - step : step;
      const at = this.#index(from + i) + row * FIELDS;
      const half = (line / 2) * (1 + cuts[at + WEIGHT] * rough[i]);
      const edge = y + cuts[at + LIFT] * rough[i] + (under ? half : -half);
      if (step === first) context.moveTo(xs[i], edge);
      else context.lineTo(xs[i], edge);
    }
  }

  /** The reflections. Chop throws their upper edge about more than the lower one. */
  #drawSwells(context, from, end, row, voice) {
    const { cuts, xs, rough } = this;
    const { y, gap, line } = this.rows[row];
    let open = -1;
    for (let i = 0; i <= end + 1; i++) {
      const swells = i <= end && cuts[this.#index(from + i) + row * FIELDS + SWELL] * voice > POINTED * line;
      if (swells && open < 0) open = i;
      if (swells || open < 0) continue;
      const first = Math.max(0, open - 1);
      const last = Math.min(end, i);
      open = -1;
      for (let step = first; step <= 2 * last - first + 1; step++) {
        const under = step > last;
        const point = under ? 2 * last + 1 - step : step;
        const at = this.#index(from + point) + row * FIELDS;
        const swell = Math.max(0, cuts[at + SWELL]) * voice;
        const body = Math.min(1, swell / (0.1 * gap));
        const lift = cuts[at + LIFT] * rough[point];
        const edge = under
          ? y + lift * (1 - 0.65 * body) + swell + 0.4 * line * body
          : y + lift * (1 - 0.2 * body) - swell - 0.4 * line * body;
        if (step === first) context.moveTo(xs[point], edge);
        else context.lineTo(xs[point], edge);
      }
    }
  }

  #index(point) {
    return (((point % this.length) + this.length) % this.length) * this.rows.length * FIELDS;
  }
}
