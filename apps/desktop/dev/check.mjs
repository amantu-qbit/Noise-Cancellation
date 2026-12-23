// Checks what must never break: node check.mjs [chromium|webkit|firefox] [part of the name of a case]

import assert from "node:assert/strict";
import { DEFAULT } from "./cases/common.mjs";
import files from "./cases/files.mjs";
import first from "./cases/first.mjs";
import live from "./cases/live.mjs";
import pages from "./cases/pages.mjs";
import pictures from "./cases/pictures.mjs";
import settings from "./cases/settings.mjs";
import trial from "./cases/trial.mjs";
import whole from "./cases/whole.mjs";
import { browsers, openWindow, serve } from "./window.mjs";

const AT_ONCE = 5; // cases that run side by side

const [engine = "chromium", part = ""] = process.argv.slice(2);
const { address, close } = await serve();
const browser = await browsers[engine].launch();
const cases = { ...live, ...trial, ...files, ...settings, ...first, ...whole, ...pictures, ...pages };
const waiting = Object.entries(cases).filter(([name]) => name.includes(part));
const count = waiting.length;
let failed = 0;

async function run([name, check]) {
  const tabs = [];
  const errors = [];
  /** Without motion, unless it is asked for: most of the time goes into the moving pictures. */
  const open = async (query, { width, height, ...options } = DEFAULT) => {
    const tab = await openWindow(browser, address, query, { viewport: { width, height }, reducedMotion: "reduce", ...options });
    tabs.push(tab);
    tab.setDefaultTimeout(5000);
    tab.on("pageerror", ({ message }) => errors.push(message));
    tab.on("console", (message) => ["error", "warning"].includes(message.type()) && errors.push(message.text()));
    return tab;
  };
  try {
    await check({ open });
    assert.deepEqual(errors, []);
  } catch (error) {
    failed++;
    console.error(`FAILED ${name}\n${error.message.replace(/^/gm, "    ")}`);
  } finally {
    await Promise.all(tabs.map((tab) => tab.close()));
  }
}

await Promise.all(Array.from({ length: AT_ONCE }, async () => {
  while (waiting.length) await run(waiting.shift());
}));
await browser.close();
close();
console.log(failed ? `${failed} of ${count} cases failed in ${engine}` : `${count} cases passed in ${engine}`);
process.exitCode = failed ? 1 : 0;
