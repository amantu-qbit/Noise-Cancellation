// Takes the pictures of every page and state: node shots.mjs [name ...]
// Serves ui/ on a free port of this machine for as long as it needs. The pages
// run on a clock of their own, so the pictures are the same on a busy machine.

import { createServer } from "node:http";
import { mkdir, readFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { extname, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";

const { chromium } = createRequire(import.meta.url)("playwright");
const here = fileURLToPath(new URL(".", import.meta.url));
const ui = join(here, "..");
const shots = join(here, "shots");

const TYPES = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".woff2": "font/woff2" };
const DEFAULT = [960, 660];
const NARROW = [400, 720];
const WIDE = [1600, 1000];

// Milliseconds after which a voice, noise alone and calm water are in the picture together.
const FLOWING = 12000;
const FLOWING_NARROW = 17500;

const page = (name) => (tab) => tab.click(`#pages [data-open=${name}]`);
const next = (times) => async (tab) => {
  for (let i = 0; i < times; i++) await tab.click("#first-next");
};

// name: [address, size, what to do first, how long to let the page run]
const SCENES = {
  "live-on-light": ["on=1&theme=light", DEFAULT, null, FLOWING],
  "live-on-dark": ["on=1&theme=dark", DEFAULT, null, FLOWING],
  "live-off-light": ["theme=light", DEFAULT],
  "live-off-dark": ["theme=dark", DEFAULT],
  "live-error-light": ["error=microphone_lost&theme=light", DEFAULT],
  "live-missing-light": ["platform=windows&microphone=missing&theme=light", DEFAULT],
  "trial-ready-light": ["trial=1&theme=light", DEFAULT, (tab) => tab.click("#open-trial")],
  "files-light": ["files=1&theme=light", DEFAULT, page("files")],
  "files-dark": ["files=1&theme=dark", DEFAULT, page("files")],
  "settings-light": ["theme=light", DEFAULT, page("settings")],
  "settings-dark": ["theme=dark", DEFAULT, page("settings")],
  "first-1": ["first=1&theme=light", DEFAULT, (tab) => tab.click("#first-notice .main"), FLOWING],
  "first-2-windows": ["first=1&platform=windows&microphone=missing&theme=light", DEFAULT, next(1)],
  "first-3": ["first=1&theme=light", DEFAULT, next(2)],
  "narrow-live-light": ["on=1&theme=light", NARROW, null, FLOWING_NARROW],
  "narrow-live-dark": ["on=1&theme=dark", NARROW, null, FLOWING_NARROW],
  "narrow-files-light": ["files=1&theme=light", NARROW, page("files")],
  "narrow-settings-light": ["theme=light", NARROW, page("settings")],
  "wide-live-light": ["on=1&theme=light", WIDE, null, FLOWING],
};

/** The app icon next to the mark, as large as it is in lists, menus and trays. */
async function icons() {
  const [icon, logo] = await Promise.all(["icon.svg", "logo.svg"].map((name) => readFile(join(ui, name), "utf8")));
  const sized = (svg, size) => `<span style="width:${size}px;height:${size}px">${svg}</span>`;
  const row = (paper, ink) =>
    `<div style="background:${paper};color:${ink}">${sized(icon, 256)}${[64, 32, 16].map((size) => sized(logo, size)).join("")}</div>`;
  return `<!doctype html><style>
    body { margin: 0; width: 640px; }
    div { display: flex; align-items: center; gap: 48px; padding: 32px 48px; }
    span, svg { display: block; width: 100%; height: 100%; color: inherit; }
    span { flex: none; }
  </style>${row("#e4ebe8", "#12333b")}${row("#0e1d22", "#e9eadb")}`;
}

const server = createServer(async (request, response) => {
  const path = join(ui, normalize(new URL(request.url, "http://localhost").pathname));
  try {
    const body = await readFile(path);
    response.writeHead(200, { "content-type": TYPES[extname(path)] ?? "application/octet-stream" }).end(body);
  } catch {
    response.writeHead(404).end();
  }
});
await new Promise((ready) => server.listen(0, "127.0.0.1", ready));
const address = `http://127.0.0.1:${server.address().port}/index.html`;
const browser = await chromium.launch();

try {
  await mkdir(shots, { recursive: true });
  const wanted = process.argv.slice(2);
  const isWanted = (name) => wanted.length === 0 || wanted.includes(name);

  for (const [name, [query, [width, height], act, time = 1000]] of Object.entries(SCENES)) {
    if (!isWanted(name)) continue;
    const tab = await browser.newPage({ viewport: { width, height }, deviceScaleFactor: 2 });
    tab.on("pageerror", (error) => console.error(name, error.message));
    await tab.clock.install({ time: 0 });
    await tab.clock.pauseAt(1000);
    await tab.goto(`${address}?${query}`);
    await tab.waitForSelector("body:not([hidden])");
    await tab.evaluate(() => document.fonts.ready);
    await act?.(tab);
    await tab.mouse.move(0, 0);
    await tab.clock.runFor(time);
    await tab.waitForTimeout(600); // transitions of the style sheet keep the real time
    await tab.screenshot({ path: join(shots, `${name}.png`) });
    await tab.close();
    console.log(name);
  }

  if (isWanted("icon")) {
    const tab = await browser.newPage({ viewport: { width: 640, height: 640 }, deviceScaleFactor: 2 });
    await tab.setContent(await icons());
    await tab.screenshot({ path: join(shots, "icon.png") });
    await tab.close();
    console.log("icon");
  }
} finally {
  await browser.close();
  server.close();
}
