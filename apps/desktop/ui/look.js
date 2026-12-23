// What the drawings need to know about the page and the screen they are on.

const SHADES = 7; // of a line, from still to rough

export const reducedMotion = matchMedia("(prefers-reduced-motion: reduce)");

export const clamp = (value) => Math.min(1, Math.max(0, value));

/** WebKitGTK lets the graphics card draw on a canvas even where there is none, which takes twice as long as drawing without. */
export const drawsBetterAlone = navigator.userAgent.includes("Linux");

/** Between two colours written as #rrggbb; `share` of the second. */
function mix(from, to, share) {
  const channel = (colour, at) => parseInt(colour.slice(at, at + 2), 16);
  const mixed = [1, 3, 5].map((at) => Math.round(channel(from, at) + (channel(to, at) - channel(from, at)) * share));
  return `rgb(${mixed.join(" ")})`;
}

/** The inks of the theme that `element` stands in. The element itself does not always know them: in a hidden page WebKit keeps the old ones. */
export function inksOf(element) {
  const style = getComputedStyle(element.closest("[data-theme]") ?? document.documentElement);
  const [paper, voice, still, noise] = ["--paper", "--ink", "--line", "--noise"].map((name) => style.getPropertyValue(name).trim());
  const lines = Array.from({ length: SHADES }, (_, shade) => mix(still, noise, shade / (SHADES - 1)));
  return { paper, voice, lines };
}

/** The share of the width at which the threshold stands. */
export const axisOf = (element) => parseFloat(getComputedStyle(element).getPropertyValue("--axis")) / 100;

/**
 * Call `lay` whenever `element` changes its size, is hidden or shown, or moves to a
 * screen with other pixels. Returns what ends that.
 */
export function whenLaidOut(element, lay) {
  const sizes = new ResizeObserver(lay);
  const ended = new AbortController();
  const watchDensity = () => {
    const density = matchMedia(`(resolution: ${devicePixelRatio}dppx)`);
    density.addEventListener("change", () => (lay(), watchDensity()), { once: true, signal: ended.signal });
  };
  sizes.observe(element);
  watchDensity();
  return () => (sizes.disconnect(), ended.abort());
}
