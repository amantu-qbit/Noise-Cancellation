// The settings.

import assert from "node:assert/strict";
import { CANT_PICK, countQuits, press, text } from "./common.mjs";

/** The colour in the upper right corner of a picture. */
function paperOf(selector) {
  const canvas = document.querySelector(selector);
  return [...canvas.getContext("2d").getImageData(canvas.width - 1, 0, 1, 1).data.slice(0, 3)];
}

export default {
  async settings({ open }) {
    const tab = await open("microphone=outdated");
    const quits = countQuits(tab);
    await press(tab, "Settings");
    const fits = () => tab.evaluate(() => [...document.querySelectorAll("html, #settings .scroll")].every((box) => box.scrollHeight <= box.clientHeight));
    await tab.setViewportSize({ width: 930, height: 660 }); // other engines set the words up to 3 % wider
    assert.ok(await fits(), "without scrolling");
    await tab.click("[name=theme][value=dark]");
    assert.equal(await tab.getAttribute("html", "data-theme"), "dark");
    assert.deepEqual(await tab.evaluate(paperOf, "#live-water canvas"), [0x0e, 0x1d, 0x22], "pictures on other pages change as well");
    assert.match(await text(tab, "#settings-microphone"), /Renewing or removing it stops the sound of your Mac for a moment\. Renew it Remove it$/);
    await press(tab, "Remove it");
    await tab.clock.runFor(1000);
    assert.match(await text(tab, "#settings-microphone"), /Add the Quell microphone/);
    await press(tab, "Quit Quell");
    assert.equal(quits(), 1, "nothing would be lost, so it asks nothing");

    const cable = await open("platform=windows&microphone=missing&included=0");
    await press(cable, "Settings");
    await press(cable, "See what to do");
    assert.equal(await text(cable, "#live-notice h2"), CANT_PICK);
  },

  async "the cable that came along can be removed"({ open }) {
    const tab = await open("platform=windows");
    await press(tab, "Settings");
    assert.match(await text(tab, "#settings-microphone"), /VB-CABLE by VB-Audio \(www\.vb-cable\.com\).* It is donationware/);
    await press(tab, "Remove it");
    await tab.clock.runFor(1000);
    assert.match(await text(tab, "#settings-microphone"), /Add the microphone/);
    const other = await open("platform=windows&included=0");
    await press(other, "Settings");
    assert.match(await text(other, "#settings-microphone"), /run its setup once more/);
  },

  async "a refused setting is undone"({ open }) {
    const tab = await open("refuse=set_setting");
    await press(tab, "Settings");
    await tab.click("[name=autostart]");
    assert.equal(await text(tab, "#refusal"), "The system refused.");
    assert.equal(await tab.isChecked("[name=autostart]"), false);
    await tab.click("[name=theme][value=dark]");
    assert.equal(await tab.isChecked("[name=theme][value=system]"), true);
    await tab.click("[name=model][value=statistical]");
    assert.equal(await text(tab, "#refusal"), "", "what goes well takes the sentence away");
  },

  async "nobody is cut off in a call"({ open }) {
    const tab = await open("microphone=outdated&call=1");
    await press(tab, "Settings");
    assert.match(await text(tab, "#settings-microphone"), /You can renew or remove it after your call\.$/);
  },

  async "when Quell listens"({ open }) {
    const tab = await open("");
    const said = () => text(tab, "#about-listening");
    await press(tab, "Settings");
    assert.equal(await said(), "Quell listens only while an app uses its microphone or while this window is open.");
    await tab.evaluate(() => {
      engine.state.live.output = "out-2";
      engine.tell();
    });
    assert.equal(await said(), "Quell listens as long as it is on, because the clean sound goes to Jabra Evolve2 65.");
  },
};
