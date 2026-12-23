// What holds for the window as a whole.

import assert from "node:assert/strict";
import { DEFAULT, EXCLUSIVE, SMALLEST, button, countQuits, drag, focused, press, text, until } from "./common.mjs";

export default {
  async "a press that is made twice counts once"({ open }) {
    const guide = await open("first=1&on=1&microphone=missing");
    await guide.clock.runFor(1000);
    await button(guide, "Next").dblclick();
    assert.equal(await text(guide, "#first-title"), "A microphone for your call app");
    const trial = await open("trial=1");
    await press(trial, "Hear the difference");
    await button(trial, "Play").dblclick();
    assert.equal(await trial.evaluate(() => engine.state.trial.state), "playing");
  },

  async "trouble is seen from every page"({ open }) {
    const tab = await open("on=1&error=busy");
    await tab.clock.runFor(1000);
    await press(tab, "Files");
    assert.equal(await tab.getAttribute("#sign", "data-is"), "trouble");
    assert.equal(await text(tab, "#trouble"), `${EXCLUSIVE} See what to do`);
    await press(tab, "See what to do");
    assert.equal(await text(tab, "#live h1"), "Quell can’t hear you");
    assert.equal(await tab.isVisible("#trouble"), false);
  },

  async "nothing is heard from a closed window"({ open }) {
    const close = (tab) => tab.evaluate(() => engine.close());
    const trial = await open("trial=1");
    await press(trial, "Hear the difference");
    await press(trial, "Play");
    await close(trial);
    await trial.clock.runFor(8000);
    assert.equal(await trial.evaluate(() => engine.state.trial.state), "ready");

    const file = await open("files=1");
    await press(file, "Files");
    await press(file, "Play Podcast 12, raw.wav");
    await close(file);
    assert.equal(await file.evaluate(() => engine.state.playing), null);

    const listening = await open("on=1&call=1");
    await listening.clock.runFor(1000);
    await listening.click("#listening");
    await close(listening);
    assert.deepEqual(await listening.evaluate(() => [engine.state.live.listening, engine.state.live.on]), [false, true]);
  },

  async "clean recordings are not lost by quitting"({ open }) {
    const tab = await open("files=1");
    const quits = countQuits(tab);
    await press(tab, "Settings");
    await press(tab, "Quit Quell");
    assert.equal(await text(tab, "#quitting-title"), "One clean recording is not saved yet");
    await press(tab, "Not now");
    assert.equal(await focused(tab), "quit");
    await press(tab, "Quit Quell");
    await press(tab, "Quit without saving");
    await until("the end", () => quits() === 1);
    await press(tab, "Save and quit…");
    await until("the end", () => quits() === 2);
    assert.equal(await tab.evaluate(() => engine.state.files[0].saved), true);

    // The menu of the icon asks here as well.
    const menu = await open("files=1");
    await menu.evaluate(() => engine.quit());
    assert.equal(await menu.isVisible("#quitting"), true);

    // When the window is closed the same, unless Quell goes on without it.
    const window = await open("files=1");
    const ends = countQuits(window);
    const shut = () => window.evaluate(() => engine.close());
    await shut();
    assert.equal(await window.isVisible("#quitting"), false);
    await window.evaluate(() => {
      engine.state.settings.keep_in_tray = false;
      engine.tell();
    });
    await shut();
    assert.equal(await window.isVisible("#quitting"), true);
    assert.equal(ends(), 0);
    await window.keyboard.press("Escape");
    await press(window, "Files");
    await press(window, "Remove Interview with Maya, café.m4a from the list");
    await shut();
    await until("the end", () => ends() === 1);
  },

  async "recordings that can't be saved keep the window"({ open }) {
    const tab = await open("files=1&refuse=files_save");
    const quits = countQuits(tab);
    await press(tab, "Settings");
    await press(tab, "Quit Quell");
    await press(tab, "Save and quit…");
    await until("the reason", async () => (await text(tab, "#refusal")) === "The system refused.");
    assert.equal(await tab.isVisible("#quitting"), false, "or it could not be read");
    assert.equal(quits(), 0);
  },

  async "files that are dropped on a sheet"({ open }) {
    const tab = await open("");
    await press(tab, "Where?");
    await drag(tab, "dragenter");
    assert.equal(await tab.isVisible("#where"), false);
    await drag(tab, "drop");
    assert.match(await text(tab, "#files-list"), /call\.wav/);
    assert.equal(await focused(tab), "files-title");
  },

  async "the first screen of the smallest window"({ open }) {
    const tab = await open("on=1&platform=windows", SMALLEST);
    for (const selector of ["#live-title", "#power", ".pick:has(#input)", "#call-name"]) {
      const { y, height } = await tab.locator(selector).boundingBox();
      assert.ok(y >= 0 && y + height <= SMALLEST.height, selector);
    }
  },

  async "the colours of the system come first"({ open }) {
    const tab = await open("theme=light", { ...DEFAULT, forcedColors: "active", colorScheme: "dark" });
    assert.equal(await tab.getAttribute("html", "data-theme"), "dark");
    await tab.emulateMedia({ forcedColors: "none" });
    await until("the chosen theme", async () => (await tab.getAttribute("html", "data-theme")) === "light");
  },
};
