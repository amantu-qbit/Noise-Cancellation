// Takes the pictures for the README, each in both themes: node shots.mjs FOLDER [name ...]

import { mkdir } from "node:fs/promises";
import { join } from "node:path";
import { browsers, openWindow, serve } from "./window.mjs";

const DEFAULT = { width: 960, height: 660 };
const WIDE = { width: 1600, height: 1000 };
const TALKING = 17500; // milliseconds after which a voice stands on both sides of the threshold
// The system puts a frame around its windows. Without one, a white window has no end on a white page.
const FRAME = "body::after { content: ''; position: fixed; inset: 0; border: 1px solid var(--line); }";

// name: [address, size, what to do]
const SCENES = {
  live: ["on=1", DEFAULT, (tab) => tab.clock.runFor(TALKING)],
  "live-wide": ["on=1", WIDE, (tab) => tab.clock.runFor(TALKING)],
  "trial-before": ["trial=1", DEFAULT, (tab) => compare(tab, "Before")],
  "trial-after": ["trial=1", DEFAULT, (tab) => compare(tab, "After")],
  files: ["files=1", DEFAULT, (tab) => press(tab, "Files")],
  settings: ["", DEFAULT, (tab) => press(tab, "Settings")],
  "first-macos": ["first=1&on=1&microphone=missing", DEFAULT, second],
  "first-every": ["first=1&on=1", DEFAULT, third],
  "first-windows": ["first=1&on=1&microphone=missing&platform=windows", DEFAULT, second],
};

const press = (tab, name) => tab.getByRole("button", { name, exact: true }).click();

async function compare(tab, side) {
  await press(tab, "Hear the difference");
  await press(tab, "Play");
  await tab.locator("#trial-side").getByText(side).click();
  await tab.clock.runFor(2600);
}

/** The second station of the first run. */
async function second(tab) {
  await tab.clock.runFor(TALKING);
  await press(tab, "Next");
}

/** The last one, when nothing is left to do. */
async function third(tab) {
  await second(tab);
  await press(tab, "Next");
}

const [folder, ...wanted] = process.argv.slice(2);
if (!folder) throw new Error("Where to? node shots.mjs FOLDER [name ...]");
await mkdir(folder, { recursive: true });
const { address, close } = await serve();
const browser = await browsers.chromium.launch();

async function shoot(name, theme) {
  const [query, viewport, act] = SCENES[name];
  const tab = await openWindow(browser, address, `${query}&theme=${theme}`, { viewport, deviceScaleFactor: 2 });
  await act(tab);
  await tab.mouse.move(0, 0);
  await tab.waitForTimeout(600); // what the style sheet moves keeps the real time
  await tab.screenshot({ path: join(folder, `${name}-${theme}.png`), style: FRAME });
  await tab.close();
}

for (const name of wanted.length ? wanted : Object.keys(SCENES)) {
  await Promise.all([shoot(name, "light"), shoot(name, "dark")]);
  console.log(name);
}
await browser.close();
close();
