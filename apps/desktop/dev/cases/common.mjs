// What the cases have in common.

import assert from "node:assert/strict";

export const DEFAULT = { width: 960, height: 660 };
export const MOVING = { ...DEFAULT, reducedMotion: "no-preference" };
export const SMALLEST = { width: 640, height: 480 };
export const ENLARGED = { width: 480, height: 330 }; // what large text leaves of the smallest window
export const SIZES = [{ width: 1600, height: 1000 }, DEFAULT, SMALLEST, ENLARGED];

export const EXCLUSIVE = "Another app is using this microphone exclusively.";
export const CANT_PICK = "Your call can’t pick Quell yet";
export const LONG = "Microphone Array (Intel® Smart Sound Technology for Digital Microphones)"; // as many laptops have it

/** Names hold together by signs that nobody sees. */
export const plain = (words) => words.replaceAll("\u2060", "").replace(/\s+/g, " ").trim();
export const text = async (tab, selector) => plain(await tab.locator(selector).innerText());
export const button = (tab, name) => tab.getByRole("button", { name, exact: true });
export const press = (tab, name) => button(tab, name).click();
export const isOn = async (tab, selector) => (await tab.getAttribute(selector, "aria-checked")) === "true";
export const focused = (tab) => tab.evaluate(() => document.activeElement.id || document.activeElement.textContent);

/** Press a control at a share of its width. */
export async function pressAt(tab, selector, share) {
  const { width, height } = await tab.locator(selector).boundingBox();
  await tab.locator(selector).click({ position: { x: width * share, y: height / 2 } });
}

/** Wait for something that takes real time. */
export async function until(what, holds) {
  for (const end = Date.now() + 5000; Date.now() < end; await new Promise((go) => setTimeout(go, 20))) {
    if (await holds()) return;
  }
  assert.fail(`${what} does not come`);
}

/** Hold files over the window ("dragenter"), or let them go ("drop"). */
export const drag = (tab, type) =>
  tab.evaluate((name) => {
    dispatchEvent(Object.assign(new Event(name, { cancelable: true }), { dataTransfer: { files: [{ name: "call.wav" }] } }));
  }, type);

/** How many times the app was told to quit. */
export function countQuits(tab) {
  let quits = 0;
  tab.on("console", (message) => (quits += message.text() === "would quit"));
  return () => quits;
}
