// The living picture. Sound comes in at the left edge as rough water, travels to
// the right and turns calm behind the threshold; what is left there is the voice.
//
// It lies on one canvas that is wider than the window onto it. The canvas is
// pushed to the right, and only what has changed is drawn: a strip at the left
// edge, and the short stretch in which the water turns calm.

import { Engraving, POINTS, layRows, linesFor } from "./engraving.js";
import { Frames } from "./frames.js";
import { axisOf, clamp, drawsBetterAlone, inksOf, reducedMotion, whenLaidOut } from "./look.js";
import { Sound } from "./sound.js";

const COLUMNS_PER_SECOND = 30;
const SECONDS_TO_THRESHOLD = 3.4;
const NARROWEST = 2.2; // pixels to a column, so that waves keep their shape in a small window
const SHARPEST = 2; // pixels of the picture to one of the page; more is not seen in motion
const STRIP = 2; // columns that are drawn at a time
const DELAY = 0.16; // seconds the picture is behind the sound, so that an uneven meter does not show
const AHEAD = 32; // columns that may be known before they are seen
const EVEN = 0.2; // the part by which a measurement moves from its turn towards the time at which it came
const ASLEEP = 2000; // milliseconds without a measurement after which everything begins anew
const SETTLING = 700; // milliseconds until everything is still after switching off
const STILL_INTERVAL = 2000; // how often the picture is renewed where motion is unwanted

const smooth = (t) => t * t * (3 - 2 * t);

export class LiveWater {
  #canvas = document.createElement("canvas");
  #context = this.#canvas.getContext("2d", { alpha: false, willReadFrequently: drawsBetterAlone });
  #inks;
  #size; // everything in pixels of the canvas
  #sound = new Sound();
  #frames = new Frames((now) => this.#flow(now));
  #settling = 0;

  #rest = 0;
  #flows = false; // whether sound comes in
  #seen = false; // whether somebody can see it
  #life = 0; // 1 while sound flows, falls to 0 when it settles
  #stale = true; // drawn with other inks, another size or another rest

  // The time in columns: how many have gone by.
  #started = 0;
  #now = 0;
  #time = 0;
  #heard = 0; // when something was measured last
  #even = 0; // and the column of that

  // The way in pixels. The column c begins at `origin` - c * slice on the canvas,
  // and the window onto it at `origin` - `scroll`.
  #scroll = 0;
  #step = 0;
  #origin = 0;
  #drawn = 0; // columns before this one are on the canvas
  #calm = 0; // and those before this one as calm as they will be

