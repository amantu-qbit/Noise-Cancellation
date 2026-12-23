// The living picture. Sound comes in at the left edge as rough water, travels to
// the right and turns calm behind the threshold; what is left there is the voice.
//
// What is drawn once only has to be moved: about 30 times a second a new slice
// is drawn, and in between the system's compositor shifts what is there. Only
// the short stretch in which the water turns calm is drawn again and again.

import { Engraving, POINTS, layRows } from "./engraving.js";
import { axisOf, inksOf, mix, reducedMotion, whenLaidOut } from "./look.js";

const BANDS = 48;
const COLUMNS = 512; // of sound that are remembered; more than ever fit in the window
const COLUMNS_PER_SECOND = 30;
const SECONDS_TO_THRESHOLD = 3.4;
const NARROWEST = 2.2; // pixels to a column, so that waves keep their shape in a small window
const SLICES = 32; // to a canvas
const PIECE = 4; // columns that are drawn in one ink
const SWELLING = 0.38; // the part of a change in the voice that is taken up at once
const SETTLING = 700; // milliseconds until everything is still after switching off
const STILL_INTERVAL = 2000; // how often the picture is renewed where motion is unwanted

const modulo = (a, n) => ((a % n) + n) % n;
const smooth = (t) => t * t * (3 - 2 * t);

/** The loudness of every band over time: a smooth curve through what is measured now and then. */
class Curves {
  columns = new Float32Array(COLUMNS * BANDS);
  last = new Float32Array(BANDS);
  #before = new Float32Array(BANDS);
  #slope = new Float32Array(BANDS); // of the curve where it passes `before`

