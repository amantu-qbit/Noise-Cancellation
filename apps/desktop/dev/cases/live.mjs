// The page the window opens with.

import assert from "node:assert/strict";
import { CANT_PICK, EXCLUSIVE, focused, isOn, plain, press, pressAt, text } from "./common.mjs";

const HEARS = "Your microphone hears your voice, and a lot of noise";
const EVERY = "Use Quell in every app If an app uses another one, pick this one there";
const CALL = `Microphone of every app Quell Microphone ${EVERY} Copy the name Where?`;
const CABLE = `Microphone of every app CABLE Output (VB-Audio Virtual Cable) ${EVERY} Copy the name Where?`;
const byHand = (hint) => `In your call app, pick Quell Microphone Use Quell in every app ${hint} Copy the name Where?`;
const SILENT = "The Quell microphone is silent now Use Quell in every app";

// What the page says and offers: address, and what is different from Quell that is off, or on.
const OFF = { title: "Quell is off", sign: "off", heard: "", sent: "", lettering: "not listening", notice: "", offers: "", call: CALL };
const ON = { ...OFF, title: "Quell is on", sign: "on", heard: HEARS, sent: "Others hear your voice", lettering: "" };
const BROKEN = { ...ON, title: "Quell can’t hear you", sign: "trouble", heard: "", sent: "Others hear nothing at the moment" };
const UNHEARD = { ...ON, title: "Quell isn’t heard", sign: "trouble", sent: "Others hear nothing yet", call: "" };
const LIVE = {
  "": OFF,
  "call=1": { ...OFF, sent: "Others hear the noise, too", lettering: "letting it through", call: `${CALL} In use now` },
  "on=1": ON,
  "on=1&call=1": { ...ON, call: `${CALL} In use now` },
  "on=1&watched=0": { ...ON, heard: "Your microphone is ready for your next call", sent: "" },
  "on=1&sound=muted": { ...ON, heard: "Your microphone hears nothing. Is it muted?", sent: "Others hear silence" },
  "on=1&sound=quiet": { ...ON, heard: "Your microphone hears a quiet room", sent: "Others hear silence" },
  "on=1&sound=noise": { ...ON, heard: "Your microphone hears only noise", sent: "Others hear silence" },
  "on=1&error=asking": { ...BROKEN, title: "Almost there", sign: "on", notice: "macOS is asking whether Quell may use the microphone." },
  "on=1&error=permission": { ...BROKEN, notice: "Quell is not allowed to use the microphone.", offers: "Open the settings" },
  "on=1&error=no_microphone": { ...BROKEN, notice: "No microphone is connected.", offers: "Open the sound settings" },
  "on=1&error=microphone_lost": { ...BROKEN, notice: "The microphone “Jabra Evolve2 65” was disconnected." },
  "on=1&error=busy": { ...BROKEN, notice: EXCLUSIVE, offers: "Try again" },
  "on=1&error=other": { ...BROKEN, title: "Quell has stopped", notice: "The device does not answer.", offers: "Try again Get help" },
  "on=1&error=no_output": {
    ...UNHEARD, sent: "What comes out nothing at the moment", call: `${SILENT} Not while the clean sound goes somewhere else`, notice: "The output “Jabra Evolve2 65” was disconnected.",
  },
  "call=1&error=busy": { ...OFF, sign: "trouble", sent: "Others hear nothing at the moment", lettering: "", notice: EXCLUSIVE, call: `${CALL} In use now` },
  "every=0": { ...OFF, call: byHand("Then you don’t have to pick it") },
  "microphone=missing": { ...OFF, lettering: "", notice: CANT_PICK, offers: "Add the Quell microphone", call: "" },
  "on=1&microphone=missing": { ...UNHEARD, notice: CANT_PICK, offers: "Add the Quell microphone" },
  "on=1&microphone=missing&platform=windows": { ...UNHEARD, notice: CANT_PICK, offers: "Add the microphone About VB-CABLE" },
  "on=1&microphone=missing&platform=windows&included=0": { ...UNHEARD, notice: CANT_PICK, offers: "Open VB-Audio’s page" },
  "on=1&microphone=missing&platform=linux": { ...UNHEARD, notice: "The Quell microphone is not there", offers: "Try again" },
  "on=1&microphone=installing": { ...UNHEARD, title: "Almost there", sign: "on", notice: "Adding the Quell microphone" },
  "on=1&microphone=needs_restart": { ...UNHEARD, notice: "Restart the computer once" },
  "on=1&microphone=refused": { ...UNHEARD, notice: "macOS does not load the Quell microphone", offers: "Try once more Remove it" },
  "on=1&microphone=outdated": { ...ON, call: `${CALL} There is a newer one. Renew it The sound of your Mac stops for a moment.` },
  "on=1&call=1&microphone=outdated": { ...ON, call: `${CALL} In use now There is a newer one. Renew it after your call.` },
  "on=1&microphone=plays_system&platform=windows": {
    ...ON, sign: "trouble", notice: "Your call hears what this computer plays", offers: "Open the sound settings", call: CABLE,
  },
};

