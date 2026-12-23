// Recordings that are cleaned.

import assert from "node:assert/strict";
import { button, focused, press, pressAt, text, until } from "./common.mjs";

const rows = (tab) => tab.locator("#files-list li").count();
const playing = (tab) => tab.evaluate(() => engine.state.playing);
const facts = (tab, name) => text(tab, `#files-list li:has(h2:text-is("${name}")) [data-part=facts]`);
const MAYA = "Interview with Maya, café.m4a"; // clean, but not saved

export default {
  async files({ open }) {
    const tab = await open("platform=linux");
    await press(tab, "Files");
    await press(tab, "Choose files");
    await tab.clock.runFor(1000);
    assert.match(await text(tab, "#files-list li"), /Podcast raw\.wav 3:34, cleaning, \d+ %/i);
    await press(tab, "Cancel, Podcast raw.wav");
    await until("the empty list", () => tab.isVisible("#files-empty"));
    assert.equal(await text(tab, "#files .lettering"), "no recordings yet");
    assert.equal(await focused(tab), "files-title");

    for (let i = 0; i < 2; i++) await press(tab, "Choose files");
    await tab.clock.runFor(7000);
    assert.equal(await text(tab, "#files-unsaved"), "Clean, but not saved yet kept until you quit Quell");
    const show = button(tab, "Show in folder, Podcast raw.wav");
    assert.equal(await show.count(), 0);
    await button(tab, "Save as…, Podcast raw.wav").first().click();
    assert.equal(await show.count(), 1);
    assert.equal(await tab.isVisible("#files-save"), false, "one file needs no button for all");
    await press(tab, "Choose files");
    await tab.clock.runFor(4000);
    await press(tab, "Save all…");
    assert.equal(await tab.isVisible("#files-unsaved"), false);

    await button(tab, "Play Podcast raw.wav").first().click();
    await tab.clock.runFor(1000);
    assert.match(await text(tab, "#files-list li:first-child"), /0:0\d of 3:34/);
    assert.equal(await tab.getAttribute("#files-side", "data-filled"), "true");
    await pressAt(tab, "#files-side", 0.25);
    assert.equal((await playing(tab)).side, "before");
    await press(tab, "Settings");
    assert.equal(await playing(tab), null, "nothing plays on another page");
  },

  async "what is said about a file"({ open }) {
    const tab = await open("files=1");
    await press(tab, "Files");
    assert.equal(await facts(tab, MAYA), "21:24, noise about six times quieter");
    assert.equal(await facts(tab, "Podcast 12, raw.wav"), "45:10, noise about four times quieter, saved");
    assert.equal(await facts(tab, "Lecture 04.wav"), "52:00, cleaning, 42 %");
    assert.equal(await facts(tab, "voice-memo-0212.mp3"), "0:47, waiting its turn");
    assert.equal(await facts(tab, "holiday.pages"), "This is not an audio file Quell can read.");
    await tab.evaluate(() => {
      Object.assign(engine.state.files[0], { removed_db: 1, error: "Some parts of this file were damaged and are silent." });
      Object.assign(engine.state.files[1], { removed_db: 34 });
      engine.tell();
    });
    assert.equal(await facts(tab, MAYA), "21:24, there was hardly any noise. Some parts of this file were damaged and are silent.");
    assert.equal(await facts(tab, "Podcast 12, raw.wav"), "45:10, noise more than ten times quieter, saved");
    await tab.evaluate(() => {
      engine.state.settings.keep_in_tray = false;
      engine.tell();
    });
    assert.equal(await text(tab, "#files-unsaved span"), "kept until you close this window");
  },

  async "a file is played from where it is pressed"({ open }) {
    const tab = await open("files=1");
    await press(tab, "Files");
    const strip = tab.locator("#files-list [data-part=strip]").first();
    const share = async () => Number(await strip.getAttribute("aria-valuenow")) / Number(await strip.getAttribute("aria-valuemax"));
    await strip.dispatchEvent("pointerdown", { button: 0 });
    assert.equal(await playing(tab), null, "a finger that scrolls the list plays nothing");
    const { width } = await strip.boundingBox();
    await strip.click({ position: { x: 0.75 * width, y: 20 } });
    await tab.clock.runFor(100);
    assert.ok(Math.abs((await share()) - 0.75) < 0.01, `pressed at 75 %, played from ${await share()}`);
    const line = () => tab.locator("#files-list .playhead").first().boundingBox();
    const { x } = await line();
    await tab.clock.runFor(20000);
    assert.ok((await line()).x > x + 5, "the line goes along with the sound");
    for (const [key, least, most] of [["Home", 0, 0.01], ["End", 0.98, 1]]) {
      await strip.press(key);
      await tab.clock.runFor(100);
      const at = await share();
      assert.ok(at >= least && at <= most, `${key}: ${at}`);
    }
  },

  async "a file that can't be read"({ open }) {
    const tab = await open("files=1");
    await press(tab, "Files");
    await press(tab, "Remove holiday.pages from the list");
    await until("a shorter list", async () => (await rows(tab)) === 4);
    assert.equal(await focused(tab), "voice-memo-0212.mp3");
  },

  async "a file that can't be played"({ open }) {
    for (const [query, sign] of [["files=1&error=other", "off"], ["files=1&on=1", "on"]]) {
      const tab = await open(query);
      await tab.clock.runFor(1000);
      await press(tab, "Files");
      if (sign === "on") await tab.evaluate(() => engine.complain({ code: "other", message: "The device does not answer." }));
      else await press(tab, `Play ${MAYA}`);
      await tab.clock.runFor(100);
      assert.equal(await text(tab, "#refusal"), "The device does not answer.");
      assert.equal(await tab.getAttribute("#sign", "data-is"), sign, "the call has nothing to do with it");
      await press(tab, "Settings");
      assert.equal(await text(tab, "#refusal"), "");
      await press(tab, "Files");
      assert.equal(await text(tab, "#refusal"), "", "it is forgotten");
    }
  },

  async "a clean recording can be put back"({ open }) {
    const tab = await open("files=1");
    await press(tab, "Files");
    await press(tab, `Play ${MAYA}`);
    await button(tab, `Remove ${MAYA} from the list`).dblclick();
    await tab.clock.runFor(7000);
    assert.equal(await playing(tab), null);
    assert.equal(await tab.evaluate(() => engine.state.files.length), 5, "nothing is lost yet, and no other file either");
    assert.equal(await facts(tab, MAYA), "Off the list.");
    assert.equal(await tab.isVisible("#files-unsaved"), false);
    await press(tab, `Put it back, ${MAYA}`);
    assert.equal(await tab.isVisible(`[aria-label="Play ${MAYA}"]`), true);
    assert.equal(await tab.isVisible("#files-unsaved"), true);

    await press(tab, `Remove ${MAYA} from the list`);
    assert.equal(await focused(tab), "Put it back");
    await tab.clock.runFor(9000);
    assert.equal(await tab.evaluate(() => engine.state.files.length), 5, "nothing goes from under the pointer");
    await tab.mouse.move(0, 0);
    await tab.clock.runFor(9000);
    await until("a shorter list", async () => (await rows(tab)) === 4);
    assert.equal(await focused(tab), "Podcast 12, raw.wav");
    await press(tab, "Remove Podcast 12, raw.wav from the list");
    await until("a shorter list", async () => (await rows(tab)) === 3); // it is saved
  },

  async "nobody saves what is off the list"({ open }) {
    const tab = await open("files=1");
    await tab.evaluate(() => {
      engine.state.files[1].saved = false;
      engine.tell();
    });
    await press(tab, "Files");
    await press(tab, `Remove ${MAYA} from the list`);
    await tab.evaluate(() => {
      engine.state.files.push({ ...engine.state.files[1], id: 9 });
      engine.tell();
    });
    await press(tab, "Save all…");
    await tab.clock.runFor(100);
    assert.deepEqual(await tab.evaluate(() => engine.state.files.filter(({ saved }) => saved).map(({ id }) => id)), [2, 9]);
    assert.equal(await tab.evaluate(() => engine.state.files.some(({ id }) => id === 1)), false);
  },

  async "whoever leaves the files at once is heard"({ open }) {
    const tab = await open("files=1&lag=60");
    await press(tab, "Files");
    await press(tab, `Play ${MAYA}`);
    await press(tab, "Settings");
    await tab.clock.runFor(1000);
    assert.equal(await playing(tab), null);
  },
};