  constructor(host) {
    this.host = host;
    this.engraving = null; // how it is cut, once it has been laid out
    host.append(this.#canvas);
    this.recolour();
    whenLaidOut(host, () => this.#look());
    document.addEventListener("visibilitychange", () => this.#look());
    reducedMotion.addEventListener("change", () => this.#run());
  }

  /** Whether sound comes in. */
  set flowing(on) {
    if (on === this.#flows) return;
    this.#flows = on;
    this.host.classList.toggle("faint", !on);
    if (on) this.#begin();
    this.#run();
    if (!on) this.#settle(this.#seen && !reducedMotion.matches ? SETTLING : 0);
  }

  /** The share of the noise, 0 to 1, that is left behind the threshold. */
  set rest(share) {
    if (share === this.#rest) return;
    this.#rest = share;
    this.#stale = true;
  }

  recolour() {
    this.#inks = inksOf(this.host);
    this.#stale = true;
    this.#show();
  }

  /** What the engine has just measured, once for every column of sound, whether somebody sees it or not. */
  add(meter) {
    if (!this.#flows) return;
    const now = performance.now();
    if (now - this.#heard > ASLEEP) this.#begin();
    this.#heard = now;
    this.#goOn(now);
    // On a busy computer several come at once. Each takes its turn, or the picture would jump.
    const turn = this.#even + this.#pace(now) / COLUMNS_PER_SECOND;
    this.#even = Math.max(this.#even, turn + (this.#time - turn) * EVEN);
    const known = this.#sound.newest * POINTS;
    this.#sound.add(meter, Math.floor(this.#even));
    if (!this.#seen) return;
    this.#cut(known + 1);
    const unseen = this.#sound.newest - this.#scroll / this.#size.slice;
    if (reducedMotion.matches && unseen > (STILL_INTERVAL / 1000) * COLUMNS_PER_SECOND) this.#catchUp();
  }

  /** Whether it can be seen has changed, or its size. */
  #look() {
    this.#seen = this.host.clientWidth > 0 && !document.hidden;
    if (this.#seen) {
      this.#lay();
      if (this.#flows && performance.now() - this.#heard > ASLEEP) this.#begin();
      this.#catchUp();
    }
    this.#run();
  }

  /** From now on there is sound. */
  #begin() {
    cancelAnimationFrame(this.#settling);
    this.host.classList.remove("settling");
    this.#life = 1;
    this.#started = this.#now = this.#heard = performance.now();
    this.#time = this.#even = this.#sound.newest;
    this.#sound.clear();
    this.#cutAll();
  }

  #run() {
    if (this.#flows && this.#seen && !reducedMotion.matches) this.#frames.start();
    else this.#frames.stop();
  }

  /** Let everything come to rest within `time` milliseconds. Words that take its place wait for that. */
  #settle(time) {
    const start = performance.now();
    const step = (now) => {
      this.#life = time ? (1 - clamp((now - start) / time)) ** 2 : 0;
      this.host.classList.toggle("settling", this.#life > 0);
      this.#stale = true;
      this.#show();
      if (this.#life > 0) this.#settling = requestAnimationFrame(step);
    };
    step(start);
  }

  /** Right after the start more columns go by, so that the picture fills quickly. */
  #pace(now) {
    if (reducedMotion.matches) return COLUMNS_PER_SECOND;
    const age = (now - this.#started) / 1000;
    return COLUMNS_PER_SECOND * (1 + 4.5 * Math.exp(-((age / 1.7) ** 2)));
  }

  #goOn(now) {
    this.#time += (Math.max(0, now - this.#now) / 1000) * this.#pace(now);
    this.#now = Math.max(now, this.#now);
  }

  /** How far the picture should have moved by now. */
  #way(now) {
    return Math.min(this.#time - DELAY * this.#pace(now), this.#sound.newest) * this.#size.slice;
  }

  /** Show at once how things are, after they went on unseen. */
  #catchUp() {
    if (this.#flows) this.#scroll = Math.max(this.#scroll, Math.round(this.#way(this.#now)));
    this.#cutAll();
    this.#show();
  }

  #flow(now) {
    this.#goOn(now);
    const { slice, width } = this.#size;
    const wanted = this.#way(now);
    // Even steps look smoother than exact ones: a step changes only when the picture has gone astray.
    if (Math.abs(wanted - this.#scroll - this.#step) > 0.75) this.#step = Math.max(0, Math.round(wanted - this.#scroll));
    this.#scroll += this.#step;
    // Still water looks the same wherever it is.
    if (this.#sound.audible * slice < this.#scroll - width) this.#stale = true;
    else this.#show();
  }

  #lay() {
    const { clientWidth, clientHeight } = this.host;
    const scale = Math.min(SHARPEST, devicePixelRatio);
    const [width, height] = [clientWidth, clientHeight].map((length) => Math.round(length * scale));
    if (this.#size?.width === width && this.#size.height === height) return;

    const threshold = width * axisOf(this.host);
    const slice = Math.round(Math.max(NARROWEST * scale, threshold / (SECONDS_TO_THRESHOLD * COLUMNS_PER_SECOND)));
    this.#size = { scale, width, height, slice, threshold, turning: threshold * 0.36 };
    this.#scroll = this.#sound.newest * slice;
    this.#canvas.width = width + STRIP * slice + Math.round(width / 2);
    this.#canvas.height = height;
    Object.assign(this.#canvas.style, { width: `${this.#canvas.width / scale}px`, height: `${height / scale}px` });

    const rows = layRows({ count: linesFor(clientHeight), height, scale });
    this.engraving = new Engraving(rows, Math.ceil(width / slice + AHEAD) * POINTS, scale);
  }

  /** From sound to lines, from the point `first` to the newest. */
  #cut(first) {
    const { rows } = this.engraving;
    for (let point = first; point <= this.#sound.newest * POINTS; point++) {
      this.engraving.cut(point, ...this.#sound.rowsAt(point, rows.length));
    }
  }

  #cutAll() {
    if (!this.engraving) return;
    this.#cut(this.#sound.newest * POINTS - this.engraving.length + 1);
    this.#stale = true;
  }

  // Drawing.

  #show() {
    if (!this.#size) return;
    const { scale, width, slice, threshold, turning } = this.#size;
    const known = this.#sound.newest;
    const column = (x) => Math.floor((this.#scroll - x) / slice);
    const entered = Math.min(column(0) + 1, known);
    if (entered - this.#drawn > AHEAD) this.#stale = true;
    if (this.#stale || this.#origin - this.#scroll < STRIP * slice) this.#makeRoom();
    const calm = column(threshold + turning) - STRIP;
    if (this.#stale) {
      this.#draw(column(width), entered);
      [this.#drawn, this.#calm, this.#stale] = [entered, calm, false];
    } else if (this.#drawn < entered) {
      const end = Math.min(Math.max(entered, this.#drawn + STRIP), known);
      this.#draw(this.#drawn, end);
      this.#draw(this.#calm, column(threshold) + 1); // however many have passed since the last time
      [this.#drawn, this.#calm] = [end, calm];
    }
    this.#canvas.style.transform = `translateX(${(this.#scroll - this.#origin) / scale}px)`;
  }

  /** Before the window reaches the left end of the canvas, what can be seen moves to the right end. */
  #makeRoom() {
    const { width, height, slice } = this.#size;
    const seen = width + STRIP * slice;
    const room = this.#canvas.width - seen;
    if (this.#stale) this.#origin = this.#scroll + this.#canvas.width - width;
    else {
      this.#context.drawImage(this.#canvas, 0, 0, seen, height, room, 0, seen, height);
      this.#origin += room;
    }
  }

  /** Draw the columns from `first` up to `end`; newer ones lie further left. */
  #draw(first, end) {
    const { slice, threshold, turning, height } = this.#size;
    // How calm it is is right for the moment halfway to the next strip.
    const beyond = this.#origin - this.#scroll + threshold - (STRIP * slice) / 2;
    this.#context.fillStyle = this.#inks.paper;
    this.#context.fillRect(this.#origin - end * slice, 0, (end - first) * slice, height);
    this.engraving.draw(this.#context, {
      from: first * POINTS,
      to: end * POINTS,
      place: (point) => this.#origin - (point / POINTS) * slice,
      roughness: (x) => this.#life * (1 - smooth(clamp((x - beyond) / turning)) * (1 - this.#rest)),
      inks: this.#inks,
      voice: this.#life,
    });
  }
}
