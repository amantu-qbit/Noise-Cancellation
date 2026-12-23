// Makes every icon of the app from the drawings in this folder: node make.mjs

import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";

const { chromium } = createRequire(import.meta.url)("playwright");
const here = (name) => new URL(name, import.meta.url);
const save = (name, bytes) => writeFileSync(here(name), bytes);

const browser = await chromium.launch();
const tab = await browser.newPage();

/** An image as a PNG of `size` by `size` pixels. */
async function shoot(image, size, style = "") {
  await tab.setViewportSize({ width: size, height: size });
  await tab.setContent(`<img src="data:${image}" decoding="sync" style="position:fixed;inset:0;width:100%;${style}">`);
  return tab.screenshot({ omitBackground: true });
}

/**
 * A drawing, or the named view of it, first four times as large and then shrunk. Drawn directly in its size it has
 * uneven curves, and pale pixels where the line meets the edge of the tile.
 */
async function draw(name, size, style) {
  const [file, view = ""] = name.split("#");
  const large = await shoot(`image/svg+xml;base64,${readFileSync(here(file), "base64")}#${view}`, 4 * size, style);
  return shoot(`image/png;base64,${large.toString("base64")}`, size);
}

/** The waves are lost on 40 pixels and fewer. */
const isSmall = (size) => size <= 40;

/** On Windows and Linux the tile fills the square. */
const icon = (size) => draw(isSmall(size) ? "icon-small.svg" : "icon.svg#tile", size);

/** On macOS it has the margin and the shadow of its neighbours in the Dock. */
const macIcon = (size) =>
  isSmall(size)
    ? draw("icon-small.svg", size, "transform:scale(.875)")
    : draw("icon.svg", size, "filter:drop-shadow(0 1vh 1vh rgb(0 0 0/.3))");

/** A table of contents, then the pictures. */
async function ico(sizes) {
  const table = Buffer.alloc(6 + 16 * sizes.length);
  table.writeUInt16LE(1, 2);
  table.writeUInt16LE(sizes.length, 4);
  const parts = [table];
  let start = table.length;
  for (const [i, size] of sizes.entries()) {
    const picture = await icon(size);
    const entry = 6 + 16 * i;
    table[entry] = table[entry + 1] = size % 256; // 0 stands for 256
    table.writeUInt16LE(1, entry + 4);
    table.writeUInt16LE(32, entry + 6);
    table.writeUInt32LE(picture.length, entry + 8);
    table.writeUInt32LE(start, entry + 12);
    parts.push(picture);
    start += picture.length;
  }
  return Buffer.concat(parts);
}

/** Every picture behind its type and its length, and all of them once more. */
async function icns(sizes) {
  const chunk = (type, ...parts) => {
    const head = Buffer.from(`${type}----`);
    head.writeUInt32BE(parts.reduce((length, part) => length + part.length, head.length), 4);
    return Buffer.concat([head, ...parts]);
  };
  const chunks = [];
  for (const [type, size] of Object.entries(sizes)) chunks.push(chunk(type, await macIcon(size)));
  return chunk("icns", ...chunks);
}

save("32x32.png", await icon(32));
save("128x128.png", await icon(128));
save("128x128@2x.png", await icon(256));
save("icon.png", await icon(512));
save("icon.ico", await ico([16, 20, 24, 32, 40, 48, 64, 256]));
save(
  "icon.icns",
  await icns({
    ic04: 16,
    ic11: 32, // for 16 points
    ic05: 32,
    ic12: 64, // for 32 points
    ic07: 128,
    ic13: 256, // for 128 points
    ic08: 256,
    ic14: 512, // for 256 points
    ic09: 512,
    ic10: 1024, // for 512 points
  }),
);

const TRAY = { on: "icon-small.svg", off: "tray/off.svg", error: "tray/error.svg" };
for (const [state, drawing] of Object.entries(TRAY)) {
  for (const size of [16, 20, 24, 32, 48]) save(`tray/${state}-${size}.png`, await draw(drawing, size));
  save(`tray/mac-${state}.png`, await draw(`tray/mac-${state}.svg`, 44));
}

await browser.close();
