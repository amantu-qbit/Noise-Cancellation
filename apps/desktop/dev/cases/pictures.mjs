// What is drawn, and when.

import assert from "node:assert/strict";
import { MOVING, press, pressAt } from "./common.mjs";

/** Shares of the pictures below `selector` that are drawn in ink, and in the colour of noise. */
const inks = (tab, selector) =>
  tab.evaluate((where) => {
    const shares = { ink: 0, noise: 0 };
    for (const canvas of document.querySelectorAll(`${where} canvas`)) {
      const { width, height } = canvas;
      const copy = new OffscreenCanvas(width, height).getContext("2d", { willReadFrequently: true });
      copy.drawImage(canvas, 0, 0);
      const { data } = copy.getImageData(0, 0, width, height);
      const part = 4 / data.length;
      for (let at = 0; at < data.length; at += 4) {
        if (data[at] < 0x40) shares.ink += part;
        else if (data[at] - data[at + 1] > 0x40) shares.noise += part;
      }
    }
    return shares;
  }, selector);

export default {
  async "pictures show what there is to hear"({ open }) {
    const live = await open("on=1&theme=light", MOVING);
    await live.clock.runFor(4000);
    const now = await inks(live, "#live-water");
    assert.ok(now.ink > 0.05 && now.noise > 0.01, JSON.stringify(now));

    for (const [name, open_, selector, lever] of [
      ["trial=1", "Hear the difference", "#trial-water", "#trial-side"],
      ["files=1", "Files", "#files-list li:first-child", "#files-side"],
    ]) {
      const tab = await open(`${name}&theme=light`);
      await press(tab, open_);
      await pressAt(tab, lever, 0.25);
      await tab.clock.runFor(500);
      const before = await inks(tab, selector);
      await pressAt(tab, lever, 0.75);
      await tab.clock.runFor(500);
      const after = await inks(tab, selector);
      assert.ok(before.noise > 0.01 && before.ink > 0.05, `${name}, before: ${JSON.stringify(before)}`);
      assert.ok(after.noise < 0.001 && after.ink > 0.05, `${name}, after: ${JSON.stringify(after)}`);
    }
  },

  async "a picture is still there when its page is opened again"({ open }) {
    const tab = await open("files=1&trial=1&theme=light");
    for (const [name, selector] of [["Hear the difference", "#trial-water"], ["Files", "#files-list"]]) {
      if (name !== "Files") await press(tab, "Live, Quell is off");
      await press(tab, name);
      await tab.screenshot(); // a real frame
      const first = await inks(tab, selector);
      // Some web views forget what was on a canvas while it was hidden.
      await tab.evaluate((where) => {
        for (const canvas of document.querySelectorAll(`${where} canvas`)) canvas.width = canvas.width;
      }, selector);
      await press(tab, "Settings");
      await tab.screenshot();
      await press(tab, "Live, Quell is off");
      await press(tab, name);
      await tab.screenshot();
      assert.deepEqual(await inks(tab, selector), first, name);
      assert.ok(first.ink > 0.03, name);
    }
  },

  async "a picture moves only where one is seen"({ open }) {
    const tab = await open("on=1", MOVING);
    await tab.clock.runFor(2000);
    const steps = async () => {
      await tab.screenshot(); // the last news of a change in size comes with a real frame
      await tab.evaluate(() => {
        globalThis.steps = 0;
        globalThis.watch?.disconnect();
        globalThis.watch = new MutationObserver((changes) => (globalThis.steps += changes.length));
        for (const canvas of document.querySelectorAll("canvas")) watch.observe(canvas, { attributeFilter: ["style"] });
      });
      await tab.clock.runFor(1000);
      return tab.evaluate(() => globalThis.steps);
    };
    const near = async (rate) => {
      const count = await steps();
      assert.ok(Math.abs(count - rate) <= 4, `${count} times a second instead of about ${rate}`);
    };
    await near(60);
    await tab.evaluate(() => (document.hasFocus = () => false));
    await near(30);
    await press(tab, "Settings");
    assert.equal(await steps(), 0);
    await press(tab, "Live, Quell is on");
    await pressAt(tab, "#power", 0.2);
    await tab.clock.runFor(2000);
    assert.equal(await steps(), 0);

    const calm = await open("on=1");
    await calm.clock.runFor(2000);
    assert.equal(await calm.evaluate(() => getComputedStyle(document.querySelector("#power"), "::before").transitionProperty), "none");
  },

  async "colours can be told apart"({ open }) {
    const channel = (value) => (value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4);
    const light = (colour) => [0.2126, 0.7152, 0.0722].reduce((sum, share, at) => sum + share * channel(parseInt(colour.slice(1 + 2 * at, 3 + 2 * at), 16) / 255), 0);
    for (const theme of ["light", "dark"]) {
      const tab = await open(`theme=${theme}`);
      const colours = await tab.evaluate(() => {
        const style = getComputedStyle(document.documentElement);
        return Object.fromEntries(["paper", "ink", "soft", "edge", "noise"].map((name) => [name, style.getPropertyValue(`--${name}`).trim()]));
      });
      const against = (name) => {
        const [low, high] = [light(colours.paper), light(colours[name])].sort((a, b) => a - b);
        return (high + 0.05) / (low + 0.05);
      };
      for (const [name, least] of Object.entries({ ink: 4.5, soft: 4.5, noise: 4.5, edge: 3 })) assert.ok(against(name) >= least, `${theme}: ${name} ${against(name).toFixed(2)}`);
    }
  },
};
