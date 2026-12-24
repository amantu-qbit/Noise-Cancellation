// What holds for every page at every size.

import assert from "node:assert/strict";
import { LONG, SIZES, press } from "./common.mjs";

/** What can be operated, with its place on the page. A choice inside of a label is as large as the label. */
const controls = (tab) =>
  tab.evaluate(() =>
    [...document.querySelectorAll("button, select, input, [role=slider]")]
      .filter((element) => element.checkVisibility() && !element.closest("[aria-disabled=true]"))
      .map((element) => {
        const { x, y, width, height } = (element.closest("label") ?? element).getBoundingClientRect();
        const name = element.getAttribute("aria-label") ?? [...(element.labels ?? [])].map((label) => label.innerText).join(" ");
        return { name: (name || element.innerText || "").trim(), id: element.id, x, y, width, height };
      }),
  );

/** Words that go on in the next line. */
function brokenWords() {
  const found = [];
  const texts = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  for (let node; (node = texts.nextNode()); ) {
    if (!node.parentElement.checkVisibility()) continue;
    for (const { 0: word, index } of node.data.matchAll(/\S+/g)) {
      const range = new Range();
      range.setStart(node, index);
      range.setEnd(node, index + word.length);
      const parts = [...range.getClientRects()];
      if (parts.length > 1 && parts.at(-1).top > parts[0].top + 5) found.push(word);
    }
  }
  return found;
}

const overlap = (a, b) => a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height;

/** Give the chosen microphone another name. */
function call(name) {
  engine.state.names.input = name;
  engine.tell();
}

const openTrial = (tab) => tab.click("#open-trial");

const PAGES = {
  live: ["on=1", null],
  "long names": ["on=1&platform=windows&error=microphone_lost", (tab) => tab.evaluate(call, LONG)],
  setup: ["on=1&platform=windows&microphone=missing", null],
  "a newer microphone": ["on=1&microphone=outdated", null],
  "another output": ["on=1&call=1", (tab) => tab.selectOption("#output", "out-1")],
  "a cable for every app": ["on=1&platform=windows&call=1", null],
  "without every app": ["platform=windows&every=refused", (tab) => tab.clock.runFor(6000)],
  "no sound for the apps": ["on=1&error=other", (tab) => tab.clock.runFor(4000)],
  trial: ["trial=1", openTrial],
  "trial before it": ["", openTrial],
  files: ["files=1", (tab) => press(tab, "Files")],
  "no files": ["", (tab) => press(tab, "Files")],
  settings: ["", (tab) => press(tab, "Settings")],
  "first run": ["first=1", null],
  "first run, the microphone": ["first=1", (tab) => press(tab, "Let Quell listen")],
  "first run, the cable": ["first=1&platform=windows&microphone=missing", (tab) => press(tab, "Later")],
  "first run, one app": ["first=1&platform=linux&every=0", (tab) => press(tab, "Later")],
  "first run, every app": ["first=1&platform=linux", (tab) => press(tab, "Later")],
};

const cases = {
  async "news never covers a control"({ open }) {
    for (const name of ["live", "trial", "files", "settings"]) {
      const [query, go] = PAGES[name];
      const tab = await open(query);
      await go?.(tab);
      await tab.evaluate((sentence) => (document.getElementById("refusal").textContent = sentence), `The microphone “${LONG}” was disconnected.`);
      for (const size of SIZES) {
        await tab.setViewportSize(size);
        const news = await tab.locator("#refusal").boundingBox();
        for (const control of await controls(tab)) assert.ok(!overlap(news, control), `${name}, ${size.width}: ${control.name}`);
      }
    }
  },

  async "the focus is seen wherever it goes"({ open }) {
    for (const name of ["live", "trial", "files"]) {
      const [query, go] = PAGES[name];
      const tab = await open(query);
      await go?.(tab);
      const goOn = () => tab.keyboard.press("Tab");
      const stop = () => tab.evaluate(() => document.activeElement !== document.body && (document.activeElement.ariaLabel ?? (document.activeElement.id || document.activeElement.textContent)));
      await tab.evaluate(() => document.activeElement.blur());
      const without = await tab.screenshot();
      await goOn();
      for (let at; (at = await stop()); await goOn()) {
        assert.ok(!without.equals(await tab.screenshot()), `${name}: ${at}`);
      }
    }
  },

  async "the horizon stays where it is"({ open }) {
    const tab = await open("on=1");
    const horizon = () => tab.evaluate(() => document.querySelector(".page:not([hidden]) header").getBoundingClientRect().bottom);
    const y = await horizon();
    await tab.evaluate(() => {
      engine.state.devices.inputs = [];
      engine.tell();
    });
    assert.equal(await tab.getAttribute("#sign", "data-is"), "trouble");
    assert.equal(await horizon(), y, "with a title of two lines");
    for (const page of ["Files", "Settings"]) {
      await press(tab, page);
      assert.equal(await horizon(), y, page);
    }
  },
};

function whoIsTooWide() {
  const name = (one) => `${one.tagName} ${one.id || one.className?.baseVal || one.className}`;
  const all = [...document.querySelectorAll("body *")];
  const boxes = all.filter((one) => one.getBoundingClientRect().right > innerWidth).map(name);
  const inside = all.filter((one) => one.scrollWidth > one.clientWidth && one.clientWidth > 0);
  const contents = inside.map((one) => `${name(one)} holds ${one.scrollWidth} in ${one.clientWidth}`);
  return [...boxes, ...contents].join("; ");
}

for (const [name, [query, go]] of Object.entries(PAGES)) {
  cases[`page: ${name}`] = async ({ open }) => {
    const tab = await open(query);
    await go?.(tab);
    for (const size of SIZES) {
      await tab.setViewportSize(size);
      const measure = () => tab.evaluate(() => document.documentElement.scrollWidth - innerWidth);
      let beyond = await measure();
      // What is painted follows a moment later.
      for (let tries = 0; beyond > 0 && tries < 20; tries++) {
        await tab.waitForTimeout(50);
        beyond = await measure();
      }
      assert.ok(beyond <= 0, `${size.width}: ${beyond} px too wide, by ${await tab.evaluate(whoIsTooWide)}`);
      assert.deepEqual(await tab.evaluate(brokenWords), [], `${size.width}: words are broken`);
      const all = await controls(tab);
      for (const control of all) {
        assert.ok(control.name, `${control.id} has no name`);
        assert.ok(control.height >= 27.9, `${control.name} is ${control.height} px high`);
        assert.ok(control.x >= 0 && control.x + control.width <= size.width, `${size.width}: ${control.name} is cut off`);
      }
      for (const [at, one] of all.entries()) {
        for (const other of all.slice(at + 1)) assert.ok(!overlap(one, other), `${size.width}: ${one.name} lies on ${other.name}`);
      }
      const words = await tab.evaluate(() => [document.body.innerText, ...[...document.querySelectorAll("[aria-label]")].map((element) => element.ariaLabel)].join(" "));
      assert.doesNotMatch(words, /!|\bdB\b|\b(water|lake|staff|virtual device)\b/i);
    }
  };
}

export default cases;
