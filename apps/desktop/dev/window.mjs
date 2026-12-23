// Opens the interface in a browser of Playwright as the app would show it, with
// the simulated engine. The time in it stands still until it is told to pass, so
// that everything comes out the same on any computer, however busy it is.

import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { extname, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";

export const browsers = createRequire(import.meta.url)("playwright");

const desktop = fileURLToPath(new URL("..", import.meta.url));
const TYPES = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".woff2": "font/woff2" };

/** Serves the interface to this computer alone. Resolves to `{ address, close }`. */
export async function serve() {
  const { app } = JSON.parse(await readFile(join(desktop, "tauri.conf.json"), "utf8"));
  const server = createServer(async (request, response) => {
    const path = join(desktop, normalize(new URL(request.url, "http://localhost").pathname));
    try {
      const body = await readFile(path.endsWith("/") ? `${path}index.html` : path);
      const type = TYPES[extname(path)] ?? "text/html";
      response.writeHead(200, { "content-type": type, "content-security-policy": app.security.csp }).end(body);
    } catch {
      response.writeHead(404).end();
    }
  });
  await new Promise((ready) => server.listen(0, "127.0.0.1", ready));
  return { address: `http://127.0.0.1:${server.address().port}/ui/`, close: () => server.close() };
}

/** `query` is described in simulator.js, `options` are those of a page of Playwright. */
export async function openWindow(browser, address, query, options) {
  const tab = await browser.newPage(options);
  await tab.clock.install({ time: 0 });
  await tab.clock.pauseAt(1000);
  await tab.goto(`${address}?${query}`);
  await tab.waitForSelector("body:not([hidden])");
  await tab.evaluate(() => document.fonts.ready);
  return tab;
}
