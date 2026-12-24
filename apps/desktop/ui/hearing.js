// What the microphone hears and what others hear, in words. They follow the
// sound slowly, so that they can be read.

import { isHearing, microphoneOf } from "./facts.js";

const SPEECH = 0.7; // how certain it must be that somebody speaks ...
const SURE = 5; // ... for so many measurements in a row, or a door that shuts would be a voice
const SPOKEN = 15; // measurements of speech, half a second, after which there is no doubt that Quell hears somebody
const PAUSE = 1500; // milliseconds of silence that still belong to what somebody says
const SILENT = -75; // dB; a microphone in the quietest room is louder than this, unless it is muted
const MUTED = 3000; // milliseconds of silence that mean it is
const PERIOD = 900; // milliseconds for which words stay at least
const SLOW = 0.03; // the part of a change in the noise that is taken up at once
const [SOME, LOUD] = [0.05, 0.16]; // loudness of noise that is heard, and that disturbs

const mean = (values) => values.reduce((sum, value) => sum + value, 0) / values.length;

export class Hearing {
  since = 0; // when the sound began
  #source = null; // the microphone, as long as it is heard
  #told; // when words were given last
  #loud; // when there was any sound
  #certain; // measurements of speech in a row
  #speech; // and all of them
  #spoken; // when somebody spoke
  #taken; // noise that is taken out
  #left; // noise that is not

  constructor() {
    this.#clear();
  }

  /** With the sound of another microphone everything begins anew. */
  follow(state) {
    const source = isHearing(state) ? (microphoneOf(state) ?? "unknown") : null;
    if (source === this.#source) return;
    this.#source = source;
    if (source) this.#clear();
  }

  #clear() {
    this.since = this.#loud = performance.now();
    this.#told = this.#certain = this.#speech = this.#spoken = this.#left = 0;
    this.#taken = null;
  }

  /** Take in a meter. Returns whether it is time for new words. */
  add({ input, speech, before, after }) {
    const now = performance.now();
    if (input > SILENT) this.#loud = now;
    this.#certain = speech > SPEECH ? this.#certain + 1 : 0;
    if (this.#certain >= SURE) {
      this.#spoken = now;
      this.#speech++;
    }
    // A voice that is made louder hides what was taken out beside it.
    const isNoise = speech < SPEECH;
    if (this.#taken === null || isNoise) this.#take(before, after);
    // What is left can only be told from a voice while nobody speaks, nor just begins to.
    if (isNoise && !this.#speaks(now)) this.#left += (mean(after) - this.#left) * SLOW;
    if (now - this.#told < PERIOD) return false;
    this.#told = now;
    return true;
  }

  #take(before, after) {
    const taken = mean(before.map((loudness, band) => Math.sqrt(Math.max(0, loudness ** 2 - after[band] ** 2))));
    this.#taken = this.#taken === null ? taken : this.#taken + (taken - this.#taken) * SLOW;
  }

  get isMuted() {
    return performance.now() - this.#loud > MUTED;
  }

  /** Whether somebody has said something. */
  get hasSpoken() {
    return this.#speech > SPOKEN;
  }

  /** What the microphone hears. */
  get heard() {
    if (this.#taken === null) return "";
    if (this.isMuted) return "nothing. Is it muted?";
    const noise = Math.hypot(this.#taken, this.#left);
    if (!this.#speaks()) return noise < SOME ? "a quiet room" : "only noise";
    if (noise < SOME) return "your voice";
    return `your voice, and ${noise < LOUD ? "some" : "a lot of"} noise`;
  }

  /** What Quell passes on. */
  get sent() {
    if (this.#taken === null) return "";
    const noise = this.#left < SOME || this.isMuted ? "" : "a little noise";
    return [this.#speaks() && "your voice", noise].filter(Boolean).join(", and ") || "silence";
  }

  #speaks(now = performance.now()) {
    return this.#spoken > 0 && now - this.#spoken < PAUSE;
  }
}
