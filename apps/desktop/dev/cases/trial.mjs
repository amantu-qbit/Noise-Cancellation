// Hear the difference.

import assert from "node:assert/strict";
import { button, focused, isOn, press, pressAt, text } from "./common.mjs";

const state = (tab) => tab.evaluate(() => engine.state.trial.state);
const isFilled = async (tab) => (await tab.getAttribute("#trial-side", "data-filled")) === "true";

export default {
  async "the trial"({ open }) {
    const tab = await open("");
    await press(tab, "Hear the difference");
    assert.equal(await tab.isDisabled("#trial-side"), true);
    await press(tab, "Start recording");
    await tab.clock.runFor(3400);
    assert.equal(await text(tab, "#trial h1"), "Speak now");
    assert.equal(await text(tab, "#trial-caption"), "Recording three seconds to go");
    assert.equal(await focused(tab), "trial-play");
    await tab.click("#trial-water");
    await tab.click("#trial-scale", { force: true });
    await tab.clock.runFor(100);
    assert.equal(await state(tab), "recording", "there is nothing to play yet");
    await press(tab, "Stop");
    assert.equal(await focused(tab), "Start recording");

    await press(tab, "Start recording");
    await tab.clock.runFor(7000);
    assert.equal(await focused(tab), "trial-play");
    assert.equal(await text(tab, "#trial-caption"), "What your microphone heard press Play to hear it");
    assert.equal(await isFilled(tab), false);
    await press(tab, "Play");
    await tab.clock.runFor(500);
    assert.equal(await isFilled(tab), true, "on either side it shows that something plays");
    await tab.click("#trial-water");
    assert.equal(await isOn(tab, "#trial-side"), true, "a press on the picture flips the sides");
    assert.equal(await text(tab, "#trial-caption"), "What others hear when Quell is on press Before to compare");
    await pressAt(tab, "#trial-side", 0.75);
    assert.equal(await isOn(tab, "#trial-side"), true, "a press on the chosen word does nothing");
    await tab.clock.runFor(7000);
    assert.equal(await text(tab, "#trial-play"), "Stop", "it plays again and again");
    await tab.keyboard.press("Escape");
    assert.equal(await text(tab, "#live h1"), "Quell is off");
    assert.equal(await focused(tab), "open-trial");
    assert.equal(await state(tab), "ready", "nothing plays on another page");
  },

  async "a trial of a muted microphone"({ open }) {
    const tab = await open("on=1&sound=muted");
    await press(tab, "Hear the difference");
    await press(tab, "Start recording");
    await tab.clock.runFor(7000);
    assert.match(await text(tab, "#trial-notice"), /^Your microphone heard nothing Is it muted\?/);
    assert.equal(await focused(tab), "Record again");
    assert.equal(await tab.isVisible("#trial-play"), false);
    await press(tab, "Record again");
    await tab.clock.runFor(100);
    assert.equal(await state(tab), "recording");
  },

  async "a trial that can't be recorded"({ open }) {
    const tab = await open("error=busy");
    await press(tab, "Hear the difference");
    await press(tab, "Start recording");
    await tab.clock.runFor(1000);
    assert.match(await text(tab, "#trial-notice"), /exclusively\. Close that app, then try again\./);
    assert.equal(await focused(tab), "Try again");
    assert.equal(await tab.getAttribute("#sign", "data-is"), "off", "nobody needs the sound any more");
    await press(tab, "Back");
    assert.equal(await tab.isVisible("#live-notice"), false);
    await press(tab, "Hear the difference");
    assert.equal(await text(tab, "#trial-notice .actions"), "Start recording", "it is forgotten");
  },

  async "a trial that can't be played"({ open }) {
    const tab = await open("trial=1&error=other");
    await press(tab, "Hear the difference");
    await press(tab, "Play");
    await tab.clock.runFor(100);
    assert.equal(await text(tab, "#refusal"), "The device does not answer.");
    assert.equal(await isOn(tab, "#trial-side"), false);
    assert.equal(await tab.getAttribute("#sign", "data-is"), "off");
    await press(tab, "Settings");
    assert.equal(await text(tab, "#refusal"), "");
  },

  async "a side outlasts the states that do not know of it"({ open }) {
    const tab = await open("trial=1&lag=60");
    await press(tab, "Hear the difference");
    await press(tab, "Play");
    await tab.clock.runFor(500);
    await pressAt(tab, "#trial-side", 0.75);
    for (let i = 0; i < 20; i++) {
      assert.equal(await isOn(tab, "#trial-side"), true);
      await tab.clock.runFor(16);
    }
  },

  async "whoever leaves the trial at once is heard"({ open }) {
    const tab = await open("trial=1&lag=60");
    await press(tab, "Hear the difference");
    await press(tab, "Play");
    await press(tab, "Back");
    await tab.clock.runFor(8000);
    assert.equal(await state(tab), "ready");
    await press(tab, "Hear the difference");
    await press(tab, "Record again");
    await tab.keyboard.press("Escape");
    await tab.clock.runFor(1000);
    assert.equal(await state(tab), "idle");
  },

  async "a picture that nobody sees any more is not painted"({ open }) {
    const tab = await open("trial=1");
    await press(tab, "Hear the difference");
    await tab.clock.runFor(1000);
    await tab.waitForTimeout(300); // the browser tells what is in view in its own time
    // The other side is to be painted with the next picture of the screen, but by then the page is gone.
    await tab.evaluate(() => {
      document.getElementById("trial-water").click();
      document.getElementById("trial").hidden = true;
    });
    await tab.waitForTimeout(300);
    await tab.clock.runFor(1000);
  },

  async "the focus stays with somebody who has gone on"({ open }) {
    const tab = await open("");
    await press(tab, "Hear the difference");
    await press(tab, "Start recording");
    await button(tab, "Settings").focus();
    await tab.clock.runFor(7000);
    assert.equal(await state(tab), "ready");
    assert.equal(await focused(tab), "Settings");
  },
};
