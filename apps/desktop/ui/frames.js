// When a moving picture is drawn: 60 times a second. 30 times while the window
// does not have the focus, because then nobody looks closely, and on a computer
// that can't keep up: an even 30 is calmer than a stumbling 60, and half the work.

const FRAME = 1000 / 60;
const EARLY = 4; // milliseconds by which a frame may come before its time, for screens that don't fit
const BEGINNING = 60; // frames that say nothing about the computer, because everything is just starting
const TRIAL = 180; // frames by which it is judged ...
const LATE = 0.1; // ... from the share of them that come late

export class Frames {
  #draw;
  #request = 0;
  #last = 0;
  #frames = 0;
  #late = 0;
  #slow = false;

  /** `draw(now)` draws one frame. */
  constructor(draw) {
    this.#draw = draw;
    // By the time somebody comes back, the computer may have less to do.
    addEventListener("focus", () => this.#trust());
  }

  start() {
    this.stop();
    this.#trust();
    this.#last = performance.now();
    this.#request = requestAnimationFrame((now) => this.#next(now));
  }

  stop() {
    cancelAnimationFrame(this.#request);
  }

  #next(now) {
    this.#request = requestAnimationFrame((later) => this.#next(later));
    const passed = now - this.#last;
    const calm = this.#slow || !document.hasFocus();
    if (passed < (calm ? 2 : 1) * FRAME - EARLY) return;
    this.#last = now;
    if (!calm) this.#judge(passed);
    this.#draw(now);
  }

  #trust() {
    this.#slow = false;
    this.#frames = -BEGINNING;
    this.#late = 0;
  }

  #judge(passed) {
    if (++this.#frames <= 0) return;
    if (passed > 1.5 * FRAME) this.#late++;
    if (this.#frames < TRIAL) return;
    this.#slow = this.#late > LATE * TRIAL;
    this.#frames = this.#late = 0;
  }
}