  clear() {
    for (const values of [this.columns, this.last, this.#before, this.#slope]) values.fill(0);
  }

  /**
   * After the last loudness the curve goes on to `next`, `coming` columns later. Only now is it known
   * at what slope it passes the last one, so the `count` columns up to there, behind `base`, are drawn.
   */
  extend(band, next, base, count, coming) {
    const [from, to] = [this.#before[band], this.last[band]];
    const start = this.#slope[band];
    const end = (next - from) / Math.max(1, count + coming);
    for (let i = 1; i <= count; i++) {
      const t = i / count;
      const curve = from + (to - from) * smooth(t) + count * t * (1 - t) * (start * (1 - t) - end * t);
      this.columns[modulo(base + i, COLUMNS) * BANDS + band] = Math.max(0, curve);
    }
    this.#before[band] = to;
    this.#slope[band] = end;
    this.last[band] = next;
  }
}

function canvasIn(host, width, height, scale) {
  const canvas = document.createElement("canvas");
  Object.assign(canvas, { width, height });
  Object.assign(canvas.style, { width: `${width / scale}px`, height: `${height / scale}px` });
  host.append(canvas);
  return { canvas, context: canvas.getContext("2d", { alpha: false }) };
}

/** An opening in the picture, behind which wider canvases can travel. */
function openingIn(host, left, right, scale) {
  const opening = document.createElement("div");
  Object.assign(opening.style, { left: `${left / scale}px`, width: `${(right - left) / scale}px` });
  host.append(opening);
  return opening;
}

/** A stretch of the picture, made of canvases that follow one another. */
class Stretch {
  constructor(host, { left, right, height, slice, scale }) {
    Object.assign(this, { left, slice, scale });
    const opening = openingIn(host, left, right, scale);
    const count = Math.ceil(((right - left) / slice + 24) / SLICES) + 1;
    this.tiles = Array.from({ length: count }, () => ({ ...canvasIn(opening, SLICES * slice, height, scale), number: 0 }));
  }

  /** The canvas for a slice, and where in it the slice begins. Newer slices lie further left. */
  place(index) {
    const number = Math.floor(index / SLICES);
    const tile = this.tiles[modulo(number, this.tiles.length)];
    tile.number = number;
    return { context: tile.context, x: ((number + 1) * SLICES - 1 - index) * this.slice };
  }

  move(scroll) {
    for (const { canvas, number } of this.tiles) {
      const x = scroll - (number + 1) * SLICES * this.slice - this.left;
      canvas.style.transform = `translate(${x / this.scale}px)`;
    }
  }
}

export class LiveWater {
  #host;
  #rest = 0;
  #inks;

  // Sound, column by column.
  #spoken = new Float32Array(BANDS); // the voice, evened out once
  #voice = new Curves();
  #noise = new Curves();
  #newest = 0; // the last column that has come in
  #coming = 0; // columns that will be known with the next sound
  #began = 0; // the column at which the sound began; still water before it
  #started = 0; // when that was
  #heardAt = 0; // when the last sound came in
  #owed = 0; // the part of a column that is still to come

  #wanted = false; // that it flows
  #flowing = false; // which it does only where somebody can see it
  #life = 0; // 1 while sound flows, falls to 0 when it settles
  #scroll = 0; // how far the picture has travelled, in columns
  #request = 0;
  #painted = 0;

  // The picture, laid out in device pixels.
  #size;
  #engraving;
  #rough;
  #turning;
  #calm;
  #still; // one canvas on top of all, while nothing flows
  #drawn = { rough: 0, calm: 0, turning: 0, turningAt: 0 };
  #stale = true; // drawn with other inks, another size or another rest

  constructor(host) {
    this.#host = host;
    this.recolour();
    whenLaidOut(host, () => {
      this.#lay();
      this.#changeFlow();
    });
    document.addEventListener("visibilitychange", () => this.#changeFlow());
    reducedMotion.addEventListener("change", () => {
      if (!this.#flowing) return;
      cancelAnimationFrame(this.#request);
      this.#start();
    });
  }

  /** Whether sound comes in. */
  set flowing(on) {
    this.#wanted = on;
    this.#changeFlow();
  }

  /** The share of the noise, 0 to 1, that is left behind the threshold. */
  set rest(share) {
    if (share === this.#rest) return;
    this.#rest = share;
    this.#stale = true;
  }

  /** The stretch of the height that belongs to the lines which pass through `top` to `bottom`. */
  linesThrough(top, bottom) {
    if (!this.#engraving) return [top, bottom];
    const { scale } = this.#size;
    return this.#engraving.through(top * scale, bottom * scale).map((y) => y / scale);
  }

  #changeFlow() {
    const seen = this.#host.clientWidth > 0 && !document.hidden;
    if (this.#flowing === (this.#wanted && seen)) return;
    cancelAnimationFrame(this.#request);
    this.#flowing = !this.#flowing;
    this.#host.classList.toggle("faint", !this.#flowing);
    if (this.#flowing) this.#start();
    else this.#settle(seen && !reducedMotion.matches ? SETTLING : 0);
  }

  #start() {
    this.#life = 1;
    this.#started = this.#heardAt = performance.now();
    this.#spoken.fill(0);
    this.#voice.clear();
    this.#noise.clear();
    this.#began = this.#newest;
    this.#scroll = this.#newest - 1;
    this.#painted = performance.now();
    this.#recut();
    if (!reducedMotion.matches) this.#request = requestAnimationFrame((now) => this.#flow(now));
  }

  /** Let everything come to rest within `time` milliseconds. */
  #settle(time) {
    const start = performance.now();
    const step = (now) => {
      const passed = time ? Math.min(1, Math.max(0, now - start) / time) : 1;
      this.#life = (1 - passed) ** 2;
      this.#paintStill();
      if (passed < 1) this.#request = requestAnimationFrame(step);
    };
    step(start);
  }

  /** What the engine has just measured, about 30 times a second. */
  add({ before, after }) {
    if (!this.#flowing || !this.#engraving) return;
    const base = this.#newest;
    const count = this.#coming;
    this.#coming = this.#columnsDue();
    for (let band = 0; band < BANDS; band++) {
      const kept = after[band];
      const spoken = Math.max(0, (kept - 0.08) / 0.92);
      const taken = Math.sqrt(Math.max(0, before[band] ** 2 - kept ** 2));
      // Noise breaks: quickly up, slowly down. A voice swells, so it is evened out twice.
      this.#spoken[band] += (spoken - this.#spoken[band]) * SWELLING;
      const voice = this.#voice.last[band];
      const noise = this.#noise.last[band];
      this.#voice.extend(band, voice + (this.#spoken[band] - voice) * SWELLING, base, count, this.#coming);
      this.#noise.extend(band, noise + (taken - noise) * (taken > noise ? 0.8 : 0.45), base, count, this.#coming);
    }
    for (let i = 1; i <= count; i++) this.#cut(base + i);
    this.#newest = base + count;
    if (reducedMotion.matches && performance.now() - this.#painted > STILL_INTERVAL) {
      this.#painted = performance.now();
      this.#scroll = this.#newest - 1;
      this.#compose();
    }
  }

  recolour() {
    this.#inks = inksOf(this.#host);
    this.#repaint();
  }

  /** Right after the start more is drawn of every moment, so that the sound runs through the picture quickly. */
  #columnsDue() {
    const now = performance.now();
    const age = (now - this.#started) / 1000;
    const passed = Math.min(0.2, (now - this.#heardAt) / 1000);
    this.#heardAt = now;
    this.#owed += passed * COLUMNS_PER_SECOND * (1 + 4.5 * Math.exp(-((age / 1.7) ** 2)));
    const columns = Math.floor(this.#owed);
    this.#owed -= columns;
    return columns;
  }

  #lay() {
    const { clientWidth, clientHeight } = this.#host;
    if (!clientWidth || !clientHeight) return;
    const scale = devicePixelRatio;
    const width = Math.round(clientWidth * scale);
    const height = Math.round(clientHeight * scale);
    if (this.#size?.width === width && this.#size.height === height) return;

    const threshold = Math.round(clientWidth * axisOf(this.#host) * scale);
    const calm = threshold + Math.round(threshold * 0.36);
    const slice = Math.round(Math.max(NARROWEST * scale, threshold / (SECONDS_TO_THRESHOLD * COLUMNS_PER_SECOND)));
    const reserve = 4 * slice; // by which the turning stretch may travel before it is drawn anew
    this.#size = { width, height, threshold, calm, slice, scale, reserve };

    this.#host.replaceChildren();
    const common = { height, slice, scale };
    this.#rough = new Stretch(this.#host, { ...common, left: 0, right: threshold });
    this.#calm = new Stretch(this.#host, { ...common, left: calm, right: width });
    this.#turning = canvasIn(openingIn(this.#host, threshold, calm, scale), reserve + calm - threshold, height, scale);
    this.#still = canvasIn(this.#host, width, height, scale);

    const count = Math.min(34, Math.max(14, Math.round(clientHeight / 12.5)));
    this.#engraving = new Engraving(layRows({ count, height, scale }), COLUMNS * POINTS);
    this.#recut();
  }

  // From sound to lines. The rows show the bands from high, far away, to low, near.

  #recut() {
    if (!this.#engraving) return;
    const visible = Math.min(COLUMNS - 4, Math.ceil(this.#size.width / this.#size.slice) + 32);
    for (let column = this.#newest - visible; column <= this.#newest; column++) this.#cut(column);
    this.#repaint();
  }

  /** With `column` known, the lines can be drawn as far as the column before it. */
  #cut(column) {
    const [voice, voiceBetween] = this.#toRows(this.#voice.columns, column);
    const [noise, noiseBetween] = this.#toRows(this.#noise.columns, column);
    this.#engraving.cut((column - 2) * POINTS + 1, voiceBetween, noiseBetween);
    this.#engraving.cut((column - 1) * POINTS, voice, noise);
  }

  /** The rows one column before `newest`, and half a column before that. */
  #toRows(sound, newest) {
    const [a, b, c, d] = [3, 2, 1, 0].map((back) => modulo(newest - back, COLUMNS) * BANDS);
    const rows = this.#engraving.rows.length;
    const at = new Float32Array(rows);
    const between = new Float32Array(rows);
    for (let row = 0; row < rows; row++) {
      const from = Math.floor(((rows - 1 - row) * BANDS) / rows);
      const to = Math.floor(((rows - row) * BANDS) / rows);
      for (let band = from; band < to; band++) {
        at[row] += sound[c + band] / (to - from);
        between[row] += (9 * (sound[b + band] + sound[c + band]) - sound[a + band] - sound[d + band]) / 16 / (to - from);
      }
      between[row] = Math.max(0, between[row]);
    }
    return [at, between];
  }

  // Drawing.

  #repaint() {
    this.#stale = true;
    if (this.#flowing) this.#compose();
    else this.#paintStill();
  }

  #flow(now) {
    this.#request = requestAnimationFrame((later) => this.#flow(later));
    const passed = now - this.#painted;
    if (passed < 12) return; // 60 frames a second are plenty on faster screens
    this.#painted = now;
    const target = this.#newest - 1;
    const behind = target - this.#scroll;
    const step = behind > 60 ? behind - 4 : behind * (1 - Math.exp(-passed / 125));
    this.#scroll += step;
    if (step > 0.02 || this.#stale) this.#compose();
  }

  #compose() {
    if (!this.#engraving) return;
    const { width, threshold, calm, slice, scale, reserve } = this.#size;
    const drawn = this.#drawn;
    if (this.#stale) Object.assign(drawn, { rough: -Infinity, calm: -Infinity, turning: -Infinity });
    this.#stale = false;

    const scroll = Math.round(this.#scroll * slice);
    drawn.rough = Math.max(drawn.rough, Math.floor((scroll - threshold) / slice) - 1);
    for (; drawn.rough < this.#newest - 1; drawn.rough++) this.#drawSlice(this.#rough, drawn.rough, scroll);
    drawn.calm = Math.max(drawn.calm, Math.floor((scroll - width) / slice) - 1);
    for (; drawn.calm * slice < scroll - calm + 2 * slice; drawn.calm++) this.#drawSlice(this.#calm, drawn.calm, scroll);
    if (drawn.turning !== this.#newest || scroll - drawn.turningAt > reserve) {
      Object.assign(drawn, { turning: this.#newest, turningAt: scroll });
      this.#drawPicture(this.#turning, scroll, threshold - reserve);
    }

    this.#rough.move(scroll);
    this.#calm.move(scroll);
    this.#turning.canvas.style.transform = `translate(${(scroll - drawn.turningAt - reserve) / scale}px)`;
    this.#still.canvas.hidden = true;
  }

  /** The whole picture in one go: while it settles, and when it is still. */
  #paintStill() {
    if (!this.#engraving) return;
    this.#drawPicture(this.#still, Math.round(this.#scroll * this.#size.slice), 0);
    this.#still.canvas.hidden = false;
  }

  #drawSlice(stretch, index, scroll) {
    const { context, x } = stretch.place(index);
    const { slice, height } = this.#size;
    context.fillStyle = this.#inks.paper;
    context.fillRect(x, 0, slice, height);
    this.#drawColumns(context, index, index + 1, scroll, scroll - (index + 1) * slice - x);
  }

  /** Fill a canvas whose left edge lies at `left` in the picture. */
  #drawPicture({ canvas, context }, scroll, left) {
    const { slice } = this.#size;
    context.fillStyle = this.#inks.paper;
    context.fillRect(0, 0, canvas.width, canvas.height);
    const from = Math.floor((scroll - left - canvas.width) / slice);
    this.#drawColumns(context, from, Math.ceil((scroll - left) / slice), scroll, left);
  }

  /** Piece by piece, because the ink of the lines changes on the way. */
  #drawColumns(context, from, to, scroll, left) {
    const { threshold, calm, slice } = this.#size;
    const { line, noise, ink } = this.#inks;
    for (let first = from; first < to; first += PIECE) {
      const last = Math.min(to, first + PIECE);
      const way = (scroll - ((first + last) / 2) * slice - threshold) / (calm - threshold);
      const calmed = first < this.#began ? 1 : Math.min(1, Math.max(0, way / 0.8));
      this.#engraving.draw(context, {
        from: first * POINTS,
        to: last * POINTS,
        place: (point) => scroll - (point / POINTS) * slice - left,
        roughness: (x) => this.#roughness(x + left) * this.#life,
        lines: mix(line, noise, (1 - calmed) * this.#life),
        reflections: ink,
        voice: this.#life,
      });
    }
  }

  #roughness(x) {
    const { threshold, calm } = this.#size;
    const way = Math.min(1, Math.max(0, (x - threshold) / (calm - threshold)));
    return 1 - smooth(way) * (1 - this.#rest);
  }
}