/** All that is said on the page. */
async function look(tab) {
  const PARTS = { title: "h1", heard: "#live-heard", sent: "#live-sent", lettering: ".lettering", notice: ".notice h2", offers: ".notice .actions", call: "#call" };
  const said = Object.entries(PARTS).map(async ([part, selector]) => {
    const words = await tab.locator(`#live ${selector}:visible`).allInnerTexts();
    return [part, plain(words.join(" "))];
  });
  return { ...Object.fromEntries(await Promise.all(said)), sign: await tab.getAttribute("#sign", "data-is") };
}

const cases = {
  async "a word is chosen by a press on it"({ open }) {
    const tab = await open("");
    for (const [at, on] of [[0.75, true], [0.75, true], [0.25, false], [0.25, false]]) {
      await pressAt(tab, "#power", at);
      await tab.clock.runFor(500);
      assert.equal(await isOn(tab, "#power"), on);
    }
  },

  async "keys flip a switch between words"({ open }) {
    const tab = await open("");
    await tab.focus("#power");
    for (const [key, on] of [["Space", true], ["Space", false], ["Enter", true]]) {
      await tab.keyboard.press(key);
      await tab.clock.runFor(500);
      assert.equal(await isOn(tab, "#power"), on);
    }
  },

  async "news is read aloud"({ open }) {
    const tab = await open("");
    const said = () => text(tab, "#spoken");
    await pressAt(tab, "#power", 0.75);
    await tab.clock.runFor(200);
    assert.equal(await said(), "Quell is on.");
    await tab.evaluate(() => {
      engine.state.devices.inputs = [];
      engine.tell();
    });
    await tab.clock.runFor(200);
    assert.equal(await said(), "Quell can’t hear you. No microphone is connected.");
    await press(tab, "Copy the name");
    await tab.clock.runFor(200);
    assert.equal(await said(), "Copied");
  },

  async "a menu that may be open stays as it is"({ open }) {
    const tab = await open("");
    const count = () => tab.locator("#input option").count();
    const unplug = () => tab.evaluate(() => (engine.state.devices.inputs.pop(), engine.tell()));
    assert.equal(await count(), 4);
    await unplug();
    assert.equal(await count(), 3);
    await tab.focus("#input");
    await unplug();
    assert.equal(await count(), 3, "or the next one would move under the pointer");
    await tab.keyboard.press("Shift");
    assert.equal(await count(), 2, "with the next press it is filled anew");
  },

  async "a refused call is shown and undone"({ open }) {
    const REFUSED = {
      set_live: [(tab) => pressAt(tab, "#power", 0.2), (tab) => isOn(tab, "#power"), true],
      choose_input: [(tab) => tab.selectOption("#input", "in-2"), (tab) => tab.inputValue("#input"), ""],
      choose_output: [(tab) => tab.selectOption("#output", "out-2"), (tab) => tab.inputValue("#output"), ""],
      set_echo: [(tab) => tab.click("#echo"), (tab) => tab.isChecked("#echo"), true],
      set_voice: [(tab) => tab.click("#voice"), (tab) => tab.isChecked("#voice"), true],
      set_only_mine: [(tab) => tab.click("#only-mine"), (tab) => tab.isChecked("#only-mine"), false],
      set_every_app: [(tab) => tab.click("#every"), (tab) => tab.isChecked("#every"), true],
      set_listening: [(tab) => tab.click("#listening"), (tab) => tab.isChecked("#listening"), false],
      set_limit: [(tab) => tab.press("#staff [role=slider]", "PageDown"), (tab) => tab.getAttribute("#staff [role=slider]", "aria-valuenow"), "60"],
    };
    for (const [name, [act, read, before]] of Object.entries(REFUSED)) {
      const tab = await open(`on=1&refuse=${name}`);
      await tab.clock.runFor(1000);
      await act(tab);
      await tab.clock.runFor(100);
      assert.equal(await text(tab, "#refusal"), "The system refused.", name);
      assert.equal(await read(tab), before, name);
    }
  },

  async "a choice outlasts the states that do not know of it"({ open }) {
    const tab = await open("on=1&lag=60");
    await tab.clock.runFor(500);
    const slider = tab.locator("#staff [role=slider]");
    await slider.focus();
    const amounts = [];
    for (let i = 0; i < 15; i++) {
      await tab.keyboard.down("ArrowDown"); // held down
      await tab.clock.runFor(33);
      amounts.push(Number(await slider.getAttribute("aria-valuenow")));
    }
    assert.deepEqual(amounts, amounts.map((_, i) => 57 - 3 * i));
    await tab.click("#echo");
    for (let i = 0; i < 20; i++) {
      await tab.clock.runFor(16);
      assert.equal(await tab.isChecked("#echo"), false);
    }
    await tab.clock.runFor(2000);
    assert.equal(await slider.getAttribute("aria-valuenow"), "15");
    assert.deepEqual(await tab.evaluate(() => [engine.state.live.limit_db, engine.state.live.echo]), [15, false]);
  },

  async "the amount is set by mouse and by keys"({ open }) {
    const tab = await open("on=1");
    const slider = tab.locator("#staff [role=slider]");
    const amount = async () => Number(await slider.getAttribute("aria-valuenow"));
    await slider.press("Home");
    assert.equal(await slider.getAttribute("aria-valuetext"), "Leave most of the room. The room stays, a touch quieter.");
    assert.match(await text(tab, "#staff p"), /The room stays, a touch quieter\./);
    await tab.clock.runFor(5000);
    assert.equal(await text(tab, "#staff p"), "Leave most of the room");
    const { x, y, width, height } = await tab.locator("#staff").boundingBox();
    await tab.mouse.click(x + width / 2, y + 2);
    assert.equal(await amount(), 60);
    // Drag the mark half of the way down.
    const mark = await slider.boundingBox();
    await tab.mouse.move(mark.x + mark.width / 2, mark.y + mark.height / 2);
    await tab.mouse.down();
    await tab.mouse.move(x + width / 2, y + height / 4, { steps: 4 });
    await tab.clock.runFor(50);
    const above = await amount();
    await tab.mouse.move(x + width / 2, y + height / 2, { steps: 4 });
    await tab.clock.runFor(50);
    await tab.mouse.up();
    await tab.clock.runFor(1500);
    assert.ok(above > 40 && above < 58, `on the way it was ${above}`);
    assert.equal(await amount(), 33);
    assert.equal(await tab.evaluate(() => engine.state.live.limit_db), 33);
  },

  async "echo that can't be taken out leaves a hint"({ open }) {
    const tab = await open("on=1&echo=deaf");
    const hint = () => text(tab, "#echo-hint");
    await tab.clock.runFor(4000);
    assert.equal(await hint(), "Can’t hear the loudspeakers just now");
    await tab.click("#echo");
    await tab.click("#echo");
    await tab.clock.runFor(1000);
    assert.equal(await hint(), "So that others don’t hear themselves", "it takes a moment to find them");
    await tab.clock.runFor(3000);
    assert.equal(await hint(), "Can’t hear the loudspeakers just now");
  },

  async "why not every app uses Quell"({ open }) {
    const call = (tab) => text(tab, "#call");
    const refused = await open("every=refused");
    await refused.clock.runFor(3000);
    assert.equal(await call(refused), byHand("This takes a moment"));
    await refused.clock.runFor(3000);
    assert.equal(await call(refused), byHand("Your system doesn’t allow it. Pick it in your app yourself."));

    // Off by hand, on again, and then taken by somebody else.
    const taken = await open("every=taken");
    await taken.click("#every");
    assert.equal(await call(taken), byHand("Then you don’t have to pick it"));
    await taken.click("#every");
    assert.equal(await call(taken), CALL);
    await taken.clock.runFor(4500);
    assert.equal(await call(taken), byHand("Another microphone was chosen for all apps, so Quell has stepped back"));
    assert.equal(await text(taken, "#spoken"), "Another microphone was chosen for all apps, so Quell has stepped back");
    assert.equal(await taken.isChecked("#every"), false);

    // Without sound the apps get their usual microphone back.
    for (const [query, title, hint] of [
      ["on=1&error=busy", "Quell can’t hear you", "Until Quell hears you, your apps use your own microphone"],
      ["error=no_microphone", "Quell is off", "As soon as a microphone is connected"],
    ]) {
      const tab = await open(query);
      await tab.clock.runFor(4000);
      assert.equal(await call(tab), `${SILENT} ${hint}`);
      assert.equal(await text(tab, "#live h1"), title);
      assert.equal(await tab.getAttribute("#sign", "data-is"), "trouble");
      assert.equal(await text(tab, "#live-sent"), "Others hear you without Quell");
      assert.match(await text(tab, "#live-notice"), /, and Quell goes on by itself\./);
    }
  },

  async "a voice that is made louder is not taken for noise"({ open }) {
    const tab = await open("on=1");
    for (let second = 0; second < 25; second++) {
      await tab.clock.runFor(1000);
      assert.doesNotMatch(await text(tab, "#live-sent"), /noise/, `after ${second} seconds more`);
    }
  },

  async "the voice is made better only if somebody wants that"({ open }) {
    const tab = await open("on=1&lag=60");
    assert.equal(await tab.isChecked("#voice"), true);
    await tab.click("#voice");
    await tab.clock.runFor(1500);
    assert.equal(await tab.isChecked("#voice"), false);
    assert.equal(await tab.evaluate(() => engine.state.live.voice), false);
  },

  async "where to pick the microphone"({ open }) {
    const tab = await open("");
    await press(tab, "Copy the name");
    await tab.evaluate(() => document.body.append(Object.assign(document.createElement("textarea"), { id: "paste" })));
    await tab.press("#paste", "ControlOrMeta+V");
    assert.equal(await tab.inputValue("#paste"), "Quell Microphone");
    await press(tab, "Where?");
    assert.equal(await text(tab, "#where-title"), "In your call app, pick Quell Microphone");
    assert.match(await text(tab, "#where-every"), /^Apps that are set to Default use Quell by themselves\./);
    assert.equal(await tab.locator("#where tbody tr").count(), 7, "six apps, and any other");
    const { y } = await tab.locator("#where").boundingBox();
    const header = await tab.locator("#live header").boundingBox();
    assert.ok(y > header.y + header.height, "the sheet leaves in sight how things are");
    await tab.keyboard.press("Escape");
    assert.equal(await focused(tab), "call-where");
    await press(tab, "Where?");
    await press(tab, "Done");
    assert.equal(await focused(tab), "call-where");
    await tab.click("#every");
    await press(tab, "Where?");
    assert.equal(await tab.isVisible("#where-every"), false);
  },

  async "a call that hears nothing"({ open }) {
    const tab = await open("on=1&call=1&platform=windows&lag=100");
    await tab.clock.runFor(1000);
    await tab.selectOption("#output", "out-1");
    const words = "Your call hears nothing The clean sound goes to Speakers (Realtek Audio), not to your call app. Send it to your call app";
    assert.equal(await text(tab, "#live-notice"), words, "before the engine has answered");
    await tab.clock.runFor(200);
    assert.equal(await text(tab, "#live-notice"), words);
    assert.equal(await tab.getAttribute("#sign", "data-is"), "trouble");
    assert.equal(await text(tab, "#live-sent"), "Others hear nothing at the moment");
    assert.match(await text(tab, "#output-hint"), /even while the window is closed/);
    await press(tab, "Send it to your call app");
    await tab.clock.runFor(200);
    assert.equal(await tab.isVisible("#live-notice"), false);
    assert.equal(await tab.getAttribute("#sign", "data-is"), "on");
    assert.equal(await tab.isVisible("#output-hint"), false);
  },

  async "the Quell microphone is added on a Mac"({ open }) {
    const tab = await open("on=1&microphone=missing");
    await press(tab, "Add the Quell microphone");
    assert.match(await text(tab, "#live-notice"), /^Adding the Quell microphone .* Your Mac asks for your password\.$/);
    await tab.clock.runFor(3000);
    assert.equal(await tab.isVisible("#live-notice"), false);
    assert.equal(await text(tab, "#live h1"), "Quell is on");

    const without = await open("on=1&microphone=missing&install=fails");
    await press(without, "Add the Quell microphone");
    await without.clock.runFor(3000);
    assert.equal(await text(without, "#refusal"), "The password of an administrator is needed once.");
    assert.equal(await text(without, "#live-notice h2"), CANT_PICK);

    const linux = await open("platform=linux&microphone=missing");
    await press(linux, "Try again");
    assert.equal(await text(linux, "#live-notice"), "Adding the Quell microphone This takes a few seconds.");
  },

  async "the cable is found when somebody comes back"({ open }) {
    const missing = await open("platform=windows&microphone=missing&included=0&install=fails");
    const found = await open("platform=windows&microphone=missing&included=0");
    for (const tab of [missing, found]) {
      await press(tab, "Open VB-Audio’s page");
      await tab.evaluate(() => dispatchEvent(new Event("focus")));
      await tab.clock.runFor(500);
    }
    assert.match(await text(missing, "#live-notice"), /It is not there yet\./);
    assert.equal(await found.isVisible("#live-notice"), false);
  },

  async "a microphone that is gone keeps its name"({ open }) {
    const tab = await open("on=1&error=microphone_lost");
    assert.equal(await text(tab, ".pick:has(#input) span"), "Jabra Evolve2 65, not connected");
    await tab.selectOption("#input", "in-3");
    await tab.clock.runFor(1000);
    assert.equal(await text(tab, ".pick:has(#input) span"), "Shure MV7");
    assert.equal(await text(tab, "#live h1"), "Quell is on");
  },

  async "a cable driver takes the place of the Quell microphone"({ open }) {
    const tab = await open("on=1&microphone=refused");
    await tab.selectOption("#output", "out-3");
    await tab.clock.runFor(1000);
    assert.equal(await text(tab, "#call-name"), "BlackHole 2ch");
    assert.equal(await tab.isVisible("#live-notice"), false);
  },

  async "nothing is said before the devices are known"({ open }) {
    const tab = await open("on=1&slow=1");
    await tab.clock.runFor(1000);
    assert.equal(await tab.isVisible("#live-notice"), false);
    assert.equal(await text(tab, ".pick:has(#input) span"), "Looking for it");
    assert.equal(await tab.getAttribute("#sign", "data-is"), "on");
    await press(tab, "Settings");
    assert.equal(await text(tab, "#settings-microphone"), "Looking for your devices This takes a moment.");

    // On a computer without any, no more news comes.
    const none = await open("platform=windows&microphone=missing");
    await none.evaluate(() => {
      engine.state.devices = { inputs: [], outputs: [] };
      engine.tell();
    });
    assert.equal(await none.isVisible("#live-notice"), false);
    await none.clock.runFor(5000);
    assert.equal(await text(none, "#live-notice h2"), CANT_PICK);
  },
};

for (const [query, expected] of Object.entries(LIVE)) {
  cases[`live: ${query || "off"}`] = async ({ open }) => {
    const tab = await open(query);
    await tab.clock.runFor(query.includes("sound") ? 5000 : 1500);
    assert.deepEqual(await look(tab), expected);
  };
}

export default cases;
