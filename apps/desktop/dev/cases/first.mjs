// The first run.

import assert from "node:assert/strict";
import { CANT_PICK, SMALLEST, button, drag, focused, press, pressAt, text } from "./common.mjs";

const isDone = (tab) => tab.getAttribute("#first", "data-done");
const isRemembered = (tab) => tab.evaluate(() => engine.state.settings.first_run_done);

export default {
  async "the first run on a Mac"({ open }) {
    const tab = await open("first=1&microphone=missing&call=later");
    assert.equal(await tab.isVisible("#pages"), false);
    assert.equal(await text(tab, "h1:visible"), "May Quell listen?");
    assert.equal(await tab.evaluate(() => engine.state.live.on), false, "it asks first");
    await press(tab, "Let Quell listen");
    assert.equal(await focused(tab), "first-title");
    await tab.clock.runFor(3000);
    assert.equal(await tab.isVisible("#first-notice"), false, "a microphone that is still to come is no trouble yet");
    assert.equal(await text(tab, "#first-note"), "Quell hears you");
    assert.equal(await isDone(tab), "true");
    await press(tab, "Next");
    assert.equal(await text(tab, "h1:visible"), "A microphone for your call app");
    await press(tab, "Add the Quell microphone");
    await tab.clock.runFor(3000);
    await press(tab, "Next");
    assert.equal(await text(tab, "h1:visible"), "It works");
    assert.equal(await text(tab, "#first-note"), "Your call hears you, without the noise. You can close this window now. Quell stays in the menu bar.");
    assert.equal(await isDone(tab), "true");
    assert.equal(await tab.isVisible("#first-notice"), false, "there is nothing left to do");
    await press(tab, "Done");
    assert.equal(await text(tab, "#live h1"), "Quell is on");
    assert.equal(await tab.isVisible("#pages"), true);
    assert.equal(await isRemembered(tab), true);
  },

  async "the first run on Windows"({ open }) {
    const tab = await open("first=1&platform=windows&microphone=missing");
    await press(tab, "Later");
    assert.match(await text(tab, "#first-notice"), /VB-CABLE by VB-Audio \(www\.vb-cable\.com\) is donationware/);
    await press(tab, "Add the microphone");
    assert.match(await text(tab, "#first-notice"), /Say yes when Windows asks\./);
    await tab.clock.runFor(3000);
    await press(tab, "Next");
    assert.equal(await text(tab, "h1:visible"), "Every app uses Quell now");
  },

  async "the first run on Windows without the setup of the cable"({ open }) {
    const tab = await open("first=1&platform=windows&microphone=missing&included=0");
    await press(tab, "Later");
    assert.equal(await tab.locator("#first-notice li").count(), 3);
    assert.match(await text(tab, "#first-notice"), /VB-CABLE by VB-Audio \(www\.vb-cable\.com\) is donationware/);
    await press(tab, "Later");
    assert.equal(await text(tab, "#first-notice h2"), CANT_PICK, "it can't be picked before");
    await press(tab, "Back");
    await press(tab, "Open VB-Audio’s page");
    await tab.evaluate(() => dispatchEvent(new Event("focus")));
    await tab.clock.runFor(500);
    await press(tab, "Next");
    assert.equal(await text(tab, "h1:visible"), "Every app uses Quell now");
    assert.match(await text(tab, "#first-notice"), /pick Default or CABLE Output \(VB-Audio Virtual Cable\)\. Copy the name$/);
    assert.equal(await isDone(tab), "true");
    assert.equal(await tab.locator("#first-apps tbody tr").count(), 7);
  },

  async "the first run on Linux"({ open }) {
    const tab = await open("first=1&platform=linux&error=permission");
    assert.equal(await tab.locator("#first header li:visible").count(), 2);
    await press(tab, "Let Quell listen");
    await tab.clock.runFor(1000);
    assert.match(await text(tab, "#first-notice"), /not allowed/);
    await press(tab, "Later");
    assert.equal(await text(tab, "#first-title"), "Every app uses Quell now");
    await press(tab, "Back");
    assert.equal(await focused(tab), "first-title");
    await press(tab, "Skip");
    assert.equal(await text(tab, "#live h1"), "Quell can’t hear you");
  },

  async "the first run when Quell can't be everywhere"({ open }) {
    const tab = await open("first=1&platform=linux&every=refused");
    assert.match(await text(tab, "#first-note"), /adapts to your voice and your microphone/);
    await press(tab, "Let Quell listen");
    await tab.clock.runFor(3000);
    await press(tab, "Next");
    assert.equal(await text(tab, "#first-title"), "Pick it in your call app");
    assert.match(await text(tab, "#first-notice"), /^Quell Microphone Choose this microphone in the settings of your call app\./);
    assert.equal(await isDone(tab), "false");
  },

  async "nobody is taken to have said yes"({ open }) {
    const tab = await open("first=1");
    await press(tab, "Skip");
    assert.equal(await text(tab, "#live h1"), "Quell is off");
    assert.equal(await isRemembered(tab), false, "or Quell would listen after the next start");
    await press(tab, "Files");
    await press(tab, "Live, Quell is off");
    assert.equal(await text(tab, "#live h1"), "Quell is off", "for now it stays away");
    await pressAt(tab, "#power", 0.75);
    await tab.clock.runFor(100);
    assert.equal(await isRemembered(tab), true);
  },

  async "another microphone has to prove itself"({ open }) {
    const tab = await open("first=1&on=1");
    await tab.clock.runFor(3000);
    assert.equal(await text(tab, "#first-note"), "Quell hears you");
    await tab.click("#first-microphones label:has-text('Shure MV7')");
    await tab.clock.runFor(100);
    assert.equal(await text(tab, "#first-note"), "Say something");
    assert.equal(await isDone(tab), "false");
    // The focus stays with it when another one is plugged in.
    await tab.evaluate(() => {
      engine.state.devices.inputs.unshift({ id: "in-9", name: "Webcam", default: false, kind: "usb" });
      engine.tell();
    });
    assert.equal(await tab.evaluate(() => document.activeElement.value), "in-3");
  },

  async "a call without Quell"({ open }) {
    const tab = await open("first=1&call=1&platform=linux");
    await press(tab, "Later");
    assert.equal(await text(tab, "h1:visible"), "Your call hears you");
    assert.equal(await text(tab, "#first-note"), "But it hears the noise, too, as long as Quell is off.");
    await press(tab, "Switch Quell on");
    await tab.clock.runFor(1000);
    assert.equal(await text(tab, "h1:visible"), "It works");
  },

  async "a refusal stays where it was"({ open }) {
    const tab = await open("first=1&microphone=missing&install=fails");
    await press(tab, "Later");
    await press(tab, "Add the Quell microphone");
    await tab.clock.runFor(3000);
    assert.equal(await text(tab, "#refusal"), "The password of an administrator is needed once.");
    await press(tab, "Later");
    assert.equal(await text(tab, "#refusal"), "");
  },

  async "files that are dropped during the first run"({ open }) {
    const tab = await open("first=1");
    await press(tab, "Later");
    await drag(tab, "dragenter");
    assert.equal(await tab.isVisible("#drop"), true);
    await drag(tab, "drop");
    assert.equal(await tab.isVisible("#drop"), false);
    assert.match(await text(tab, "#files-list"), /call\.wav/);
    await press(tab, "Live, Quell is off");
    assert.equal(await text(tab, "#first-title"), "A microphone for your call app", "the guide is still where it was");
  },

  async "a name that fills the window"({ open }) {
    const tab = await open("first=1&on=1", SMALLEST);
    await tab.clock.runFor(1000);
    await tab.evaluate(() => {
      engine.state.devices.inputs[1].name = "Microphone".repeat(10);
      engine.tell();
    });
    assert.ok(await button(tab, "Next").isVisible());
    assert.equal(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  },
};
